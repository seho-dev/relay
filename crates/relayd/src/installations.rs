use crate::{
    install_archive,
    model::PluginInstallation,
    process::{read_descriptor, validate_plugin_id, PluginDescriptor, PluginDirectory},
};
use anyhow::{anyhow, ensure, Context, Result};
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    fs::{self, FileType},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
};
use tempfile::{Builder, NamedTempFile, TempDir};

const STAGE: &str = "~stage-";
const TRASH: &str = "~remove-";
const REMOVE: &str = ".relay-remove";

#[derive(Debug)]
pub(crate) enum InstallationIssue {
    Conflict(String),
    NotFound,
}

impl fmt::Display for InstallationIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict(message) => f.write_str(message),
            Self::NotFound => f.write_str("plugin installation not found"),
        }
    }
}

impl std::error::Error for InstallationIssue {}

pub(crate) struct Installations {
    root: PathBuf,
    cache: PathBuf,
    at_startup: HashSet<String>,
}

impl Installations {
    pub(crate) fn open(root: &Path, cache: &Path) -> Result<(Self, Vec<PluginDirectory>)> {
        let mut installations = Self {
            root: open_directory(root)?,
            cache: open_directory(cache)?,
            at_startup: HashSet::new(),
        };
        let data = installations
            .cache
            .parent()
            .context("manifest cache has no parent directory")?;
        ensure!(
            !data.starts_with(&installations.root),
            "data directory {} cannot be inside plugin root {}",
            data.display(),
            installations.root.display()
        );
        let mut directories = Vec::new();
        for mut candidate in installations.scan()? {
            match removal_id(&candidate.path) {
                Ok(Some(id)) if plugin_id(&candidate) == Some(&id) => {
                    installations
                        .purge(&id, &candidate.path)
                        .with_context(|| format!("apply pending removal for plugin {id}"))?;
                    continue;
                }
                Ok(Some(id)) => {
                    candidate.descriptor = Err(anyhow!("removal marker ID {id} does not match the plugin descriptor; directory not removed"));
                }
                Err(error) => candidate.descriptor = Err(error),
                Ok(None) => {}
            }
            if let Some(id) = plugin_id(&candidate) {
                installations.at_startup.insert(id.to_owned());
            }
            directories.push(candidate);
        }
        Ok((installations, directories))
    }

    pub(crate) fn list(&self) -> Result<Vec<PluginInstallation>> {
        let mut records = BTreeMap::new();
        for candidate in self.scan()? {
            if let Some(id) = plugin_id(&candidate) {
                *records.entry(id.to_owned()).or_insert(false) |=
                    has_removal_marker(&candidate.path)?;
            }
        }
        Ok(records
            .into_iter()
            .map(|(id, pending)| self.record(&id, pending))
            .collect())
    }

    pub(crate) fn contains(&self, id: &str) -> Result<bool> {
        validate_plugin_id(id)?;
        Ok(self
            .scan()?
            .iter()
            .any(|candidate| plugin_id(candidate) == Some(id)))
    }

    pub(crate) fn stage(&self, bytes: &[u8]) -> Result<(String, TempDir)> {
        require_directory(&self.root)?;
        let stage = private_tempdir(&self.root, STAGE)?;
        let (descriptor, _) = install_archive::extract(bytes, stage.path())?;
        if has_removal_marker(stage.path())? {
            return Err(install_archive::InvalidPackage(anyhow!(
                "reserved package path: {REMOVE}"
            ))
            .into());
        }
        Ok((descriptor.id, stage))
    }

    pub(crate) fn commit(&self, id: &str, stage: TempDir) -> Result<PluginInstallation> {
        validate_plugin_id(id)?;
        require_directory(&self.root)?;
        let target = self.root.join(id);
        let conflict = || InstallationIssue::Conflict(format!("plugin {id} already exists"));
        if file_type(&target)?.is_some()
            || self
                .scan()?
                .iter()
                .filter_map(plugin_id)
                .any(|installed| installed.eq_ignore_ascii_case(id))
        {
            return Err(conflict().into());
        }
        let path = stage.path();
        ensure!(
            path.parent() == Some(self.root.as_path())
                && path
                    .file_name()
                    .is_some_and(|name| name.as_encoded_bytes().starts_with(STAGE.as_bytes())),
            "installation stage is outside its staging area"
        );
        require_directory(path)?;
        ensure!(
            !has_removal_marker(path)?,
            "installation stage is marked for removal"
        );
        let (_, descriptor) = scan_directory(path)?.context("staged plugin has no descriptor")?;
        ensure!(descriptor.id == id, "staged plugin ID does not match {id}");
        match rename_exclusive(path, &target) {
            Ok(()) => {
                let _ = stage.keep();
                Ok(self.record(id, false))
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Err(conflict().into()),
            Err(error) => Err(error).with_context(|| format!("install plugin {id}")),
        }
    }

    pub(crate) fn schedule_remove(&self, id: &str) -> Result<PluginInstallation> {
        validate_plugin_id(id)?;
        let candidates = self.scan()?;
        let slot = candidates
            .iter()
            .find(|candidate| plugin_id(candidate) == Some(id))
            .map(|candidate| &candidate.path)
            .ok_or(InstallationIssue::NotFound)?;
        if candidates.iter().any(|candidate| {
            &candidate.path != slot
                && plugin_id(candidate).is_some_and(|other| other.eq_ignore_ascii_case(id))
        }) {
            return Err(InstallationIssue::Conflict(format!("plugin ID {id} is ambiguous")).into());
        }
        if let Some(marked) = removal_id(slot)? {
            ensure!(
                marked == id,
                "removal marker for {marked} does not match plugin {id}"
            );
        } else {
            let mut marker = NamedTempFile::new_in(slot)?;
            marker.write_all(id.as_bytes())?;
            marker
                .persist_noclobber(slot.join(REMOVE))
                .with_context(|| format!("mark plugin {id} for removal"))?;
        }
        Ok(self.record(id, true))
    }

    pub(crate) fn is_pending_removal(&self, id: &str) -> Result<bool> {
        validate_plugin_id(id)?;
        for candidate in self.scan()? {
            if plugin_id(&candidate) == Some(id) && has_removal_marker(&candidate.path)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn record(&self, id: &str, pending_removal: bool) -> PluginInstallation {
        PluginInstallation {
            plugin_id: id.to_owned(),
            pending_removal,
            restart_required: pending_removal || !self.at_startup.contains(id),
        }
    }

    fn scan(&self) -> Result<Vec<PluginDirectory>> {
        require_directory(&self.root)?;
        let mut candidates = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.as_encoded_bytes();
            if name.starts_with(STAGE.as_bytes())
                || name.starts_with(TRASH.as_bytes())
                || !entry.file_type()?.is_dir()
            {
                continue;
            }
            let path = entry.path();
            if let Some(descriptor) = scan_directory(&path).transpose() {
                candidates.push(PluginDirectory { path, descriptor });
            }
        }
        candidates.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        Ok(candidates)
    }

    fn purge(&self, id: &str, slot: &Path) -> Result<()> {
        require_directory(&self.cache)?;
        let manifest = format!("{id}.json");
        let temporary = format!("{manifest}.tmp");
        for entry in fs::read_dir(&self.cache)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == manifest.as_str() || name == temporary.as_str() {
                ignore_missing(fs::remove_file(entry.path())).with_context(|| {
                    format!("remove cached manifest {}", entry.path().display())
                })?;
            }
        }
        let trash = private_tempdir(&self.root, TRASH)?;
        // Detach before recursive deletion so partial cleanup cannot expose a plugin.
        match fs::rename(slot, trash.path().join(id)) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound && file_type(slot)?.is_none() => {}
            Err(error) => {
                return Err(error).with_context(|| format!("detach plugin {id} for removal"))
            }
        }
        ignore_missing(trash.close()).with_context(|| format!("delete detached plugin {id}"))
    }
}

fn file_type(path: &Path) -> Result<Option<FileType>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata.file_type())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("inspect {}", path.display())),
    }
}

fn private_tempdir(root: &Path, prefix: &str) -> io::Result<TempDir> {
    let mut builder = Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.prefix(prefix).tempdir_in(root)
}

fn open_directory(path: &Path) -> Result<PathBuf> {
    let path: PathBuf = std::path::absolute(path)?.components().collect();
    if file_type(&path)?.is_none() {
        fs::create_dir_all(&path).with_context(|| format!("create {}", path.display()))?;
    }
    require_directory(&path)?;
    Ok(fs::canonicalize(path)?)
}

fn require_directory(path: &Path) -> Result<()> {
    ensure!(
        file_type(path)?.is_some_and(|kind| kind.is_dir()),
        "not a real directory: {}",
        path.display()
    );
    Ok(())
}

fn plugin_id(candidate: &PluginDirectory) -> Option<&str> {
    let (_, descriptor) = candidate.descriptor.as_ref().ok()?;
    validate_plugin_id(&descriptor.id).ok()?;
    Some(&descriptor.id)
}

fn has_removal_marker(slot: &Path) -> Result<bool> {
    Ok(file_type(&slot.join(REMOVE))?.is_some())
}

fn removal_id(slot: &Path) -> Result<Option<String>> {
    let marker = slot.join(REMOVE);
    let Some(kind) = file_type(&marker)? else {
        return Ok(None);
    };
    ensure!(
        kind.is_file(),
        "not a regular removal marker: {}",
        marker.display()
    );
    let id = fs::read_to_string(&marker).with_context(|| format!("read {}", marker.display()))?;
    validate_plugin_id(&id)
        .with_context(|| format!("invalid removal marker in {}", slot.display()))?;
    Ok(Some(id))
}

fn scan_directory(slot: &Path) -> Result<Option<(PathBuf, PluginDescriptor)>> {
    let mut descriptor = None;
    let mut directories = vec![slot.to_owned()];
    while let Some(directory) = directories.pop() {
        for entry in
            fs::read_dir(&directory).with_context(|| format!("scan {}", directory.display()))?
        {
            let entry = entry?;
            let kind = entry.file_type()?;
            if entry.file_name() == "plugin.json" && !kind.is_dir() {
                ensure!(
                    kind.is_file(),
                    "not a regular plugin descriptor: {}",
                    entry.path().display()
                );
                ensure!(descriptor.is_none(), "multiple plugin.json files");
                descriptor = Some(directory.clone());
            } else if kind.is_dir() {
                directories.push(entry.path());
            }
        }
    }
    descriptor
        .map(|directory| {
            let descriptor = read_descriptor(&directory)
                .with_context(|| format!("read {}", directory.join("plugin.json").display()))?;
            Ok((directory, descriptor))
        })
        .transpose()
}

fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let from = std::ffi::CString::new(from.as_os_str().as_encoded_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_encoded_bytes())?;
    // SAFETY: Both paths are live, NUL-terminated C strings for the duration of the call.
    let status = unsafe {
        #[cfg(target_os = "macos")]
        let status = libc::renameatx_np(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCL,
        );
        #[cfg(target_os = "linux")]
        let status = libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        );
        status
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn rename_exclusive(_: &Path, _: &Path) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    fn descriptor(id: &str) -> String {
        format!(r#"{{"id":"{id}","protocolVersion":1,"hostVersion":"*","command":"./run"}}"#)
    }

    fn package(id: &str, reserved_path: bool) -> Vec<u8> {
        let descriptor = descriptor(id);
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut archive = tar::Builder::new(gzip);
        for (path, contents) in [
            ("nested/plugin.json", descriptor.as_bytes()),
            ("nested/run", b"plugin executable".as_slice()),
        ]
        .into_iter()
        .chain(reserved_path.then_some((REMOVE, b"demo".as_slice())))
        {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o700);
            header.set_size(contents.len() as u64);
            archive.append_data(&mut header, path, contents).unwrap();
        }
        archive.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn scan_skips_directory_links_and_reports_bad_descriptors() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let data = fs::canonicalize(tmp.path()).unwrap();
        let root = data.join("plugins");
        let outside = data.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("plugin.json"), descriptor("outside")).unwrap();
        for path in [
            "good/nested",
            "bad/nested",
            "linked-dir",
            "linked-file",
            "~stage-leftover",
        ] {
            fs::create_dir_all(root.join(path)).unwrap();
        }
        fs::write(root.join("good/nested/plugin.json"), descriptor("good")).unwrap();
        fs::write(root.join("bad/plugin.json"), descriptor("bad")).unwrap();
        fs::write(root.join("bad/nested/plugin.json"), descriptor("bad")).unwrap();
        fs::write(
            root.join("~stage-leftover/plugin.json"),
            descriptor("leftover"),
        )
        .unwrap();
        symlink(&outside, root.join("linked-dir/nested")).unwrap();
        symlink(
            outside.join("plugin.json"),
            root.join("linked-file/plugin.json"),
        )
        .unwrap();

        let (installs, directories) = Installations::open(&root, &data.join("manifests")).unwrap();
        assert_eq!(directories.len(), 3);
        assert_eq!(directories[0].path, root.join("bad"));
        assert!(directories[0].descriptor.is_err());
        assert_eq!(
            directories[1].descriptor.as_ref().unwrap().0,
            root.join("good/nested")
        );
        assert_eq!(directories[2].path, root.join("linked-file"));
        assert!(directories[2].descriptor.is_err());
        assert_eq!(installs.list().unwrap()[0].plugin_id, "good");
    }

    #[test]
    fn plugin_root_must_not_contain_the_data_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("plugins");
        let data = root.join("data");
        let cache = data.join("manifests");
        fs::create_dir_all(&data).unwrap();
        let path = data.join("plugin.json");
        fs::write(&path, descriptor("data")).unwrap();
        fs::write(data.join(REMOVE), "data").unwrap();

        assert!(Installations::open(&root, &cache).is_err());
        assert!(Installations::open(&data, &cache).is_err());
        assert!(path.is_file());

        let separate = data.join("plugins");
        let unrecognized = separate.join("no-descriptor");
        fs::create_dir_all(&unrecognized).unwrap();
        fs::write(unrecognized.join(REMOVE), "data").unwrap();
        let (_, directories) = Installations::open(&separate, &cache).unwrap();
        assert!(directories.is_empty());
        assert!(unrecognized.is_dir());
    }

    #[test]
    fn uploads_and_manual_plugins_share_discovery_and_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let data = fs::canonicalize(tmp.path()).unwrap();
        let root = data.join("plugin-root");
        let cache = data.join("manifests");
        let manual = root.join("manual-folder");
        fs::create_dir_all(manual.join("nested")).unwrap();
        fs::write(manual.join("nested/plugin.json"), descriptor("manual-id")).unwrap();
        let (installs, directories) = Installations::open(&root, &cache).unwrap();
        assert_eq!(directories[0].path, manual);
        assert!(installs.contains("manual-id").unwrap());
        assert!(!installs.list().unwrap()[0].restart_required);

        let (_, stage) = installs.stage(&package("Manual-ID", false)).unwrap();
        assert!(matches!(
            installs
                .commit("Manual-ID", stage)
                .unwrap_err()
                .downcast_ref(),
            Some(InstallationIssue::Conflict(_))
        ));
        let error = installs.stage(&package("demo", true)).unwrap_err();
        assert!(error.is::<install_archive::InvalidPackage>());
        let (id, stage) = installs.stage(&package("demo", false)).unwrap();
        assert_eq!(installs.list().unwrap().len(), 1);
        assert!(installs.commit(&id, stage).unwrap().restart_required);
        assert!(root.join("demo/nested/run").is_file());
        let pending = installs.schedule_remove("manual-id").unwrap();
        assert!(pending.pending_removal && pending.restart_required);
        assert!(installs.is_pending_removal("manual-id").unwrap());
        assert_eq!(
            fs::read_to_string(manual.join(REMOVE)).unwrap(),
            "manual-id"
        );

        let manifest = cache.join("manual-id.json");
        fs::create_dir(&manifest).unwrap();
        assert!(Installations::open(&root, &cache).is_err());
        assert!(manual.is_dir());
        fs::remove_dir(&manifest).unwrap();
        fs::write(&manifest, "cached manifest").unwrap();
        let (installs, directories) = Installations::open(&root, &cache).unwrap();
        assert_eq!(directories[0].path, root.join("demo"));
        assert!(!installs.list().unwrap()[0].restart_required);
        assert!(!manual.exists());
        assert!(!manifest.exists());

        installs.schedule_remove("demo").unwrap();
        let replacement = root.join("demo/nested/plugin.json");
        fs::write(&replacement, descriptor("replacement")).unwrap();
        let (_, directories) = Installations::open(&root, &cache).unwrap();
        assert!(directories[0].descriptor.is_err());
        assert!(replacement.is_file());
    }
}
