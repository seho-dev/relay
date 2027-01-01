mod archive;

use anyhow::{bail, ensure, Context, Result};
use archive::extract_web;
use reqwest::{header::LINK, redirect::Policy, Client};
use ring::digest::{digest, Context as DigestContext, SHA256, SHA256_OUTPUT_LEN};
use semver::{Version, VersionReq};
use serde::Deserialize;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{
    sync::{oneshot, OnceCell},
    task::spawn_blocking,
    time::timeout,
};

use crate::{
    install_archive::{MAX_TAR_BYTES, MAX_UPLOAD_BYTES},
    Kernel,
};

const REPO: &str = "seho-dev/relay";
const RELEASE_TAG_PREFIX: &str = "v";
const KERNEL: &str = env!("CARGO_PKG_VERSION");
const MANIFEST: &str = "relay-web.json";
const ARCHIVE: &str = "relay-web.tar.gz";
const INVENTORY: &str = "site-inventory-v2.sha256";
const MAX_SITE_ENTRIES: usize = 16_384;
const MAX_SITE_BYTES: u64 = MAX_TAR_BYTES as u64;
const MAX_RECOVERY_SLOTS: usize = 4;
const MAX_MANIFEST_BYTES: usize = 16 * 1024;
const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_PAGES: usize = 20;
const HTTP_DEADLINE: Duration = Duration::from_secs(120);

pub(crate) struct WebUi {
    site: OnceLock<PathBuf>,
    managed_root: Option<PathBuf>,
    install_attempt: OnceCell<()>,
}

impl WebUi {
    pub(crate) fn open(
        override_dir: Option<PathBuf>,
        legacy_dir: PathBuf,
        data_dir: &Path,
    ) -> Self {
        if let Some(path) = override_dir
            .or_else(|| (!matches!(vacant(&legacy_dir), Ok(true))).then_some(legacy_dir))
        {
            return Self {
                site: OnceLock::from(path),
                managed_root: None,
                install_attempt: OnceCell::new(),
            };
        }

        Self {
            site: OnceLock::new(),
            managed_root: Some(data_dir.join("web-managed")),
            install_attempt: OnceCell::new(),
        }
    }

    pub(crate) fn site(&self) -> Option<&Path> {
        self.site.get().map(PathBuf::as_path)
    }

    pub(crate) async fn install_if_missing(&self, kernel: Arc<Kernel>) {
        self.install_with(ReleaseSource::official, Some(kernel))
            .await;
    }

    async fn install_with(
        &self,
        source: impl FnOnce() -> Result<ReleaseSource> + Send + 'static,
        kernel: Option<Arc<Kernel>>,
    ) {
        let Some(root) = self.managed_root.as_ref().filter(|_| self.site().is_none()) else {
            return;
        };
        self.install_attempt.get_or_init(|| async {
            let scan_root = root.clone();
            let local = spawn_blocking(move || installed_site(&scan_root, &kernel_version())).await;
            let result = match local {
                Ok(Some(site)) => {
                    let _ = self.site.set(site);
                    return;
                }
                Ok(None) => install(root.clone(), source, kernel).await,
                Err(error) => Err(error.into()),
            };
            match result {
                Ok((site, version)) => {
                    eprintln!("installed Relay Web {version} at {}", site.display());
                    let _ = self.site.set(site);
                }
                Err(error) => eprintln!(
                    "Relay Web install failed: {error:#}; the API remains available. Set RELAY_WEB_DIR to a local web bundle or fix the error and restart relayd."
                ),
            }
        }).await;
    }
}

fn kernel_version() -> Version {
    Version::parse(KERNEL).expect("Cargo provides a valid package version")
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn vacant(path: &Path) -> io::Result<bool> {
    match metadata(path)? {
        None => Ok(true),
        Some(info) if info.is_dir() => Ok(fs::read_dir(path)?.next().transpose()?.is_none()),
        Some(_) => Ok(false),
    }
}

fn directory(path: &Path) -> Result<bool> {
    let Some(info) = metadata(path).with_context(|| format!("inspect {}", path.display()))? else {
        return Ok(false);
    };
    ensure!(info.is_dir(), "{} is not a real directory", path.display());
    Ok(true)
}

fn check_site(site: &Path) -> Result<()> {
    ensure!(directory(site)?, "missing {}", site.display());
    ensure!(
        metadata(&site.join("index.html"))?.is_some_and(|info| info.is_file()),
        "{} has no regular root index.html",
        site.display()
    );
    ensure!(
        metadata(&site.join(MANIFEST))?.is_none() && metadata(&site.join(INVENTORY))?.is_none(),
        "web bundle metadata must not be inside the site"
    );
    Ok(())
}

fn installed_site(root: &Path, kernel: &Version) -> Option<PathBuf> {
    if !directory(root).ok()? {
        return None;
    }
    let mut candidates: Vec<_> = fs::read_dir(root)
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let slot = Version::parse(entry.file_name().to_str()?).ok()?;
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let path = entry.path();
            let manifest = local_manifest(&path.join(MANIFEST)).ok()?;
            manifest
                .relayd_version
                .matches(kernel)
                .then_some((manifest.version, slot, path))
        })
        .collect();
    candidates.sort_unstable_by(|a, b| b.cmp(a));
    candidates
        .into_iter()
        .find_map(|(_, _, slot)| check_inventory(&slot).ok().map(|()| slot.join("site")))
}

fn read_inventory(path: &Path) -> Result<[u8; SHA256_OUTPUT_LEN]> {
    ensure!(
        metadata(path)?
            .is_some_and(|info| info.is_file() && info.len() == SHA256_OUTPUT_LEN as u64),
        "invalid web site inventory file"
    );
    let mut file = File::open(path)?;
    let mut inventory = [0; SHA256_OUTPUT_LEN];
    file.read_exact(&mut inventory)?;
    ensure!(
        file.read(&mut [0])? == 0,
        "invalid web site inventory length"
    );
    Ok(inventory)
}

fn check_inventory(slot: &Path) -> Result<()> {
    let inventory = read_inventory(&slot.join(INVENTORY))?;
    ensure!(
        site_inventory(&slot.join("site"))?.as_ref() == inventory,
        "site contents do not match the installed inventory"
    );
    Ok(())
}

fn site_inventory(site: &Path) -> Result<ring::digest::Digest> {
    check_site(site)?;
    let mut directories = vec![site.to_owned()];
    let mut entries = Vec::new();
    let mut remaining_bytes = MAX_SITE_BYTES;
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory)? {
            ensure!(
                entries.len() < MAX_SITE_ENTRIES,
                "web site exceeds {MAX_SITE_ENTRIES} entries"
            );
            let path = entry?.path();
            let info = fs::symlink_metadata(&path)?;
            let relative = path.strip_prefix(site)?.to_owned();
            let size = if info.is_dir() {
                directories.push(path);
                None
            } else {
                ensure!(
                    info.is_file(),
                    "unsupported web site entry {}",
                    relative.display()
                );
                let len = info.len();
                ensure!(
                    len <= remaining_bytes,
                    "web site exceeds {MAX_SITE_BYTES} bytes"
                );
                remaining_bytes -= len;
                Some(len)
            };
            entries.push((relative, size));
        }
    }
    entries.sort_unstable();
    let mut fingerprint = DigestContext::new(&SHA256);
    let mut buffer = [0; 32 * 1024];
    for (path, size) in entries {
        let name = path.as_os_str().as_encoded_bytes();
        fingerprint.update(&(name.len() as u64).to_le_bytes());
        fingerprint.update(name);
        fingerprint.update(&[u8::from(size.is_some())]);
        fingerprint.update(&size.unwrap_or_default().to_le_bytes());
        if let Some(mut remaining) = size {
            let mut file = File::open(site.join(path))?;
            while remaining > 0 {
                let len = remaining.min(buffer.len() as u64) as usize;
                file.read_exact(&mut buffer[..len])?;
                fingerprint.update(&buffer[..len]);
                remaining -= len as u64;
            }
            ensure!(file.read(&mut [0])? == 0, "web site entry changed size");
        }
    }
    Ok(fingerprint.finish())
}

fn local_manifest(path: &Path) -> Result<Manifest> {
    ensure!(
        metadata(path)?
            .is_some_and(|info| info.is_file() && info.len() <= MAX_MANIFEST_BYTES as u64),
        "invalid local {MANIFEST} file"
    );
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_MANIFEST_BYTES,
        "local {MANIFEST} exceeds size limit"
    );
    Manifest::parse(&bytes, None)
}

fn target_slot(root: &Path) -> Result<PathBuf> {
    directory(root)?;
    let slot = root.join(KERNEL);
    if vacant(&slot).with_context(|| format!("inspect web bundle slot {}", slot.display()))? {
        return Ok(slot);
    }

    let incomplete = if directory(&slot)? {
        let manifest = || local_manifest(&slot.join(MANIFEST));
        match metadata(&slot.join(INVENTORY))? {
            Some(info) if info.is_file() => manifest().and_then(|_| check_inventory(&slot)).err(),
            None if directory(&slot.join("site"))? && manifest().is_ok() => {
                Some(anyhow::anyhow!("missing web site inventory"))
            }
            _ => None,
        }
    } else {
        None
    };
    let Some(error) = incomplete else {
        bail!(
            "refusing to overwrite web bundle slot {}; move the existing entry aside",
            slot.display()
        );
    };
    let mut recovery = kernel_version();
    let prefix = if recovery.pre.is_empty() {
        String::new()
    } else {
        format!("{}.", recovery.pre)
    };
    for attempt in 1..=MAX_RECOVERY_SLOTS {
        recovery.pre = semver::Prerelease::new(&format!("{prefix}recovery.{attempt}"))?;
        let candidate = root.join(recovery.to_string());
        if vacant(&candidate)
            .with_context(|| format!("inspect web bundle slot {}", candidate.display()))?
        {
            return Ok(candidate);
        }
    }
    Err(error).with_context(|| {
        format!(
            "no free recovery slots for incomplete web bundle at {}; move an existing slot aside",
            slot.display()
        )
    })
}

async fn install(
    root: PathBuf,
    source: impl FnOnce() -> Result<ReleaseSource> + Send + 'static,
    kernel: Option<Arc<Kernel>>,
) -> Result<(PathBuf, Version)> {
    let check_root = root.clone();
    let (cancel, mut cancelled) = oneshot::channel::<()>();
    let bundle = spawn_blocking(move || {
        target_slot(&check_root)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let result = runtime.block_on(async {
            let source = source()?;
            let version = kernel_version();
            tokio::select! {
                biased;
                _ = &mut cancelled => bail!("web download cancelled"),
                result = timeout(HTTP_DEADLINE, source.fetch(&version)) => {
                    result.context("GitHub release download timed out")?
                }
            }
        });
        // A cancelled OS DNS lookup must not keep the daemon runtime alive.
        runtime.shutdown_background();
        result
    })
    .await??;
    drop(cancel);
    let keep_lock = kernel.clone();
    let commit = async move {
        spawn_blocking(move || {
            // The worker must hold the data-directory lock until publish finishes.
            let _keep_lock = keep_lock;
            publish(&root, bundle)
        })
        .await?
    };
    match kernel {
        Some(kernel) => kernel.operations.run(commit).await,
        None => commit.await,
    }
}

fn publish(root: &Path, bundle: Download) -> Result<(PathBuf, Version)> {
    let actual: String = digest(&SHA256, &bundle.archive)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ensure!(
        actual.eq_ignore_ascii_case(&bundle.manifest.sha256),
        "SHA-256 mismatch for {ARCHIVE} ({RELEASE_TAG_PREFIX}{})",
        bundle.manifest.version
    );

    if !directory(root)? {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(root)
            .with_context(|| format!("create {}", root.display()))?;
    }
    let mut staging = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staging.permissions(fs::Permissions::from_mode(0o700));
    }
    let stage = staging
        .tempdir_in(root)
        .context("create private web bundle staging directory")?;
    let site = stage.path().join("site");
    fs::create_dir(&site).context("create staged web site")?;
    extract_web(&bundle.archive, &site).context("extract web bundle")?;
    let inventory = site_inventory(&site).context("inventory extracted web bundle")?;
    fs::write(stage.path().join(INVENTORY), inventory.as_ref())
        .context("write installed web bundle inventory")?;
    fs::write(stage.path().join(MANIFEST), bundle.manifest_bytes)
        .context("write web bundle manifest")?;

    // The data directory lock excludes another relayd publishing to this slot.
    let slot = target_slot(root)?;
    #[cfg(windows)]
    if directory(&slot)? {
        fs::remove_dir(&slot)
            .with_context(|| format!("remove empty web bundle slot {}", slot.display()))?;
    }
    fs::rename(stage.path(), &slot)
        .with_context(|| format!("publish web bundle at {}", slot.display()))?;
    let _ = stage.keep();
    Ok((slot.join("site"), bundle.manifest.version))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    version: Version,
    relayd_version: VersionReq,
    asset: String,
    sha256: String,
}

impl Manifest {
    fn parse(bytes: &[u8], release: Option<&Version>) -> Result<Self> {
        let manifest: Self = serde_json::from_slice(bytes).context("parse web release manifest")?;
        ensure!(
            manifest.version.pre.is_empty()
                && manifest.version.build.is_empty()
                && release.is_none_or(|version| *version == manifest.version),
            "web release manifest version does not match a stable release tag"
        );
        ensure!(
            manifest.asset == ARCHIVE,
            "web release manifest must name {ARCHIVE}"
        );
        ensure!(
            manifest.sha256.len() == 64
                && manifest.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "web release manifest needs a 64-digit hexadecimal SHA-256"
        );
        Ok(manifest)
    }
}

struct Download {
    manifest: Manifest,
    manifest_bytes: Vec<u8>,
    archive: Vec<u8>,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
}

impl GithubRelease {
    fn web_version(&self) -> Option<Version> {
        if self.draft
            || self.prerelease
            || ![MANIFEST, ARCHIVE].into_iter().all(|name| {
                self.assets
                    .iter()
                    .filter(|asset| asset.name == name)
                    .count()
                    == 1
            })
        {
            return None;
        }
        let version = Version::parse(self.tag_name.strip_prefix(RELEASE_TAG_PREFIX)?).ok()?;
        (version.pre.is_empty() && version.build.is_empty()).then_some(version)
    }
}

struct ReleaseSource {
    client: Client,
    api: String,
    downloads: String,
}

impl ReleaseSource {
    fn official() -> Result<Self> {
        let client = Client::builder()
            .user_agent(concat!("relayd/", env!("CARGO_PKG_VERSION")))
            .no_proxy()
            .https_only(true)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .redirect(Policy::custom(|attempt| {
                let url = attempt.url();
                if attempt.previous().len() > 4
                    || attempt.previous().first().and_then(|url| url.host_str())
                        != Some("github.com")
                    || !matches!(
                        url.host_str(),
                        Some(
                            "release-assets.githubusercontent.com"
                                | "objects.githubusercontent.com"
                                | "github-releases.githubusercontent.com"
                        )
                    )
                    || url.scheme() != "https"
                    || url.port_or_known_default() != Some(443)
                    || !url.username().is_empty()
                    || url.password().is_some()
                {
                    return attempt.error("disallowed GitHub asset redirect");
                }
                attempt.follow()
            }))
            .build()
            .context("configure the GitHub release client")?;
        Ok(Self {
            client,
            api: format!("https://api.github.com/repos/{REPO}/releases"),
            downloads: format!("https://github.com/{REPO}/releases/download"),
        })
    }

    async fn fetch(&self, kernel: &Version) -> Result<Download> {
        let mut versions = Vec::new();
        for page in 1..=MAX_PAGES {
            let url = format!("{}?per_page=50&page={page}", self.api);
            let (bytes, more) = self
                .get(&url, MAX_PAGE_BYTES)
                .await
                .with_context(|| format!("list {REPO} GitHub releases (page {page})"))?;
            let releases: Vec<GithubRelease> =
                serde_json::from_slice(&bytes).context("parse GitHub releases")?;
            versions.extend(releases.iter().filter_map(GithubRelease::web_version));
            if !more {
                break;
            }
            ensure!(
                page < MAX_PAGES,
                "GitHub release pagination exceeds {MAX_PAGES} pages"
            );
        }
        versions.sort_unstable_by(|a, b| b.cmp(a));
        versions.dedup();

        let mut invalid_manifest = None;
        for version in versions {
            let tag = format!("{RELEASE_TAG_PREFIX}{version}");
            let release_url = format!("{}/{tag}", self.downloads);
            let (manifest_bytes, _) = self
                .get(&format!("{release_url}/{MANIFEST}"), MAX_MANIFEST_BYTES)
                .await
                .with_context(|| format!("download {MANIFEST} for {tag}"))?;
            let manifest = match Manifest::parse(&manifest_bytes, Some(&version)) {
                Ok(manifest) => manifest,
                Err(error) => {
                    invalid_manifest.get_or_insert_with(|| {
                        error.context(format!("invalid {MANIFEST} for {tag}"))
                    });
                    continue;
                }
            };
            if manifest.relayd_version.matches(kernel) {
                let (archive, _) = self
                    .get(&format!("{release_url}/{ARCHIVE}"), MAX_UPLOAD_BYTES)
                    .await
                    .with_context(|| format!("download {ARCHIVE} for {tag}"))?;
                return Ok(Download {
                    manifest,
                    manifest_bytes,
                    archive,
                });
            }
        }
        let message = format!("no stable {REPO} web release is compatible with relayd {kernel}");
        match invalid_manifest {
            Some(error) => Err(error.context(message)),
            None => bail!("{message}"),
        }
    }

    async fn get(&self, url: &str, limit: usize) -> Result<(Vec<u8>, bool)> {
        let mut response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        ensure!(
            response.status().is_success(),
            "GitHub returned HTTP {}",
            response.status()
        );
        ensure!(
            response
                .content_length()
                .is_none_or(|size| size <= limit as u64),
            "response exceeds {limit} bytes"
        );
        let more = response
            .headers()
            .get_all(LINK)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|link| {
                link.split(';')
                    .skip(1)
                    .any(|part| part.trim() == "rel=\"next\"")
            });
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            ensure!(
                chunk.len() <= limit - bytes.len(),
                "response exceeds {limit} bytes"
            );
            bytes.extend_from_slice(&chunk);
        }
        Ok((bytes, more))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use poem::{
        endpoint::make_sync,
        http::{header, StatusCode},
        listener::{Acceptor, Listener, TcpListener},
        Request, Response, Server,
    };
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};

    #[test]
    fn checked_in_client_compatibility_includes_the_release_daemon() {
        let config: Value =
            serde_json::from_str(include_str!("../../../../relay.config.json")).unwrap();
        let requirement = config["relaydVersion"]
            .as_str()
            .expect("relaydVersion must be a string");
        let range =
            VersionReq::parse(requirement).unwrap_or_else(|error| panic!("relaydVersion: {error}"));
        assert!(
            range.matches(&kernel_version()),
            "{KERNEL} is outside {range}"
        );
        assert!(
            !range.matches(&Version::new(0, 0, 9)),
            "the config API starts with 0.1.0"
        );
    }

    fn release(tag: &str, draft: bool, prerelease: bool) -> Value {
        json!({"tag_name":tag, "draft":draft, "prerelease":prerelease, "assets":[
            {"name":MANIFEST,"browser_download_url":"https://invalid.test/manifest"},
            {"name":ARCHIVE,"browser_download_url":"https://invalid.test/archive"}
        ]})
    }

    fn manifest(version: &str, requirement: &str, checksum: &str) -> String {
        json!({"version":version, "relaydVersion":requirement, "asset":ARCHIVE, "sha256":checksum})
            .to_string()
    }

    fn archive() -> Vec<u8> {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let mut root = tar::Header::new_gnu();
        root.set_entry_type(tar::EntryType::Directory);
        root.set_mode(0o755);
        root.set_size(0);
        tar.append_data(&mut root, ".", &[][..]).unwrap();
        for (path, contents) in [("./index.html", "Relay"), ("./assets/main.wasm", "wasm")] {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o755);
            header.set_size(contents.len() as u64);
            tar.append_data(&mut header, path, contents.as_bytes())
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn managed(data: &Path) -> WebUi {
        WebUi::open(None, data.join("legacy"), data)
    }

    async fn releases(
        archive: Vec<u8>,
        valid_hash: bool,
        requirement: &str,
    ) -> (ReleaseSource, Arc<Mutex<Vec<String>>>) {
        let acceptor = TcpListener::bind("127.0.0.1:0")
            .into_acceptor()
            .await
            .unwrap();
        let address = *acceptor.local_addr()[0].as_socket_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let checksum: String = if valid_hash {
            digest(&SHA256, &archive)
                .as_ref()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        } else {
            "00".repeat(32)
        };
        let requirement = requirement.to_owned();
        tokio::spawn(
            Server::new_with_acceptor(acceptor).run(make_sync(move |req: Request| {
                let url = req.uri().to_string();
                seen.lock().unwrap().push(url.clone());
                let response = Response::builder();
                match url.as_str() {
                    "/releases?per_page=50&page=1" => response
                        .header(header::LINK, "<https://invalid.test/page2>; rel=\"next\"")
                        .body(
                            json!([
                                release("v1.9.0", false, false),
                                release("v3.0.0", false, false),
                                release("v4.0.0", true, false),
                                release("v5.0.0", false, true),
                                release("v6.0.0-rc.1", false, false),
                                release("v7.0.0+build", false, false),
                                release("web-v9.0.0", false, false),
                                release("app-v8.0.0", false, false)
                            ])
                            .to_string(),
                        ),
                    "/releases?per_page=50&page=2" => response.body(
                        json!([
                            release("v1.10.0", false, false),
                            release("v2.0.0", false, false)
                        ])
                        .to_string(),
                    ),
                    "/download/v3.0.0/relay-web.json" => {
                        response.body(manifest("3.0.1", "*", &checksum))
                    }
                    "/download/v2.0.0/relay-web.json" => {
                        response.body(manifest("2.0.0", "<0.0.1", &checksum))
                    }
                    "/download/v1.9.0/relay-web.json" => {
                        response.body(manifest("1.9.0", &requirement, &checksum))
                    }
                    "/download/v1.10.0/relay-web.json" => {
                        response.body(manifest("1.10.0", &requirement, &checksum))
                    }
                    "/download/v1.10.0/relay-web.tar.gz" => response.body(archive.clone()),
                    _ => response.status(StatusCode::NOT_FOUND).finish(),
                }
            })),
        );
        (
            ReleaseSource {
                client: Client::builder().no_proxy().build().unwrap(),
                api: format!("http://{address}/releases"),
                downloads: format!("http://{address}/download"),
            },
            requests,
        )
    }

    #[tokio::test]
    async fn installs_highest_stable_compatible_release_without_exposing_manifest() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("web-managed");
        let old = root.join("0.0.1");
        fs::create_dir_all(old.join("site")).unwrap();
        fs::write(old.join("site/index.html"), b"old").unwrap();
        fs::write(
            old.join(MANIFEST),
            manifest("9.0.0", "<0.0.1", &"00".repeat(32)),
        )
        .unwrap();
        fs::write(
            old.join(INVENTORY),
            site_inventory(&old.join("site")).unwrap().as_ref(),
        )
        .unwrap();
        let slot = root.join(KERNEL);
        fs::create_dir(&slot).unwrap();
        let web = managed(data.path());
        assert!(web.site().is_none());

        let (source, requests) = releases(archive(), true, &format!("={KERNEL}")).await;
        web.install_with(|| Ok(source), None).await;
        assert_eq!(
            *requests.lock().unwrap(),
            [
                "/releases?per_page=50&page=1",
                "/releases?per_page=50&page=2",
                "/download/v3.0.0/relay-web.json",
                "/download/v2.0.0/relay-web.json",
                "/download/v1.10.0/relay-web.json",
                "/download/v1.10.0/relay-web.tar.gz",
            ]
        );
        let site = slot.join("site");
        assert_eq!(web.site(), Some(site.as_path()));
        assert_eq!(fs::read(site.join("index.html")).unwrap(), b"Relay");
        assert_eq!(fs::read(site.join("assets/main.wasm")).unwrap(), b"wasm");
        assert!(!site.join(MANIFEST).exists());
        assert!(slot.join(MANIFEST).is_file());
        assert!(!site.join(INVENTORY).exists());
        assert!(slot.join(INVENTORY).is_file());
        assert_eq!(fs::read(old.join("site/index.html")).unwrap(), b"old");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&slot).unwrap().permissions().mode() & 0o077, 0);
            assert_eq!(
                fs::metadata(site.join("index.html"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o111,
                0
            );
        }

        let reopened = managed(data.path());
        assert!(reopened.site().is_none());
        reopened
            .install_with(
                || panic!("installed web bundle must not request a release"),
                None,
            )
            .await;
        assert_eq!(reopened.site(), Some(site.as_path()));

        fs::write(old.join(MANIFEST), manifest("9.0.0", "*", &"00".repeat(32))).unwrap();
        let fallback = root.join("0.0.2");
        fs::rename(&slot, &fallback).unwrap();
        let reused = managed(data.path());
        reused
            .install_with(
                || panic!("compatible slot from another kernel must not request a release"),
                None,
            )
            .await;
        assert_eq!(reused.site(), Some(old.join("site").as_path()));

        fs::write(old.join("site/index.html"), b"bad").unwrap();
        let reused = managed(data.path());
        reused
            .install_with(
                || panic!("valid lower slot must not request a release"),
                None,
            )
            .await;
        assert_eq!(reused.site(), Some(fallback.join("site").as_path()));
    }

    #[tokio::test]
    async fn damaged_bundle_reinstalls_into_a_recovery_slot_without_touching_the_original() {
        for (relative, contents) in [
            ("site/assets/main.wasm", None),
            ("site/assets/main.wasm", Some(b"oops".as_slice())),
            (INVENTORY, None),
        ] {
            let data = tempfile::tempdir().unwrap();
            let root = data.path().join("web-managed");
            let slot = root.join(KERNEL);
            let path = slot.join(relative);
            let web = managed(data.path());
            let (source, _) = releases(archive(), true, "*").await;
            web.install_with(|| Ok(source), None).await;
            assert_eq!(web.site(), Some(slot.join("site").as_path()));
            match contents {
                Some(contents) => fs::write(&path, contents).unwrap(),
                None => fs::remove_file(&path).unwrap(),
            }

            let damaged = managed(data.path());
            let occupied = target_slot(&root).unwrap();
            fs::create_dir(&occupied).unwrap();
            fs::write(occupied.join("keep"), b"existing").unwrap();
            let candidate = target_slot(&root).unwrap();
            assert_ne!(candidate, slot);
            assert_ne!(candidate, occupied);
            let (source, requests) = releases(archive(), true, "*").await;
            damaged.install_with(|| Ok(source), None).await;
            let recovered = candidate.join("site");
            assert_eq!(damaged.site(), Some(recovered.as_path()));
            assert_eq!(
                fs::read(recovered.join("assets/main.wasm")).unwrap(),
                b"wasm"
            );
            assert!(requests
                .lock()
                .unwrap()
                .iter()
                .any(|url| url.ends_with(ARCHIVE)));
            match contents {
                Some(contents) => assert_eq!(fs::read(&path).unwrap(), contents),
                None => assert!(metadata(&path).unwrap().is_none()),
            }
            assert!(slot.join("site/index.html").is_file());
            assert!(slot.join(MANIFEST).is_file());
            assert_eq!(fs::read(occupied.join("keep")).unwrap(), b"existing");
            assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
            let reopened = managed(data.path());
            reopened
                .install_with(|| panic!("recovered slot must not request a release"), None)
                .await;
            assert_eq!(reopened.site(), Some(recovered.as_path()));
        }
    }

    #[tokio::test]
    async fn no_compatible_release_reports_the_first_invalid_manifest() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("web-managed");
        let (source, requests) = releases(archive(), true, "=18446744073709551615.0.0").await;
        let result = install(root.clone(), || Ok(source), None).await;
        let error = format!("{:#}", result.err().expect("no compatible release"));
        assert!(error.contains("no stable"), "{error}");
        assert!(error.contains("v3.0.0"), "{error}");
        assert!(
            error.contains("does not match a stable release tag"),
            "{error}"
        );
        assert!(requests
            .lock()
            .unwrap()
            .iter()
            .all(|url| !url.ends_with(ARCHIVE)));
        assert!(!root.exists());
    }

    #[tokio::test]
    async fn wrong_checksum_leaves_no_managed_files_and_does_not_retry() {
        let data = tempfile::tempdir().unwrap();
        let web = managed(data.path());
        let (source, requests) = releases(archive(), false, "*").await;
        web.install_with(|| Ok(source), None).await;
        assert_eq!(
            requests.lock().unwrap().last().map(String::as_str),
            Some("/download/v1.10.0/relay-web.tar.gz")
        );
        assert!(web.site().is_none());
        assert!(!data.path().join("web-managed").exists());
        web.install_with(|| panic!("failed install should not retry"), None)
            .await;
    }

    #[tokio::test]
    async fn invalid_archive_cleans_staging_without_publishing() {
        let data = tempfile::tempdir().unwrap();
        let web = managed(data.path());
        let (source, _) = releases(b"not a gzip archive".to_vec(), true, "*").await;
        web.install_with(|| Ok(source), None).await;
        assert!(web.site().is_none());
        assert!(fs::read_dir(data.path().join("web-managed"))
            .unwrap()
            .next()
            .is_none());
    }

    #[tokio::test]
    async fn download_runs_outside_operations_but_shutdown_rejects_publish() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("web-managed");
        let kernel = Kernel::open(data.path(), data.path().join("plugins"))
            .await
            .unwrap();
        kernel.shutdown().await;

        let (source, requests) = releases(archive(), true, "*").await;
        let error = install(root.clone(), || Ok(source), Some(kernel))
            .await
            .err()
            .expect("shutdown must reject publish");
        assert!(error.to_string().contains("kernel is shutting down"));
        assert!(requests.lock().unwrap().last().unwrap().ends_with(ARCHIVE));
        assert!(!root.exists());
    }

    #[test]
    fn cancelling_download_releases_the_daemon_blocking_worker() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let data = tempfile::tempdir().unwrap();
            let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            let api = format!("http://{}/releases", listener.local_addr().unwrap());
            let (started_tx, started_rx) = oneshot::channel();
            let (_release_tx, release_rx) = std::sync::mpsc::channel::<()>();
            let install = tokio::spawn(install(
                data.path().join("web-managed"),
                move || {
                    spawn_blocking(move || {
                        let _ = started_tx.send(());
                        let _ = release_rx.recv();
                    });
                    Ok(ReleaseSource {
                        client: Client::builder().no_proxy().build()?,
                        api,
                        downloads: String::new(),
                    })
                },
                None,
            ));
            timeout(Duration::from_secs(2), started_rx)
                .await
                .unwrap()
                .unwrap();
            install.abort();
            assert!(install.await.unwrap_err().is_cancelled());
            timeout(Duration::from_secs(2), spawn_blocking(|| ()))
                .await
                .unwrap()
                .unwrap();
        });
    }

    #[tokio::test]
    async fn manual_directories_never_request_releases() {
        let data = tempfile::tempdir().unwrap();
        let manual = data.path().join("missing-override");
        let legacy = data.path().join("legacy");
        fs::create_dir(&legacy).unwrap();
        fs::write(legacy.join("keep"), b"manual").unwrap();
        for (override_dir, selected) in [(Some(manual.clone()), manual), (None, legacy.clone())] {
            let web = WebUi::open(override_dir, legacy.clone(), data.path());
            assert_eq!(web.site(), Some(selected.as_path()));
            web.install_with(
                || panic!("manual directory must not request a release"),
                None,
            )
            .await;
        }
        assert!(!data.path().join("web-managed").exists());
        assert_eq!(fs::read(legacy.join("keep")).unwrap(), b"manual");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_links_and_occupied_targets_are_not_followed_or_replaced() {
        use std::os::unix::fs::symlink;

        let data = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = data.path().join("web-managed");
        let slot = root.join(KERNEL);
        symlink(outside.path(), &root).unwrap();
        let web = managed(data.path());
        assert!(web.site().is_none());
        web.install_with(
            || panic!("linked managed root must not request a release"),
            None,
        )
        .await;
        assert!(fs::read_dir(outside.path()).unwrap().next().is_none());

        fs::remove_file(&root).unwrap();
        fs::create_dir(&root).unwrap();
        symlink(outside.path(), &slot).unwrap();
        let web = managed(data.path());
        assert!(web.site().is_none());
        web.install_with(|| panic!("linked slot must not request a release"), None)
            .await;
        assert!(fs::symlink_metadata(&slot).unwrap().is_symlink());

        fs::remove_file(&slot).unwrap();
        fs::create_dir(&slot).unwrap();
        fs::write(outside.path().join("index.html"), b"outside").unwrap();
        symlink(outside.path(), slot.join("site")).unwrap();
        fs::write(outside.path().join(INVENTORY), [0; SHA256_OUTPUT_LEN]).unwrap();
        symlink(outside.path().join(INVENTORY), slot.join(INVENTORY)).unwrap();
        fs::write(
            slot.join(MANIFEST),
            manifest("1.0.0", "*", &"00".repeat(32)),
        )
        .unwrap();
        let web = managed(data.path());
        assert!(web.site().is_none());
        web.install_with(|| panic!("occupied slot must not request a release"), None)
            .await;
        fs::remove_file(slot.join(INVENTORY)).unwrap();
        let web = managed(data.path());
        assert!(web.site().is_none());
        web.install_with(|| panic!("linked site must not request a release"), None)
            .await;
        assert!(slot.join(MANIFEST).is_file());
        assert!(fs::symlink_metadata(slot.join("site"))
            .unwrap()
            .is_symlink());

        fs::remove_file(slot.join("site")).unwrap();
        fs::create_dir(slot.join("site")).unwrap();
        fs::write(slot.join("site/index.html"), b"manual").unwrap();
        fs::write(slot.join(MANIFEST), b"not a bundle manifest").unwrap();
        let web = managed(data.path());
        assert!(web.site().is_none());
        web.install_with(
            || panic!("unrecognized slot must not request a release"),
            None,
        )
        .await;
        assert_eq!(fs::read(slot.join("site/index.html")).unwrap(), b"manual");
    }
}
