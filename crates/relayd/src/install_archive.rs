use crate::process::PluginDescriptor;
use anyhow::{anyhow, Context, Result};
use flate2::bufread::MultiGzDecoder;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    cell::Cell,
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Write},
    path::{Component, Path, PathBuf},
};

pub(crate) const MAX_UPLOAD_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_TAR_BYTES: usize = 256 * 1024 * 1024;
// tar buffers GNU/PAX metadata before yielding an entry; cap those reads separately.
const MAX_TAR_METADATA_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct InvalidPackage(pub anyhow::Error);

impl fmt::Display for InvalidPackage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid plugin package: {:#}", self.0)
    }
}

impl std::error::Error for InvalidPackage {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}

#[derive(Debug)]
pub(crate) struct PackageTooLarge;

impl fmt::Display for PackageTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("plugin package exceeds size limit")
    }
}

impl std::error::Error for PackageTooLarge {}

fn invalid(error: impl Into<anyhow::Error>) -> InvalidPackage {
    InvalidPackage(error.into())
}

fn archive_error(error: io::Error) -> anyhow::Error {
    if error
        .get_ref()
        .is_some_and(|source| source.is::<PackageTooLarge>())
    {
        PackageTooLarge.into()
    } else {
        invalid(error).into()
    }
}

fn entry_path_error(error: io::Error) -> anyhow::Error {
    if matches!(
        error.kind(),
        io::ErrorKind::AlreadyExists | io::ErrorKind::NotADirectory | io::ErrorKind::IsADirectory
    ) || error.raw_os_error() == Some(libc::ENAMETOOLONG)
    {
        invalid(error).into()
    } else {
        error.into()
    }
}

struct TarReader<'a, R> {
    reader: R,
    remaining: usize,
    metadata_remaining: &'a Cell<Option<usize>>,
}

impl<R: Read> Read for TarReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let metadata = self.metadata_remaining.get();
        if metadata == Some(0) {
            return Err(io::Error::other(PackageTooLarge));
        }
        // Probe one byte at the exact limit so the decoder still verifies the gzip trailer.
        let len = buf
            .len()
            .min(self.remaining.max(1))
            .min(metadata.unwrap_or(usize::MAX));
        let read = self.reader.read(&mut buf[..len])?;
        if read > self.remaining {
            return Err(io::Error::other(PackageTooLarge));
        }
        self.remaining -= read;
        self.metadata_remaining
            .set(metadata.map(|left| left - read));
        Ok(read)
    }
}

fn relative_path(mut base: PathBuf, path: &Path, allow_parent: bool) -> Result<PathBuf> {
    if path.as_os_str().is_empty() || path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(invalid(anyhow!("empty path or NUL byte")).into());
    }
    for part in path.components() {
        match part {
            Component::Normal(name) => {
                #[cfg(windows)]
                if invalid_windows_component(name) {
                    return Err(invalid(anyhow!("unsupported Windows path component")).into());
                }
                base.push(name);
            }
            Component::CurDir => {}
            Component::ParentDir if allow_parent && base.pop() => {}
            _ => return Err(invalid(anyhow!("path must stay within the package")).into()),
        }
    }
    Ok(base)
}

#[cfg(windows)]
fn invalid_windows_component(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    name.ends_with(['.', ' '])
        || name
            .bytes()
            .any(|byte| byte.is_ascii_control() || b"<>:\"/\\|?*".contains(&byte))
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| {
                ["1", "2", "3", "4", "5", "6", "7", "8", "9", "¹", "²", "³"].contains(&suffix)
            })
}

fn copy_file(entry: &mut tar::Entry<'_, impl Read>, mut file: &File) -> Result<()> {
    let mut buf = [0; 32 * 1024];
    let mut copied = 0;
    loop {
        let size = entry.read(&mut buf).map_err(archive_error)?;
        if size == 0 {
            break;
        }
        file.write_all(&buf[..size])?;
        copied += size as u64;
    }
    if copied != entry.size() {
        return Err(invalid(anyhow!("truncated tar entry")).into());
    }
    Ok(())
}

pub(crate) fn extract(bytes: &[u8], files: &Path) -> Result<(PluginDescriptor, PathBuf)> {
    anyhow::ensure!(cfg!(unix), "plugin package installation requires Unix");
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err(PackageTooLarge.into());
    }
    extract_tar(MultiGzDecoder::new(bytes), files, MAX_TAR_BYTES)
}

fn extract_tar(
    reader: impl Read,
    files: &Path,
    limit: usize,
) -> Result<(PluginDescriptor, PathBuf)> {
    let mut descriptor = None;
    extract_files(reader, files, limit, true, |path| {
        if path.file_name().is_some_and(|name| name == "plugin.json")
            && descriptor.replace(path).is_some()
        {
            return Err(invalid(anyhow!("multiple plugin.json files")).into());
        }
        Ok(())
    })?;
    let descriptor = descriptor.ok_or_else(|| invalid(anyhow!("missing plugin.json")))?;
    let file = File::open(files.join(&descriptor)).context("open extracted plugin.json")?;
    let descriptor_dir = descriptor.parent().unwrap().to_owned();
    let descriptor: PluginDescriptor =
        serde_json::from_reader(BufReader::new(file)).map_err(|error| -> anyhow::Error {
            if error.is_io() {
                error.into()
            } else {
                invalid(error).into()
            }
        })?;
    descriptor.validate().map_err(invalid)?;
    let command = Path::new(&descriptor.command);
    relative_path(descriptor_dir.clone(), command, true)?;
    // Check the original spelling too: nonexistent directories before `..` fail at launch.
    let metadata =
        fs::symlink_metadata(files.join(&descriptor_dir).join(command)).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                invalid(error).into()
            } else {
                entry_path_error(error)
            }
        })?;
    #[cfg(unix)]
    let executable = metadata.permissions().mode() & 0o100 != 0;
    #[cfg(not(unix))]
    let executable = false;
    if !metadata.is_file() || !executable {
        return Err(invalid(anyhow!("command must be an executable regular file")).into());
    }
    Ok((descriptor, descriptor_dir))
}

pub(crate) fn extract_files(
    reader: impl Read,
    files: &Path,
    limit: usize,
    #[cfg_attr(not(unix), allow(unused_variables))] keep_execute: bool,
    mut on_file: impl FnMut(PathBuf) -> Result<()>,
) -> Result<()> {
    let metadata_remaining = Cell::new(None);
    let mut archive = tar::Archive::new(TarReader {
        reader,
        remaining: limit,
        metadata_remaining: &metadata_remaining,
    });
    let mut entries = archive.entries().map_err(archive_error)?;
    loop {
        metadata_remaining.set(Some(MAX_TAR_METADATA_BYTES));
        let Some(entry) = entries.next() else { break };
        let mut entry = entry.map_err(archive_error)?;
        let kind = entry.header().entry_type();
        if !kind.is_file() && !kind.is_dir() && !kind.is_pax_global_extensions() {
            return Err(invalid(anyhow!("unsupported tar entry type: {kind:?}")).into());
        }
        if let Some(extensions) = entry.pax_extensions().map_err(archive_error)? {
            for extension in extensions {
                if extension
                    .map_err(archive_error)?
                    .key_bytes()
                    .starts_with(b"GNU.sparse.")
                {
                    return Err(invalid(anyhow!("sparse files are not supported")).into());
                }
            }
        }
        if kind.is_pax_global_extensions() {
            continue;
        }
        metadata_remaining.set(None);
        let path = relative_path(PathBuf::new(), &entry.path().map_err(archive_error)?, false)?;
        let target = files.join(&path);
        if kind.is_dir() {
            if entry.size() != 0 {
                return Err(invalid(anyhow!("tar directory has file data")).into());
            }
            fs::create_dir_all(target).map_err(entry_path_error)?;
            continue;
        }

        let parent = path
            .parent()
            .ok_or_else(|| invalid(anyhow!("tar file has no name")))?;
        #[cfg(unix)]
        let mode = entry.header().mode().map_err(archive_error)?;
        fs::create_dir_all(files.join(parent)).map_err(entry_path_error)?;
        let output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)
            .map_err(entry_path_error)?;
        copy_file(&mut entry, &output)?;
        #[cfg(unix)]
        output.set_permissions(fs::Permissions::from_mode(
            0o600 | if keep_execute { mode & 0o100 } else { 0 },
        ))?;
        on_file(path)?;
    }

    // tar stops at the first zero header; count padding and check gzip through EOF.
    metadata_remaining.set(None);
    let mut reader = archive.into_inner();
    let mut buf = [0; 32 * 1024];
    let mut padding_only = true;
    loop {
        let size = reader.read(&mut buf).map_err(archive_error)?;
        if size == 0 {
            break;
        }
        padding_only &= buf[..size].iter().all(|&byte| byte == 0);
    }
    if !padding_only {
        return Err(invalid(anyhow!("nonzero data after end of tar")).into());
    }

    Ok(())
}

#[cfg(all(test, windows))]
#[test]
fn rejects_windows_drive_stream_parent_and_device_names() {
    for path in [
        "x/C:escape",
        "x/index.html:stream",
        "x/.. /escape",
        "x/CoN .html",
        "x/COM¹",
    ] {
        assert!(
            relative_path(PathBuf::new(), Path::new(path), false).is_err(),
            "{path}"
        );
    }
    assert!(relative_path(PathBuf::new(), Path::new("x/index.html"), false).is_ok());
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use tar::{Builder, EntryType, Header};

    fn append(tar: &mut Builder<Vec<u8>>, name: &str, kind: EntryType, mode: u32, data: &[u8]) {
        let mut header = Header::new_gnu();
        header.set_entry_type(kind);
        header.set_mode(mode);
        header.set_size(data.len() as u64);
        tar.append_data(&mut header, name, data).unwrap();
    }

    fn plugin(tar: &mut Builder<Vec<u8>>, name: &str, command: &str) {
        let descriptor = serde_json::json!({
            "id": "demo",
            "protocolVersion": relay_sdk::PROTOCOL_VERSION,
            "hostVersion": "*",
            "command": command,
        });
        append(
            tar,
            name,
            EntryType::Regular,
            0o644,
            &serde_json::to_vec(&descriptor).unwrap(),
        );
        append(tar, "target/run", EntryType::Regular, 0o4777, b"data");
    }

    fn gzip(tar: &[u8]) -> Vec<u8> {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(tar).unwrap();
        gzip.finish().unwrap()
    }

    #[test]
    fn preserves_nested_layout_and_handles_pax_and_gnu_names() {
        let mut tar = Builder::new(Vec::new());
        append(&mut tar, ".", EntryType::Directory, 0o755, b"");
        tar.append_pax_extensions([("path", b"./plugins/demo/plugin.json".as_slice())])
            .unwrap();
        plugin(&mut tar, "placeholder", "../../target/run");
        let long_name = format!("assets/{}", "a".repeat(120));
        append(&mut tar, &long_name, EntryType::Regular, 0o700, b"asset");
        let files = tempfile::tempdir().unwrap();
        let (descriptor, path) = extract(&gzip(&tar.into_inner().unwrap()), files.path()).unwrap();
        assert_eq!(descriptor.id, "demo");
        assert_eq!(path, Path::new("plugins/demo"));
        assert_eq!(fs::read(files.path().join(long_name)).unwrap(), b"asset");
        let mode = fs::metadata(files.path().join("target/run"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o700);
    }

    #[test]
    fn counts_all_tar_bytes_and_checks_gzip_trailer() {
        let mut tar = Builder::new(Vec::new());
        plugin(&mut tar, "plugin.json", "target/run");
        let tar = tar.into_inner().unwrap();
        let mut gzip = gzip(&tar);
        for (limit, valid) in [(tar.len() - 1, false), (tar.len(), true)] {
            let files = tempfile::tempdir().unwrap();
            let result = extract_tar(MultiGzDecoder::new(&gzip[..]), files.path(), limit);
            if valid {
                assert_eq!(result.unwrap().1, Path::new(""));
            } else {
                assert!(result.unwrap_err().is::<PackageTooLarge>());
            }
        }
        let crc = gzip.len() - 8;
        gzip[crc] ^= 1;
        let files = tempfile::tempdir().unwrap();
        assert!(extract(&gzip, files.path())
            .unwrap_err()
            .is::<InvalidPackage>());
    }

    #[test]
    fn caps_metadata_before_tar_buffers_it() {
        let mut tar = Builder::new(Vec::new());
        append(
            &mut tar,
            "pax",
            EntryType::XHeader,
            0o600,
            &vec![0; MAX_TAR_METADATA_BYTES],
        );
        plugin(&mut tar, "plugin.json", "target/run");
        let files = tempfile::tempdir().unwrap();
        let result = extract(&gzip(&tar.into_inner().unwrap()), files.path());
        assert!(result.unwrap_err().is::<PackageTooLarge>());
    }

    #[test]
    fn rejects_invalid_layouts_and_links() {
        for (name, command, kind) in [
            ("escape", "../run", EntryType::Regular),
            ("target/run", "target/run", EntryType::Regular),
            ("duplicate/plugin.json", "target/run", EntryType::Regular),
            ("link", "target/run", EntryType::Symlink),
            ("link", "target/run", EntryType::Link),
            ("fifo", "target/run", EntryType::Fifo),
            ("../escape", "target/run", EntryType::Regular),
        ] {
            let mut tar = Builder::new(Vec::new());
            plugin(&mut tar, "plugin.json", command);
            tar.append_pax_extensions([("path", name.as_bytes())])
                .unwrap();
            append(&mut tar, "placeholder", kind, 0o600, b"");
            let files = tempfile::tempdir().unwrap();
            let result = extract(&gzip(&tar.into_inner().unwrap()), files.path());
            assert!(
                result.unwrap_err().is::<InvalidPackage>(),
                "{name} {command} {kind:?}"
            );
        }
    }
}
