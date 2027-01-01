use anyhow::{anyhow, ensure, Context, Result};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use poem::{
    http::{header, Uri},
    web::RemoteAddr,
    Request,
};
use ring::{
    digest::{digest, SHA256},
    hmac, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{ErrorKind, Read},
    net::{IpAddr, Ipv4Addr},
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use tokio::sync::{watch, OwnedMutexGuard, Semaphore};

pub(crate) const SESSION_COOKIE_NAME: &str = "relay_session";
pub(crate) const SESSION_TTL_SECS: u64 = 2_592_000; // 30 days
pub(crate) const PBKDF2_ITERATIONS: u32 = 600_000;
const PBKDF2_SALT_LEN: usize = 16;
const PBKDF2_DK_LEN: usize = 32;
const PBKDF2_PREFIX: &str = "pbkdf2$sha256$";
const SESSION_VERSION: &str = "v1";
const SESSION_JTI_LEN: usize = 18;
const WS_TICKET_LEN: usize = 24;
const WS_TICKET_TTL: Duration = Duration::from_secs(30);
const WS_TICKET_MAX: usize = 1024;
const REVOCATIONS_FILE: &str = "session-revocations.json";
const MAX_REVOCATIONS: usize = 16_384;
const MAX_REVOCATION_BYTES: u64 = 1_048_576;
const PBKDF2_WORKERS: usize = 2;
const RATE_LIMIT_MAX_ENTRIES: usize = 4096;
const RATE_LIMIT_MAX_FAILURES: u32 = 5;
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const RATE_LIMIT_LOCKOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub(crate) enum AuthCredential {
    None,
    PasswordHash(String),
    RawToken(String),
}

impl AuthCredential {
    pub(crate) fn is_present(&self) -> bool {
        !matches!(self, Self::None)
    }

    fn fingerprint(&self) -> [u8; 32] {
        let repr = match self {
            Self::None => b"none" as &[u8],
            Self::PasswordHash(hash) => hash.as_bytes(),
            Self::RawToken(token) => token.as_bytes(),
        };
        let mut out = [0u8; 32];
        out.copy_from_slice(digest(&SHA256, repr).as_ref());
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionClaims {
    jti: String,
    pub(crate) exp: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum VerifiedSession {
    #[default]
    Unbound,
    Session(SessionClaims),
}

struct WsTicket {
    session: VerifiedSession,
    expires_at: Instant,
}

struct Revocations {
    entries: HashMap<String, u64>,
    durability_pending: bool,
}

fn load_revocations(data: &Path) -> Result<HashMap<String, u64>> {
    let path = data.join(REVOCATIONS_FILE);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(err) => return Err(err.into()),
    };
    ensure!(metadata.is_file(), "revocations are not a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            metadata.permissions().mode() & 0o077 == 0,
            "revocations are not private"
        );
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_REVOCATION_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_REVOCATION_BYTES,
        "revocation file is too large"
    );
    let mut entries: HashMap<String, u64> = serde_json::from_slice(&bytes)?;
    ensure!(
        entries.len() <= MAX_REVOCATIONS,
        "too many session revocations"
    );
    ensure!(
        entries.keys().all(|jti| valid_jti(jti)),
        "invalid revoked session ID"
    );
    // An earlier process may have exited after rename but before syncing the directory.
    File::open(data)?.sync_all()?;
    let now = now_unix_secs();
    entries.retain(|_, exp| *exp > now);
    Ok(entries)
}

fn valid_jti(jti: &str) -> bool {
    jti.len() == SESSION_JTI_LEN * 4 / 3
        && jti
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

struct AttemptWindow {
    failures: u32,
    window_start: Instant,
    blocked_until: Option<Instant>,
}

pub(crate) struct AuthState {
    credential: AuthCredential,
    signing_key: hmac::Key,
    trust_proxy: bool,
    verified_password_tag: Mutex<Option<[u8; 32]>>,
    data: PathBuf,
    revocations: Mutex<Revocations>,
    revocation_writer: Arc<tokio::sync::Mutex<()>>,
    revocation_tx: watch::Sender<u64>,
    ws_tickets: Mutex<HashMap<String, WsTicket>>,
    rate_limits: Mutex<HashMap<IpAddr, AttemptWindow>>,
    pbkdf2_slots: Arc<Semaphore>,
}

impl AuthState {
    pub(crate) fn open(
        secret_key: &[u8; 32],
        credential: AuthCredential,
        trust_proxy: bool,
        data: &Path,
    ) -> Result<Self> {
        let entries = load_revocations(data).context("load session revocations")?;
        let master = hmac::Key::new(hmac::HMAC_SHA256, secret_key);
        let mut material = Vec::with_capacity(64);
        material.extend_from_slice(b"relayd-session-v1:");
        material.extend_from_slice(&credential.fingerprint());
        let derived = hmac::sign(&master, &material);
        let signing_key = hmac::Key::new(hmac::HMAC_SHA256, derived.as_ref());
        let (revocation_tx, _) = watch::channel(0u64);
        Ok(Self {
            credential,
            signing_key,
            trust_proxy,
            verified_password_tag: Mutex::new(None),
            data: data.to_owned(),
            revocations: Mutex::new(Revocations {
                entries,
                durability_pending: false,
            }),
            revocation_writer: Arc::new(tokio::sync::Mutex::new(())),
            revocation_tx,
            ws_tickets: Mutex::new(HashMap::new()),
            rate_limits: Mutex::new(HashMap::new()),
            pbkdf2_slots: Arc::new(Semaphore::new(PBKDF2_WORKERS)),
        })
    }

    pub(crate) fn is_required(&self) -> bool {
        self.credential.is_present()
    }

    pub(crate) fn trust_proxy(&self) -> bool {
        self.trust_proxy
    }

    pub(crate) fn subscribe_revocations(&self) -> watch::Receiver<u64> {
        self.revocation_tx.subscribe()
    }

    fn claims_are_active(&self, claims: &SessionClaims) -> bool {
        let now = now_unix_secs();
        claims.exp > now
            && !self
                .revocations
                .lock()
                .unwrap()
                .entries
                .contains_key(&claims.jti)
    }

    pub(crate) fn session_is_active(&self, session: &VerifiedSession) -> bool {
        match session {
            VerifiedSession::Unbound => true,
            VerifiedSession::Session(claims) => self.claims_are_active(claims),
        }
    }

    pub(crate) async fn revocation_write_guard(&self) -> OwnedMutexGuard<()> {
        self.revocation_writer.clone().lock_owned().await
    }

    pub(crate) fn revoke_session(
        &self,
        _writer: OwnedMutexGuard<()>,
        claims: SessionClaims,
    ) -> Result<()> {
        let now = now_unix_secs();
        if claims.exp <= now {
            return Ok(());
        }
        let current = self.revocations.lock().unwrap();
        if current.entries.contains_key(&claims.jti) {
            let pending = current.durability_pending;
            drop(current);
            if pending {
                self.sync_revocations(&File::open(&self.data)?)?;
            }
            return Ok(());
        }
        let mut entries = current.entries.clone();
        drop(current);
        entries.retain(|_, exp| *exp > now);
        ensure!(
            entries.len() < MAX_REVOCATIONS,
            "session revocation capacity reached"
        );
        entries.insert(claims.jti, claims.exp);

        let directory = File::open(&self.data)?;
        let mut file = NamedTempFile::new_in(&self.data)?;
        serde_json::to_writer(&mut file, &entries)?;
        file.as_file().sync_all()?;
        file.persist(self.data.join(REVOCATIONS_FILE))?;
        // Once renamed, keep enforcing the new list even if directory sync fails.
        *self.revocations.lock().unwrap() = Revocations {
            entries,
            durability_pending: true,
        };
        self.revocation_tx.send_modify(|v| *v = v.wrapping_add(1));
        self.sync_revocations(&directory)
    }

    fn sync_revocations(&self, directory: &File) -> Result<()> {
        directory
            .sync_all()
            .context("session revocation durability is unconfirmed")?;
        self.revocations.lock().unwrap().durability_pending = false;
        Ok(())
    }

    pub(crate) fn issue_session(&self) -> Result<(String, u64)> {
        self.issue_session_until(now_unix_secs() + SESSION_TTL_SECS)
    }

    pub(crate) fn issue_session_until(&self, exp: u64) -> Result<(String, u64)> {
        let mut jti_bytes = [0u8; SESSION_JTI_LEN];
        random_bytes(&mut jti_bytes)?;
        let jti = URL_SAFE_NO_PAD.encode(jti_bytes);
        let payload = format!("{SESSION_VERSION}.{exp}.{jti}");
        let sig = hmac::sign(&self.signing_key, payload.as_bytes());
        let token = format!("{payload}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()));
        Ok((token, exp))
    }

    // Logout also needs signed claims from already-revoked tokens for durability retries.
    pub(crate) fn signed_session_claims(&self, token: &str) -> Option<SessionClaims> {
        let mut parts = token.split('.');
        let version = parts.next()?;
        let exp_str = parts.next()?;
        let jti = parts.next()?;
        let sig_b64 = parts.next()?;
        if parts.next().is_some() || version != SESSION_VERSION || !valid_jti(jti) {
            return None;
        }
        let exp: u64 = exp_str.parse().ok()?;
        if sig_b64.len() != 43 {
            return None;
        }
        let sig_bytes = URL_SAFE_NO_PAD.decode(sig_b64).ok()?;
        let payload = format!("{version}.{exp_str}.{jti}");
        hmac::verify(&self.signing_key, payload.as_bytes(), &sig_bytes).ok()?;
        Some(SessionClaims {
            jti: jti.to_owned(),
            exp,
        })
    }

    pub(crate) fn verify_session_token(&self, token: &str) -> Option<VerifiedSession> {
        let claims = self.signed_session_claims(token)?;
        self.claims_are_active(&claims)
            .then_some(VerifiedSession::Session(claims))
    }

    pub(crate) fn direct_credential_matches_fast(&self, credential: &str) -> bool {
        match &self.credential {
            AuthCredential::None => true,
            AuthCredential::RawToken(expected) => self.raw_token_matches(credential, expected),
            AuthCredential::PasswordHash(_) => self.cached_password_matches(credential),
        }
    }

    pub(crate) fn uses_password_hash(&self) -> bool {
        matches!(self.credential, AuthCredential::PasswordHash(_))
    }

    pub(crate) async fn pbkdf2_work<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<Option<T>> {
        let Ok(permit) = self.pbkdf2_slots.clone().try_acquire_owned() else {
            return Ok(None);
        };
        Ok(Some(
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                work()
            })
            .await?,
        ))
    }

    pub(crate) async fn verify_password(&self, password: String) -> Result<Option<bool>> {
        Ok(Some(match &self.credential {
            AuthCredential::None => true,
            AuthCredential::RawToken(expected) => self.raw_token_matches(&password, expected),
            AuthCredential::PasswordHash(encoded) => {
                if self.cached_password_matches(&password) {
                    return Ok(Some(true));
                }
                let encoded = encoded.clone();
                let pw = password.clone();
                let Some(matched) = self
                    .pbkdf2_work(move || verify_password_hash(&pw, &encoded))
                    .await?
                else {
                    return Ok(None);
                };
                if matched {
                    let tag = self.password_cache_tag(&password);
                    *self.verified_password_tag.lock().unwrap() = Some(tag);
                }
                matched
            }
        }))
    }

    fn raw_token_matches(&self, candidate: &str, expected: &str) -> bool {
        let tag = hmac::sign(&self.signing_key, expected.as_bytes());
        hmac::verify(&self.signing_key, candidate.as_bytes(), tag.as_ref()).is_ok()
    }

    fn cached_password_matches(&self, candidate: &str) -> bool {
        let Some(expected) = *self.verified_password_tag.lock().unwrap() else {
            return false;
        };
        let mut msg = Vec::with_capacity(candidate.len() + 16);
        msg.extend_from_slice(b"relayd-pw-cache:");
        msg.extend_from_slice(candidate.as_bytes());
        hmac::verify(&self.signing_key, &msg, &expected).is_ok()
    }

    fn password_cache_tag(&self, password: &str) -> [u8; 32] {
        let mut msg = Vec::with_capacity(password.len() + 16);
        msg.extend_from_slice(b"relayd-pw-cache:");
        msg.extend_from_slice(password.as_bytes());
        let sig = hmac::sign(&self.signing_key, &msg);
        let mut out = [0u8; 32];
        out.copy_from_slice(sig.as_ref());
        out
    }

    pub(crate) fn issue_ws_ticket(&self, session: VerifiedSession) -> Result<String> {
        let mut bytes = [0u8; WS_TICKET_LEN];
        random_bytes(&mut bytes)?;
        let ticket = URL_SAFE_NO_PAD.encode(bytes);
        let now = Instant::now();
        let mut tickets = self.ws_tickets.lock().unwrap();
        tickets.retain(|_, entry| entry.expires_at > now);
        ensure!(
            tickets.len() < WS_TICKET_MAX,
            "too many pending WebSocket tickets"
        );
        tickets.insert(
            ticket.clone(),
            WsTicket {
                session,
                expires_at: now + WS_TICKET_TTL,
            },
        );
        Ok(ticket)
    }

    pub(crate) fn consume_ws_ticket(&self, ticket: &str) -> Option<VerifiedSession> {
        let now = Instant::now();
        let entry = self.ws_tickets.lock().unwrap().remove(ticket)?;
        (entry.expires_at > now && self.session_is_active(&entry.session)).then_some(entry.session)
    }

    pub(crate) fn check_rate_limit(&self, ip: IpAddr) -> Option<u64> {
        let now = Instant::now();
        let mut limits = self.rate_limits.lock().unwrap();
        let entry = limits.get_mut(&ip)?;
        if let Some(until) = entry.blocked_until {
            if until > now {
                return Some(until.duration_since(now).as_secs().max(1));
            }
            entry.blocked_until = None;
            entry.failures = 0;
            entry.window_start = now;
        } else if now.duration_since(entry.window_start) >= RATE_LIMIT_WINDOW {
            limits.remove(&ip);
        }
        None
    }

    pub(crate) fn record_failure(&self, ip: IpAddr) -> Option<u64> {
        let now = Instant::now();
        let mut limits = self.rate_limits.lock().unwrap();
        if limits.len() >= RATE_LIMIT_MAX_ENTRIES && !limits.contains_key(&ip) {
            limits.retain(|_, entry| {
                entry.blocked_until.is_some_and(|until| until > now)
                    || now.duration_since(entry.window_start) < RATE_LIMIT_WINDOW
            });
            if limits.len() >= RATE_LIMIT_MAX_ENTRIES {
                if let Some(oldest) = limits
                    .iter()
                    .min_by_key(|(_, entry)| entry.window_start)
                    .map(|(k, _)| *k)
                {
                    limits.remove(&oldest);
                }
            }
        }
        let entry = limits.entry(ip).or_insert(AttemptWindow {
            failures: 0,
            window_start: now,
            blocked_until: None,
        });
        if let Some(until) = entry.blocked_until {
            if until > now {
                return Some(until.duration_since(now).as_secs().max(1));
            }
            entry.blocked_until = None;
            entry.failures = 0;
            entry.window_start = now;
        } else if now.duration_since(entry.window_start) >= RATE_LIMIT_WINDOW {
            entry.failures = 0;
            entry.window_start = now;
        }
        entry.failures += 1;
        if entry.failures >= RATE_LIMIT_MAX_FAILURES {
            let until = now + RATE_LIMIT_LOCKOUT;
            entry.blocked_until = Some(until);
            return Some(RATE_LIMIT_LOCKOUT.as_secs());
        }
        None
    }

    pub(crate) fn clear_failures(&self, ip: IpAddr) {
        self.rate_limits.lock().unwrap().remove(&ip);
    }
}

pub(crate) fn validate_ui_password(password: &str) -> Result<()> {
    let len = password.len();
    ensure!(
        (8..=256).contains(&len),
        "access password must be between 8 and 256 bytes"
    );
    ensure!(
        !password.trim().is_empty(),
        "access password cannot be blank"
    );
    ensure!(
        !password.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f),
        "access password cannot contain control characters"
    );
    Ok(())
}

pub(crate) fn hash_password(password: &str) -> Result<String> {
    validate_ui_password(password)?;
    let mut salt = [0u8; PBKDF2_SALT_LEN];
    random_bytes(&mut salt)?;
    let mut dk = [0u8; PBKDF2_DK_LEN];
    let iterations = NonZeroU32::new(PBKDF2_ITERATIONS).unwrap();
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        &salt,
        password.as_bytes(),
        &mut dk,
    );
    Ok(format!(
        "{PBKDF2_PREFIX}{PBKDF2_ITERATIONS}${}${}",
        STANDARD.encode(salt),
        STANDARD.encode(dk)
    ))
}

fn parse_password_hash(encoded: &str) -> Result<(NonZeroU32, Vec<u8>, Vec<u8>)> {
    let rest = encoded
        .strip_prefix(PBKDF2_PREFIX)
        .ok_or_else(|| anyhow!("invalid password hash prefix"))?;
    let mut parts = rest.split('$');
    let iter_str = parts
        .next()
        .ok_or_else(|| anyhow!("missing password hash iterations"))?;
    let salt_b64 = parts
        .next()
        .ok_or_else(|| anyhow!("missing password hash salt"))?;
    let dk_b64 = parts
        .next()
        .ok_or_else(|| anyhow!("missing password hash key"))?;
    ensure!(parts.next().is_none(), "invalid password hash format");
    let iterations: u32 = iter_str
        .parse()
        .context("invalid password hash iterations")?;
    let iterations = NonZeroU32::new(iterations)
        .ok_or_else(|| anyhow!("password hash iterations must be > 0"))?;
    ensure!(
        (10_000..=5_000_000).contains(&iterations.get()),
        "password hash iterations out of range"
    );
    let salt = STANDARD
        .decode(salt_b64)
        .context("invalid password hash salt")?;
    let dk = STANDARD
        .decode(dk_b64)
        .context("invalid password hash key")?;
    ensure!(
        salt.len() == PBKDF2_SALT_LEN,
        "invalid password hash salt length"
    );
    ensure!(
        dk.len() == PBKDF2_DK_LEN,
        "invalid password hash key length"
    );
    Ok((iterations, salt, dk))
}

pub(crate) fn validate_password_hash(encoded: &str) -> Result<()> {
    parse_password_hash(encoded).map(|_| ())
}

pub(crate) fn verify_password_hash(password: &str, encoded: &str) -> bool {
    let Ok((iterations, salt, dk)) = parse_password_hash(encoded) else {
        return false;
    };
    pbkdf2::verify(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        &salt,
        password.as_bytes(),
        &dk,
    )
    .is_ok()
}

pub(crate) fn extract_bearer(req: &Request) -> Option<String> {
    let value = req.headers().get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_owned())
    }
}

pub(crate) fn extract_session_cookie(req: &Request) -> Option<String> {
    for header_val in req.headers().get_all(header::COOKIE) {
        let Ok(raw) = header_val.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            let part = part.trim();
            if let Some((name, value)) = part.split_once('=') {
                if name.trim() == SESSION_COOKIE_NAME {
                    let value = value.trim();
                    if !value.is_empty() {
                        return Some(value.to_owned());
                    }
                }
            }
        }
    }
    None
}

pub(crate) fn build_session_cookie(token: &str, max_age: u64, secure: bool) -> String {
    if secure {
        format!("{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age}; Secure")
    } else {
        format!("{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age}")
    }
}

pub(crate) fn clear_session_cookie(secure: bool) -> String {
    if secure {
        format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0; Secure")
    } else {
        format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0")
    }
}

pub(crate) fn is_https_request(req: &Request, trust_proxy: bool) -> bool {
    if trust_proxy {
        if let Some(proto) = req
            .headers()
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
        {
            return proto.trim().eq_ignore_ascii_case("https");
        }
    }
    req.scheme().as_str().eq_ignore_ascii_case("https")
}

pub(crate) fn extract_client_ip(req: &Request, trust_proxy: bool) -> IpAddr {
    if trust_proxy {
        if let Some(ip) = req
            .headers()
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .and_then(|v| v.trim().parse::<IpAddr>().ok())
        {
            return ip;
        }
    }
    if let Some(addr) = req.data::<RemoteAddr>() {
        if let Some(socket) = addr.as_socket_addr() {
            return socket.ip();
        }
    }
    if let Some(socket) = req.remote_addr().as_socket_addr() {
        return socket.ip();
    }
    IpAddr::V4(Ipv4Addr::LOCALHOST)
}

fn default_port(scheme: &str) -> Option<u16> {
    if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("ws") {
        Some(80)
    } else if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("wss") {
        Some(443)
    } else {
        None
    }
}

fn request_host_authority(req: &Request, trust_proxy: bool) -> Option<String> {
    if trust_proxy {
        if let Some(forwarded) = req
            .headers()
            .get("x-forwarded-host")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return Some(forwarded.to_owned());
        }
    }
    req.headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn request_scheme(req: &Request, trust_proxy: bool) -> String {
    if is_https_request(req, trust_proxy) {
        "https".to_owned()
    } else {
        "http".to_owned()
    }
}

fn parse_host_port(authority: &str, scheme: &str) -> Option<(String, u16)> {
    let uri: Uri = format!("{scheme}://{authority}").parse().ok()?;
    let host = uri.host()?.to_ascii_lowercase();
    let port = uri.port_u16().or_else(|| default_port(scheme))?;
    Some((host, port))
}

pub(crate) fn is_same_origin(req: &Request, trust_proxy: bool) -> bool {
    let Some(origin_str) = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Ok(origin_uri) = origin_str.parse::<Uri>() else {
        return false;
    };
    let Some(origin_scheme) = origin_uri.scheme_str() else {
        return false;
    };
    let normalized_origin_scheme = if origin_scheme.eq_ignore_ascii_case("https") {
        "https"
    } else if origin_scheme.eq_ignore_ascii_case("http") {
        "http"
    } else {
        return false;
    };
    let Some(origin_host) = origin_uri.host() else {
        return false;
    };
    let Some(origin_port) = origin_uri
        .port_u16()
        .or_else(|| default_port(normalized_origin_scheme))
    else {
        return false;
    };
    let req_scheme = request_scheme(req, trust_proxy);
    let Some(req_authority) = request_host_authority(req, trust_proxy) else {
        return false;
    };
    let Some((req_host, req_port)) = parse_host_port(&req_authority, &req_scheme) else {
        return false;
    };
    normalized_origin_scheme == req_scheme
        && origin_host.eq_ignore_ascii_case(&req_host)
        && origin_port == req_port
}

fn sec_fetch_site_allowed(req: &Request) -> bool {
    match req
        .headers()
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
    {
        None => true,
        Some(value) => {
            let trimmed = value.trim();
            trimmed.eq_ignore_ascii_case("same-origin") || trimmed.eq_ignore_ascii_case("none")
        }
    }
}

pub(crate) fn check_csrf(req: &Request, trust_proxy: bool) -> bool {
    if !sec_fetch_site_allowed(req) {
        return false;
    }
    if req.headers().contains_key(header::ORIGIN) {
        return is_same_origin(req, trust_proxy);
    }
    true
}

pub(crate) fn check_ws_origin(req: &Request, trust_proxy: bool) -> bool {
    if !sec_fetch_site_allowed(req) {
        return false;
    }
    if req.headers().contains_key(header::ORIGIN) {
        return is_same_origin(req, trust_proxy);
    }
    true
}

fn random_bytes(buf: &mut [u8]) -> Result<()> {
    SystemRandom::new()
        .fill(buf)
        .map_err(|_| anyhow!("random generator failed"))
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn time_until_expiry(exp: u64) -> Duration {
    Duration::from_secs(exp).saturating_sub(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> [u8; 32] {
        [7u8; 32]
    }

    #[test]
    fn password_validation_and_pbkdf2_roundtrip() {
        for bad in ["", "short", "        ", "abc\0defgh", "a\nbdefghi"] {
            assert!(validate_ui_password(bad).is_err(), "{bad:?}");
        }
        assert!(validate_ui_password("x".repeat(257).as_str()).is_err());
        let encoded = hash_password("correct-horse").unwrap();
        assert!(encoded.starts_with("pbkdf2$sha256$600000$"));
        assert!(validate_password_hash(&encoded).is_ok());
        assert!(verify_password_hash("correct-horse", &encoded));
        assert!(!verify_password_hash("wrong-password", &encoded));
        assert!(validate_password_hash("plain-text").is_err());
    }

    #[test]
    fn session_token_survives_restart_and_invalidates_on_password_change() {
        let data = tempfile::tempdir().unwrap();
        let key = test_key();
        let hash_a = hash_password("password-alpha").unwrap();
        let hash_b = hash_password("password-bravo").unwrap();

        let state_a1 = AuthState::open(
            &key,
            AuthCredential::PasswordHash(hash_a.clone()),
            false,
            data.path(),
        )
        .unwrap();
        let (token, exp) = state_a1.issue_session().unwrap();
        assert!(exp > now_unix_secs());
        let claims = state_a1.signed_session_claims(&token).unwrap();

        // Same key + same password hash survives restart.
        let state_a2 = AuthState::open(
            &key,
            AuthCredential::PasswordHash(hash_a),
            false,
            data.path(),
        )
        .unwrap();
        assert!(state_a2.verify_session_token(&token).is_some());

        // Different password hash invalidates old token.
        let state_b = AuthState::open(
            &key,
            AuthCredential::PasswordHash(hash_b),
            false,
            data.path(),
        )
        .unwrap();
        assert!(state_b.verify_session_token(&token).is_none());

        // Explicit revocation invalidates token and notifies watchers.
        let rx = state_a2.subscribe_revocations();
        state_a2
            .revoke_session(
                state_a2.revocation_writer.clone().try_lock_owned().unwrap(),
                claims,
            )
            .unwrap();
        assert!(rx.has_changed().unwrap());
        assert!(state_a2.verify_session_token(&token).is_none());
    }

    fn token_state(data: &Path) -> AuthState {
        AuthState::open(
            &test_key(),
            AuthCredential::RawToken("secret123".into()),
            false,
            data,
        )
        .unwrap()
    }

    #[test]
    fn ws_ticket_is_single_use_and_respects_revocation() {
        let data = tempfile::tempdir().unwrap();
        let state = token_state(data.path());
        let (token, _) = state.issue_session().unwrap();
        let claims = state.signed_session_claims(&token).unwrap();
        let session = VerifiedSession::Session(claims.clone());
        let ticket = state.issue_ws_ticket(session.clone()).unwrap();
        assert_eq!(state.consume_ws_ticket(&ticket), Some(session.clone()));
        assert_eq!(state.consume_ws_ticket(&ticket), None);

        let ticket2 = state.issue_ws_ticket(session).unwrap();
        state
            .revoke_session(
                state.revocation_writer.clone().try_lock_owned().unwrap(),
                claims,
            )
            .unwrap();
        assert_eq!(state.consume_ws_ticket(&ticket2), None);

        let (expired, _) = state.issue_session_until(now_unix_secs()).unwrap();
        let claims = state.signed_session_claims(&expired).unwrap();
        let expired_ticket = state
            .issue_ws_ticket(VerifiedSession::Session(claims))
            .unwrap();
        assert_eq!(state.consume_ws_ticket(&expired_ticket), None);
    }

    #[test]
    fn rate_limiter_blocks_after_five_failures_and_clears() {
        let data = tempfile::tempdir().unwrap();
        let state = token_state(data.path());
        let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10));
        for _ in 0..4 {
            assert_eq!(state.record_failure(ip), None);
            assert_eq!(state.check_rate_limit(ip), None);
        }
        assert!(state.record_failure(ip).is_some());
        assert!(state.check_rate_limit(ip).is_some());
        state.clear_failures(ip);
        assert_eq!(state.check_rate_limit(ip), None);
    }

    #[test]
    fn pending_revocation_retries_durability_before_reporting_success() {
        let data = tempfile::tempdir().unwrap();
        let mut state = token_state(data.path());
        let (token, _) = state.issue_session().unwrap();
        let claims = state.signed_session_claims(&token).unwrap();
        state
            .revoke_session(
                state.revocation_writer.clone().try_lock_owned().unwrap(),
                claims.clone(),
            )
            .unwrap();
        state.revocations.lock().unwrap().durability_pending = true;
        let original = std::mem::replace(&mut state.data, data.path().join("unavailable"));
        assert!(state
            .revoke_session(
                state.revocation_writer.clone().try_lock_owned().unwrap(),
                claims.clone()
            )
            .is_err());
        assert!(state.verify_session_token(&token).is_none());
        state.data = original;
        state
            .revoke_session(
                state.revocation_writer.clone().try_lock_owned().unwrap(),
                claims,
            )
            .unwrap();
        assert!(!state.revocations.lock().unwrap().durability_pending);
    }

    #[test]
    fn revocation_capacity_never_evicts_a_live_session() {
        let data = tempfile::tempdir().unwrap();
        let state = token_state(data.path());
        let (token, exp) = state.issue_session().unwrap();
        let claims = state.signed_session_claims(&token).unwrap();
        let jti = |n| format!("{n:024x}");
        state.revocations.lock().unwrap().entries =
            (0..MAX_REVOCATIONS).map(|n| (jti(n), exp)).collect();
        assert!(state
            .revoke_session(
                state.revocation_writer.clone().try_lock_owned().unwrap(),
                claims.clone()
            )
            .is_err());
        let mut current = state.revocations.lock().unwrap();
        assert_eq!(current.entries.len(), MAX_REVOCATIONS);
        assert_eq!(current.entries.insert(jti(0), 0), Some(exp));
        drop(current);
        state
            .revoke_session(
                state.revocation_writer.clone().try_lock_owned().unwrap(),
                claims,
            )
            .unwrap();
        let entries = load_revocations(data.path()).unwrap();
        assert_eq!(entries.len(), MAX_REVOCATIONS);
        assert!(!entries.contains_key(&jti(0)));
        assert_eq!(entries.get(&jti(1)), Some(&exp));
    }

    #[tokio::test]
    async fn pbkdf2_admission_stays_held_until_cancelled_workers_finish() {
        let data = tempfile::tempdir().unwrap();
        let state = Arc::new(token_state(data.path()));
        let mut release = Vec::new();
        for _ in 0..PBKDF2_WORKERS {
            let (started, running) = tokio::sync::oneshot::channel();
            let (finish, wait) = std::sync::mpsc::channel();
            release.push(finish);
            let state = state.clone();
            let request = tokio::spawn(async move {
                state
                    .pbkdf2_work(move || {
                        started.send(()).unwrap();
                        wait.recv_timeout(Duration::from_secs(5)).unwrap();
                    })
                    .await
            });
            tokio::time::timeout(Duration::from_secs(5), running)
                .await
                .unwrap()
                .unwrap();
            request.abort();
            assert!(request.await.unwrap_err().is_cancelled());
        }
        assert_eq!(state.pbkdf2_work(|| ()).await.unwrap(), None);
        for finish in release {
            finish.send(()).unwrap();
        }
    }

    #[test]
    fn cookie_csrf_and_origin_helpers() {
        let req = Request::builder()
            .uri("http://example.com:3000/api/instances".parse().unwrap())
            .header(header::HOST, "example.com:3000")
            .header(header::ORIGIN, "http://example.com:3000")
            .header(header::COOKIE, "other=1; relay_session=abc.def; foo=bar")
            .finish();
        assert_eq!(extract_session_cookie(&req).as_deref(), Some("abc.def"));
        assert!(check_csrf(&req, false));
        assert!(check_ws_origin(&req, false));

        let cross = Request::builder()
            .uri("http://example.com:3000/api/instances".parse().unwrap())
            .header(header::HOST, "example.com:3000")
            .header(header::ORIGIN, "http://evil.example")
            .finish();
        assert!(!check_csrf(&cross, false));
        assert!(!check_ws_origin(&cross, false));

        let cross_fetch = Request::builder()
            .uri("http://example.com:3000/api/instances".parse().unwrap())
            .header(header::HOST, "example.com:3000")
            .header("sec-fetch-site", "cross-site")
            .finish();
        assert!(!check_csrf(&cross_fetch, false));
        assert!(!check_ws_origin(&cross_fetch, false));

        let proxied = Request::builder()
            .uri("http://127.0.0.1:3000/api/instances".parse().unwrap())
            .header(header::HOST, "127.0.0.1:3000")
            .header("x-forwarded-proto", "https")
            .header("x-forwarded-host", "relay.example.com")
            .header(header::ORIGIN, "https://relay.example.com")
            .finish();
        assert!(is_https_request(&proxied, true));
        assert!(!is_https_request(&proxied, false));
        assert!(check_csrf(&proxied, true));
        assert!(!check_csrf(&proxied, false));

        assert!(build_session_cookie("tok", 60, true).contains("; Secure"));
        assert!(!build_session_cookie("tok", 60, false).contains("; Secure"));
    }

    #[test]
    fn bearer_extraction_is_case_insensitive() {
        let req = Request::builder()
            .header(header::AUTHORIZATION, "bearer my-token")
            .finish();
        assert_eq!(extract_bearer(&req).as_deref(), Some("my-token"));
        let empty = Request::builder()
            .header(header::AUTHORIZATION, "Bearer   ")
            .finish();
        assert_eq!(extract_bearer(&empty), None);
    }
}
