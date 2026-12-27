use crate::{
    process::validate_plugin_id,
    proxy::{validate_proxy_url, ProxySettings},
};
use anyhow::{anyhow, ensure, Context, Result};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions, TryLockError},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tempfile::NamedTempFile;

const SETTINGS_FILE: &str = "settings.json";
const LOCK_FILE: &str = "relayd.lock";

#[derive(Clone, Default, Serialize)]
pub(crate) struct Settings {
    pub(crate) proxy: ProxySettings,
}

// Untagged struct variants accept objects, not positional arrays.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum SavedSettings {
    Fields { proxy: SavedProxy },
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum SavedProxy {
    Fields {
        url: Option<String>,
        plugins: BTreeMap<String, bool>,
    },
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum SettingsPatch {
    Fields {
        #[serde(default, deserialize_with = "present")]
        proxy: Option<ProxyPatch>,
    },
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum ProxyPatch {
    Fields {
        #[serde(default, deserialize_with = "present")]
        url: Option<Option<String>>,
        #[serde(default)]
        plugins: BTreeMap<String, bool>,
    },
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

pub(crate) struct SettingsStore {
    directory: PathBuf,
    saved: Mutex<Settings>,
    _lock: File,
}

#[derive(Debug)]
pub(crate) struct SettingsDurabilityUnconfirmed;

impl std::fmt::Display for SettingsDurabilityUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("settings were applied but durability is unconfirmed; reload saved settings")
    }
}

impl SettingsStore {
    pub(crate) fn open(directory: &Path) -> Result<Self> {
        fs::create_dir_all(directory)?;
        let directory = fs::canonicalize(directory)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(LOCK_FILE))
            .context("open relayd data directory lock")?;
        match lock.try_lock() {
            Ok(()) => (),
            Err(TryLockError::WouldBlock) => {
                anyhow::bail!("data directory is already in use: {}", directory.display());
            }
            Err(TryLockError::Error(error)) => {
                return Err(error).context("lock relayd data directory")
            }
        }
        let saved = load(&directory)?;
        Ok(Self {
            directory,
            saved: Mutex::new(saved),
            _lock: lock,
        })
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(crate) fn snapshot(&self) -> Settings {
        self.saved.lock().unwrap().clone()
    }

    pub(crate) fn has_proxy_plugin(&self, id: &str) -> bool {
        self.saved.lock().unwrap().proxy.plugins.contains_key(id)
    }

    pub(crate) fn update(
        &self,
        SettingsPatch::Fields { proxy }: SettingsPatch,
    ) -> Result<Settings> {
        let mut saved = self.saved.lock().unwrap();
        let Some(ProxyPatch::Fields { url, plugins }) = proxy else {
            return Ok(saved.clone());
        };
        if url.is_none() && plugins.is_empty() {
            return Ok(saved.clone());
        }
        let mut next = saved.clone();
        if let Some(url) = url {
            next.proxy.url = url;
        }
        next.proxy.plugins.extend(plugins);
        let directory = File::open(&self.directory)?;
        let mut file = NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer(&mut file, &next)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join(SETTINGS_FILE))?;
        // The rename is visible even if syncing the directory fails.
        *saved = next;
        directory
            .sync_all()
            .context(SettingsDurabilityUnconfirmed)?;
        Ok(saved.clone())
    }
}

fn load(directory: &Path) -> Result<Settings> {
    let path = directory.join(SETTINGS_FILE);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Settings::default()),
        Err(error) => return Err(error).context("inspect settings.json"),
    };
    ensure!(metadata.is_file(), "settings.json is not a regular file");
    let bytes = fs::read(path).context("read settings.json")?;
    let SavedSettings::Fields {
        proxy: SavedProxy::Fields { url, plugins },
    } = serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid saved settings.json"))?;
    validate_proxy_url(url.as_deref())?;
    for id in plugins.keys() {
        validate_plugin_id(id).context("invalid saved settings")?;
    }
    Ok(Settings {
        proxy: ProxySettings { url, plugins },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn data_directory_lock_excludes_other_writers_until_drop() {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("data");
        let store = SettingsStore::open(&data).unwrap();
        let error = SettingsStore::open(store.directory()).err().unwrap();
        assert!(error
            .to_string()
            .contains("data directory is already in use"));
        drop(store);

        let lock_path = data.join(LOCK_FILE);
        assert!(lock_path.is_file());
        fs::write(&lock_path, b"lock marker").unwrap();
        let _reopened = SettingsStore::open(&data).unwrap();
        assert_eq!(fs::read(lock_path).unwrap(), b"lock marker");
    }

    #[test]
    fn rejects_positional_arrays_and_duplicate_fields_in_saved_settings() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(SETTINGS_FILE);
        for body in [
            r#"[{"url":null,"plugins":{}}]"#,
            r#"{"proxy":[null,{}]}"#,
            r#"{"proxy":{"url":null,"url":null,"plugins":{}}}"#,
        ] {
            fs::write(&path, body).unwrap();
            assert!(SettingsStore::open(directory.path()).is_err(), "{body}");
        }
    }

    #[test]
    fn patch_requires_known_fields_and_object_shapes() {
        for valid in [r#"{}"#, r#"{"proxy":{}}"#, r#"{"proxy":{"url":null}}"#] {
            assert!(
                serde_json::from_str::<SettingsPatch>(valid).is_ok(),
                "{valid}"
            );
        }
        for invalid in [
            r#"null"#,
            r#"[{}]"#,
            r#"{"extra":{}}"#,
            r#"{"proxy":null}"#,
            r#"{"proxy":[null,{}]}"#,
            r#"{"proxy":{"extra":null}}"#,
            r#"{"proxy":{"url":false}}"#,
            r#"{"proxy":{"plugins":null}}"#,
            r#"{"proxy":{"plugins":{"demo":"true"}}}"#,
        ] {
            assert!(
                serde_json::from_str::<SettingsPatch>(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn independent_updates_persist_without_changing_the_startup_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let store = SettingsStore::open(directory.path()).unwrap();
        let startup = store.snapshot().proxy;
        let url = "http://localhost:8080";
        let update = |proxy| {
            store
                .update(serde_json::from_value(json!({"proxy": proxy})).unwrap())
                .unwrap()
        };
        std::thread::scope(|scope| {
            scope.spawn(|| update(json!({"url": url})));
            scope.spawn(|| update(json!({"plugins": {"selected": true}})));
            scope.spawn(|| update(json!({"plugins": {"disabled": false}})));
        });
        assert_eq!(startup.url_for("selected"), None);
        assert_eq!(store.snapshot().proxy.url_for("selected"), Some(url));
        assert_eq!(store.snapshot().proxy.url_for("disabled"), None);
        update(json!({"url": null}));
        drop(store);

        let reopened = SettingsStore::open(directory.path()).unwrap();
        assert_eq!(
            serde_json::to_value(reopened.snapshot()).unwrap(),
            json!({"proxy": {"url": null, "plugins": {"selected": true, "disabled": false}}})
        );
    }
}
