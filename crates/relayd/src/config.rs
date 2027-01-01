use crate::{
    auth::{validate_password_hash, AuthCredential},
    process::validate_plugin_id,
    proxy::{validate_proxy_url, ProxySettings},
};
use anyhow::{anyhow, ensure, Context, Result};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::BTreeMap,
    fmt,
    fs::{self, File, OpenOptions, TryLockError},
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Mutex,
};
use tempfile::NamedTempFile;

/// Startup overrides supplied by the caller or read from the environment.
#[derive(Clone, Default)]
pub struct RuntimeConfig {
    pub listen_override: Option<String>,
    pub auth_token_override: Option<String>,
    pub web_enabled_override: Option<bool>,
    pub web_dir: PathBuf,
    pub proxy_url_override: Option<String>,
    pub trust_proxy: bool,
}

impl fmt::Debug for RuntimeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeConfig")
            .field("listen_override", &self.listen_override)
            .field(
                "auth_token_override",
                &self.auth_token_override.as_ref().map(|_| "[redacted]"),
            )
            .field("web_enabled_override", &self.web_enabled_override)
            .field("web_dir", &self.web_dir)
            .field("proxy_url_override", &self.proxy_url_override)
            .field("trust_proxy", &self.trust_proxy)
            .finish()
    }
}

impl RuntimeConfig {
    pub fn from_env() -> Result<Self> {
        let listen_override = optional_unicode_env("RELAY_LISTEN")?;
        if let Some(raw) = &listen_override {
            ensure!(!raw.trim().is_empty(), "RELAY_LISTEN must not be empty");
        }
        let token_env = optional_unicode_env("RELAY_AUTH_TOKEN")?;
        let token_file = optional_unicode_env("RELAY_AUTH_TOKEN_FILE")?;
        ensure!(
            !(token_env.is_some() && token_file.is_some()),
            "Set only one of RELAY_AUTH_TOKEN or RELAY_AUTH_TOKEN_FILE"
        );
        let auth_token_override = match (token_env, token_file) {
            (Some(token), None) => {
                validate_auth_token(&token, "RELAY_AUTH_TOKEN")?;
                Some(token)
            }
            (None, Some(path)) => {
                ensure!(
                    !path.trim().is_empty(),
                    "RELAY_AUTH_TOKEN_FILE path must not be empty"
                );
                let raw = std::fs::read_to_string(path).context("read RELAY_AUTH_TOKEN_FILE")?;
                let trimmed = raw.trim_end_matches(['\r', '\n']);
                validate_auth_token(trimmed, "RELAY_AUTH_TOKEN_FILE")?;
                Some(trimmed.to_owned())
            }
            _ => None,
        };
        let web_enabled_override = parse_bool_env("RELAY_WEB_ENABLED")?;
        let web_dir = std::env::var_os("RELAY_WEB_DIR")
            .map(PathBuf::from)
            .unwrap_or_default();
        let proxy_url_override = non_empty_env("RELAY_PROXY_URL");
        validate_proxy_url(proxy_url_override.as_deref())?;
        let trust_proxy = parse_bool_env("RELAY_TRUST_PROXY")?.unwrap_or(false);
        Ok(Self {
            listen_override,
            auth_token_override,
            web_enabled_override,
            web_dir,
            proxy_url_override,
            trust_proxy,
        })
    }

    /// Resolve a configured listen address before daemon initialization begins.
    pub async fn resolve_listen_override(&mut self) -> Result<()> {
        if let Some(raw) = &self.listen_override {
            self.listen_override = Some(resolve_listen_addr(raw).await?.to_string());
        }
        Ok(())
    }

    pub(crate) async fn load(
        self,
        directory: &Path,
    ) -> Result<(SettingsStore, AppliedStartupConfig, AuthCredential)> {
        if let Some(token) = &self.auth_token_override {
            validate_auth_token(token, "Authentication token")?;
        }
        validate_proxy_url(self.proxy_url_override.as_deref())?;
        let listen_override = match &self.listen_override {
            Some(raw) => Some(resolve_listen_addr(raw).await?),
            None => None,
        };
        let settings = SettingsStore::open(directory)?;
        let saved = settings.snapshot();
        let listen_addr = listen_override.unwrap_or_else(|| {
            let ip = if saved.network.allow_lan {
                Ipv4Addr::UNSPECIFIED
            } else {
                Ipv4Addr::LOCALHOST
            };
            SocketAddr::from((ip, saved.network.port))
        });
        let auth_managed_by_env = self.auth_token_override.is_some();
        let credential = if let Some(token) = self.auth_token_override {
            AuthCredential::RawToken(token)
        } else if let Some(hash) = saved.auth.password_hash {
            AuthCredential::PasswordHash(hash)
        } else {
            AuthCredential::None
        };
        ensure!(
            listen_addr.ip().is_loopback() || credential.is_present(),
            "refusing to bind non-loopback address {listen_addr} without an access password; set RELAY_AUTH_TOKEN, RELAY_AUTH_TOKEN_FILE, or configure a password in settings.json"
        );

        let mut proxy = saved.proxy;
        let proxy_url_managed_by_env = self.proxy_url_override.is_some();
        if let Some(url) = self.proxy_url_override {
            proxy.url = Some(url);
        }
        Ok((
            settings,
            AppliedStartupConfig {
                listen_addr,
                listen_override_requires_auth: listen_override.map(|addr| !addr.ip().is_loopback()),
                auth_managed_by_env,
                trust_proxy: self.trust_proxy,
                web_enabled: self.web_enabled_override.unwrap_or(saved.web.enabled),
                web_enabled_managed_by_env: self.web_enabled_override.is_some(),
                web_dir_override: (!self.web_dir.as_os_str().is_empty()).then_some(self.web_dir),
                proxy,
                proxy_url_managed_by_env,
            },
            credential,
        ))
    }
}

fn optional_unicode_env(name: &str) -> Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("{name} must be valid Unicode"),
    }
}

fn validate_auth_token(token: &str, source: &str) -> Result<()> {
    ensure!(!token.trim().is_empty(), "{source} must not be empty");
    Ok(())
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn parse_bool_env(name: &str) -> Result<Option<bool>> {
    let Some(raw) = non_empty_env(name) else {
        return Ok(None);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" => Ok(Some(true)),
        "0" | "false" | "no" => Ok(Some(false)),
        _ => anyhow::bail!("{name} must be one of 1, true, yes, 0, false, no"),
    }
}

async fn resolve_listen_addr(raw: &str) -> Result<SocketAddr> {
    if let Ok(addr) = raw.parse::<SocketAddr>() {
        return Ok(addr);
    }
    tokio::net::lookup_host(raw)
        .await
        .with_context(|| format!("resolve listen address {raw}"))?
        .next()
        .context("RELAY_LISTEN resolved to no addresses")
}

const SETTINGS_FILE: &str = "settings.json";
const LOCK_FILE: &str = "relayd.lock";
pub(crate) const DEFAULT_PORT: u16 = 3000;

/// Effective startup values (overrides > saved settings > defaults), unchanged by PATCH.
/// Live auth and the hosted Web UI are separate kernel state.
pub(crate) struct AppliedStartupConfig {
    pub(crate) listen_addr: SocketAddr,
    pub(crate) listen_override_requires_auth: Option<bool>,
    pub(crate) auth_managed_by_env: bool,
    pub(crate) trust_proxy: bool,
    pub(crate) web_enabled: bool,
    pub(crate) web_enabled_managed_by_env: bool,
    pub(crate) web_dir_override: Option<PathBuf>,
    pub(crate) proxy: ProxySettings,
    pub(crate) proxy_url_managed_by_env: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NetworkSettings {
    pub(crate) allow_lan: bool,
    pub(crate) port: u16,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self {
            allow_lan: false,
            port: DEFAULT_PORT,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuthSettings {
    pub(crate) password_hash: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebSettings {
    pub(crate) enabled: bool,
}

/// Editable settings persisted to settings.json; startup overrides never modify them.
#[derive(Clone, Default, Serialize)]
pub(crate) struct Settings {
    pub(crate) proxy: ProxySettings,
    pub(crate) network: NetworkSettings,
    pub(crate) auth: AuthSettings,
    pub(crate) web: WebSettings,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProxySettingsView {
    pub(crate) url: Option<String>,
    pub(crate) plugins: BTreeMap<String, bool>,
    pub(crate) url_managed_by_env: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NetworkSettingsView {
    pub(crate) allow_lan: bool,
    pub(crate) port: u16,
    pub(crate) effective_listen: String,
    pub(crate) managed_by_env: bool,
    pub(crate) requires_auth: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuthSettingsView {
    pub(crate) has_password: bool,
    pub(crate) auth_required: bool,
    pub(crate) managed_by_env: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebSettingsView {
    pub(crate) enabled: bool,
    pub(crate) effective_enabled: bool,
    pub(crate) dir_ready: bool,
    pub(crate) managed_by_env: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConfigView {
    pub(crate) proxy: ProxySettingsView,
    pub(crate) network: NetworkSettingsView,
    pub(crate) auth: AuthSettingsView,
    pub(crate) web: WebSettingsView,
}

impl AppliedStartupConfig {
    pub(crate) fn view(&self, saved: Settings, auth_required: bool, dir_ready: bool) -> ConfigView {
        ConfigView {
            proxy: ProxySettingsView {
                url: if self.proxy_url_managed_by_env {
                    self.proxy.url.clone()
                } else {
                    saved.proxy.url
                },
                plugins: saved.proxy.plugins,
                url_managed_by_env: self.proxy_url_managed_by_env,
            },
            network: NetworkSettingsView {
                allow_lan: saved.network.allow_lan,
                port: saved.network.port,
                effective_listen: self.listen_addr.to_string(),
                managed_by_env: self.listen_override_requires_auth.is_some(),
                requires_auth: self
                    .listen_override_requires_auth
                    .unwrap_or(saved.network.allow_lan),
            },
            auth: AuthSettingsView {
                has_password: saved.auth.password_hash.is_some() || self.auth_managed_by_env,
                auth_required,
                managed_by_env: self.auth_managed_by_env,
            },
            web: WebSettingsView {
                enabled: saved.web.enabled,
                effective_enabled: self.web_enabled,
                dir_ready,
                managed_by_env: self.web_enabled_managed_by_env,
            },
        }
    }
}

// Untagged struct variants accept objects, not positional arrays.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum SavedSettings {
    Fields {
        proxy: SavedProxy,
        #[serde(default)]
        network: SavedNetwork,
        #[serde(default)]
        auth: SavedAuth,
        #[serde(default)]
        web: SavedWeb,
    },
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
enum SavedNetwork {
    Fields {
        #[serde(rename = "allowLan")]
        allow_lan: bool,
        port: u16,
    },
}

impl Default for SavedNetwork {
    fn default() -> Self {
        Self::Fields {
            allow_lan: false,
            port: DEFAULT_PORT,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum SavedAuth {
    Fields {
        #[serde(rename = "passwordHash")]
        password_hash: Option<String>,
    },
}

impl Default for SavedAuth {
    fn default() -> Self {
        Self::Fields {
            password_hash: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum SavedWeb {
    Fields { enabled: bool },
}

impl Default for SavedWeb {
    fn default() -> Self {
        Self::Fields { enabled: false }
    }
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum SettingsPatch {
    Fields {
        #[serde(default, deserialize_with = "present")]
        proxy: Option<ProxyPatch>,
        #[serde(default, deserialize_with = "present")]
        network: Option<NetworkPatch>,
        #[serde(default, deserialize_with = "present")]
        auth: Option<AuthPatch>,
        #[serde(default, deserialize_with = "present")]
        web: Option<WebPatch>,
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

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum NetworkPatch {
    Fields {
        #[serde(default, rename = "allowLan", deserialize_with = "present")]
        allow_lan: Option<bool>,
        #[serde(default, deserialize_with = "present")]
        port: Option<u16>,
    },
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum AuthPatch {
    Fields {
        #[serde(default, deserialize_with = "present")]
        password: Option<Option<String>>,
    },
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum WebPatch {
    Fields {
        #[serde(default, deserialize_with = "present")]
        enabled: Option<bool>,
    },
}

pub(crate) struct PreparedSettingsPatch {
    pub(crate) proxy: Option<ProxyPatch>,
    pub(crate) network: Option<NetworkPatch>,
    pub(crate) password_hash: Option<Option<String>>,
    pub(crate) web: Option<WebPatch>,
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Debug)]
pub(crate) struct SettingsBadRequest(pub(crate) String);

impl std::fmt::Display for SettingsBadRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SettingsBadRequest {}

#[derive(Debug)]
pub(crate) struct SettingsConflict(pub(crate) String);

impl std::fmt::Display for SettingsConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SettingsConflict {}

pub(crate) struct SettingsStore {
    directory: PathBuf,
    saved: Mutex<Settings>,
    lock: File,
}

impl Drop for SettingsStore {
    fn drop(&mut self) {
        // A concurrent child spawn can briefly inherit the descriptor before exec closes it.
        let _ = self.lock.unlock();
    }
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
        let saved = load(&directory).inspect_err(|_| {
            let _ = lock.unlock();
        })?;
        Ok(Self {
            directory,
            saved: Mutex::new(saved),
            lock,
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
        patch: PreparedSettingsPatch,
        auth_managed_by_env: bool,
        listen_override_requires_auth: Option<bool>,
    ) -> Result<Settings> {
        let mut saved = self.saved.lock().unwrap();
        let mut changed = false;
        let mut next = saved.clone();

        if let Some(ProxyPatch::Fields { url, plugins }) = patch.proxy {
            if let Some(url) = url {
                next.proxy.url = url;
                changed = true;
            }
            if !plugins.is_empty() {
                next.proxy.plugins.extend(plugins);
                changed = true;
            }
        }
        if let Some(NetworkPatch::Fields { allow_lan, port }) = patch.network {
            if let Some(allow_lan) = allow_lan {
                next.network.allow_lan = allow_lan;
                changed = true;
            }
            if let Some(port) = port {
                if port == 0 {
                    return Err(
                        SettingsBadRequest("port must be between 1 and 65535".into()).into(),
                    );
                }
                next.network.port = port;
                changed = true;
            }
        }
        if let Some(password_hash) = patch.password_hash {
            next.auth.password_hash = password_hash;
            changed = true;
        }
        if let Some(WebPatch::Fields { enabled }) = patch.web {
            if let Some(enabled) = enabled {
                next.web.enabled = enabled;
                changed = true;
            }
        }

        if listen_override_requires_auth.unwrap_or(next.network.allow_lan)
            && next.auth.password_hash.is_none()
            && !auth_managed_by_env
        {
            return Err(SettingsBadRequest(
                "An access password is required for non-loopback listening.".into(),
            )
            .into());
        }

        if !changed {
            return Ok(saved.clone());
        }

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
        network: SavedNetwork::Fields { allow_lan, port },
        auth: SavedAuth::Fields { password_hash },
        web: SavedWeb::Fields { enabled },
    } = serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid saved settings.json"))?;
    validate_proxy_url(url.as_deref())?;
    for id in plugins.keys() {
        validate_plugin_id(id).context("invalid saved settings")?;
    }
    ensure!(port >= 1, "invalid saved settings: port must be >= 1");
    if let Some(hash) = password_hash.as_deref() {
        validate_password_hash(hash).context("invalid saved settings")?;
    }
    Ok(Settings {
        proxy: ProxySettings { url, plugins },
        network: NetworkSettings { allow_lan, port },
        auth: AuthSettings { password_hash },
        web: WebSettings { enabled },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::hash_password;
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
            r#"{"proxy":{"url":null,"plugins":{}},"network":{"allowLan":false,"port":0}}"#,
            r#"{"proxy":{"url":null,"plugins":{}},"auth":{"passwordHash":"plaintext"}}"#,
        ] {
            fs::write(&path, body).unwrap();
            assert!(SettingsStore::open(directory.path()).is_err(), "{body}");
        }
    }

    #[test]
    fn loads_legacy_proxy_only_settings_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(SETTINGS_FILE);
        fs::write(
            &path,
            r#"{"proxy":{"url":"http://127.0.0.1:8080","plugins":{"demo":true}}}"#,
        )
        .unwrap();
        let store = SettingsStore::open(directory.path()).unwrap();
        let snapshot = store.snapshot();
        assert_eq!(snapshot.proxy.url.as_deref(), Some("http://127.0.0.1:8080"));
        assert!(!snapshot.network.allow_lan);
        assert_eq!(snapshot.network.port, DEFAULT_PORT);
        assert!(snapshot.auth.password_hash.is_none());
        assert!(!snapshot.web.enabled);
    }

    #[test]
    fn patch_requires_known_fields_and_object_shapes() {
        for valid in [
            r#"{}"#,
            r#"{"proxy":{}}"#,
            r#"{"proxy":{"url":null}}"#,
            r#"{"network":{"allowLan":true,"port":3001}}"#,
            r#"{"auth":{"password":"secret-password"}}"#,
            r#"{"auth":{"password":null}}"#,
            r#"{"web":{"enabled":true}}"#,
        ] {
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
            r#"{"network":null}"#,
            r#"{"network":{"allowLan":null}}"#,
            r#"{"network":{"port":null}}"#,
            r#"{"network":{"extra":true}}"#,
            r#"{"auth":null}"#,
            r#"{"auth":{"passwordHash":"abc"}}"#,
            r#"{"web":null}"#,
            r#"{"web":{"enabled":null}}"#,
        ] {
            assert!(
                serde_json::from_str::<SettingsPatch>(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn applied_listen_policy_validates_combined_settings_patch() {
        let directory = tempfile::tempdir().unwrap();
        let store = SettingsStore::open(directory.path()).unwrap();

        let update = |allow_lan, password_hash, auth_managed, listen_override| {
            store.update(
                PreparedSettingsPatch {
                    proxy: None,
                    network: Some(NetworkPatch::Fields {
                        allow_lan,
                        port: Some(3456),
                    }),
                    password_hash,
                    web: Some(WebPatch::Fields {
                        enabled: Some(true),
                    }),
                },
                auth_managed,
                listen_override,
            )
        };

        let err = update(Some(true), None, false, None).err().unwrap();
        assert!(err.is::<SettingsBadRequest>());

        let hash = hash_password("strong-passphrase").unwrap();
        let updated = update(Some(true), Some(Some(hash.clone())), false, None).unwrap();
        assert!(updated.network.allow_lan);
        assert_eq!(updated.network.port, 3456);
        assert!(updated.auth.password_hash.is_some());
        assert!(updated.web.enabled);

        for (allow_lan, listen_override) in [(None, None), (Some(false), Some(true))] {
            let err = update(allow_lan, Some(None), false, listen_override)
                .err()
                .unwrap();
            assert!(err.is::<SettingsBadRequest>());
            let snapshot = store.snapshot();
            assert!(snapshot.network.allow_lan);
            assert!(snapshot.auth.password_hash.is_some());
        }

        let cleared = update(Some(false), Some(None), false, None).unwrap();
        assert!(!cleared.network.allow_lan);
        assert!(cleared.auth.password_hash.is_none());

        update(Some(true), Some(Some(hash)), false, None).unwrap();
        let cleared = update(None, Some(None), false, Some(false)).unwrap();
        assert!(cleared.network.allow_lan);
        assert!(cleared.auth.password_hash.is_none());

        update(None, None, true, Some(true)).unwrap();
    }

    #[test]
    fn independent_updates_persist_without_changing_the_startup_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let store = SettingsStore::open(directory.path()).unwrap();
        let startup = store.snapshot().proxy;
        let url = "http://localhost:8080";
        let update = |proxy| {
            let SettingsPatch::Fields { proxy, .. } =
                serde_json::from_value(json!({"proxy": proxy})).unwrap();
            store
                .update(
                    PreparedSettingsPatch {
                        proxy,
                        network: None,
                        password_hash: None,
                        web: None,
                    },
                    false,
                    None,
                )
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
            json!({
                "proxy": {"url": null, "plugins": {"selected": true, "disabled": false}},
                "network": {"allowLan": false, "port": 3000},
                "auth": {"passwordHash": null},
                "web": {"enabled": false}
            })
        );
    }
}
