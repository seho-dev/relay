use anyhow::{anyhow, bail, ensure, Result};
use reqwest::{header, Client, StatusCode, Url};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{sync::Mutex, time::Instant};

pub(super) const DEADLINE: Duration = Duration::from_secs(3);
pub(super) const BODY_LIMIT: usize = 128 * 1024;
const OUTPUT_LIMIT: usize = 512 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Config {
    base_url: String,
    auth_mode: String,
    token: Option<String>,
    login_id: Option<String>,
    password: Option<String>,
}

impl Config {
    fn parse(value: Value) -> Result<(Self, Url)> {
        let config: Self = serde_json::from_value(value)
            .map_err(|_| anyhow!("invalid Mattermost configuration"))?;
        ensure!(
            config.base_url.len() <= 2048
                && [&config.token, &config.login_id, &config.password]
                    .iter()
                    .all(|value| value.as_ref().is_none_or(|s| s.len() <= 4096)),
            "Mattermost configuration field exceeds limit"
        );
        match config.auth_mode.as_str() {
            "pat" => {
                ensure!(
                    nonempty(&config.token)
                        && config.login_id.is_none()
                        && config.password.is_none(),
                    "PAT mode requires token only"
                );
            }
            "password" => {
                ensure!(
                    nonempty(&config.login_id)
                        && nonempty(&config.password)
                        && config.token.is_none(),
                    "password mode requires loginId and password only; use PAT for SSO/MFA"
                );
            }
            _ => bail!("authMode must be pat or password"),
        }
        let mut base = Url::parse(&config.base_url).map_err(|_| anyhow!("invalid baseUrl"))?;
        ensure!(
            base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none(),
            "baseUrl must not contain credentials, query or fragment"
        );
        let local = base.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        ensure!(
            base.host_str().is_some()
                && (base.scheme() == "https" || (base.scheme() == "http" && local)),
            "baseUrl requires HTTPS (HTTP is allowed only on loopback)"
        );
        let path = format!("{}/", base.path().trim_end_matches('/'));
        base.set_path(&path);
        Ok((config, base))
    }
}

fn nonempty(value: &Option<String>) -> bool {
    value.as_ref().is_some_and(|s| !s.trim().is_empty())
}

struct Session {
    token: String,
    user_id: String,
    renewal_failed: bool,
    authenticated_at: Instant,
}

pub(super) struct Api {
    config: Config,
    base: Url,
    client: Client,
    session: Mutex<Session>,
}

impl Api {
    pub(super) async fn open(config: Value) -> Result<Self> {
        let (config, base) = Config::parse(config)?;
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(DEADLINE)
            .connect_timeout(Duration::from_secs(2))
            .build()
            .map_err(|_| anyhow!("cannot create HTTP client"))?;
        let api = Self {
            config,
            base,
            client,
            session: Mutex::new(Session {
                token: String::new(),
                user_id: String::new(),
                renewal_failed: false,
                authenticated_at: Instant::now(),
            }),
        };
        let session = api.authenticate().await?;
        *api.session.lock().await = session;
        Ok(api)
    }

    pub(super) fn url(&self, path: &str) -> Url {
        self.base
            .join(&format!("api/v4/{path}"))
            .expect("fixed API path")
    }

    async fn authenticate(&self) -> Result<Session> {
        let (token, user) = if self.config.auth_mode == "pat" {
            let token = self.config.token.as_ref().unwrap().clone();
            let response = self
                .client
                .get(self.url("users/me"))
                .header(header::AUTHORIZATION, bearer(&token)?)
                .send()
                .await
                .map_err(|_| anyhow!("Mattermost identity request failed"))?;
            let user = read_json(response).await?;
            (token, user)
        } else {
            let response = self
                .client
                .post(self.url("users/login"))
                .json(&json!({"login_id":self.config.login_id, "password":self.config.password}))
                .send()
                .await
                .map_err(|_| anyhow!("Mattermost login request failed; use PAT for SSO/MFA"))?;
            ensure!(
                response.status().is_success(),
                "Mattermost login rejected (HTTP {}); use PAT for SSO/MFA",
                response.status().as_u16()
            );
            let token = response
                .headers()
                .get("Token")
                .and_then(|v| v.to_str().ok())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| anyhow!("Mattermost login missing Token header"))?
                .to_owned();
            bearer(&token)?;
            (token, read_json(response).await?)
        };
        let user_id = id_field(&user, "id")?.to_owned();
        Ok(Session {
            token,
            user_id,
            renewal_failed: false,
            authenticated_at: Instant::now(),
        })
    }

    pub(super) async fn identity(&self) -> (String, String) {
        let session = self.session.lock().await;
        (session.token.clone(), session.user_id.clone())
    }

    pub(super) async fn get(&self, path: &str) -> Result<Value> {
        let (mut token, _) = self.identity().await;
        let response = self.request(path, &token).await?;
        if response.status() != StatusCode::UNAUTHORIZED {
            return read_json(response).await;
        }
        drop(response);
        ensure!(
            self.config.auth_mode == "password",
            "Mattermost PAT expired or unauthorized; replace token"
        );
        {
            let mut session = self.session.lock().await;
            ensure!(
                !session.renewal_failed,
                "Mattermost session renewal failed; restart instance after checking credentials"
            );
            if session.token == token {
                // A failed renewal is latched until restart, avoiding password lockout loops.
                session.renewal_failed = true;
                ensure!(session.authenticated_at.elapsed() >= Duration::from_secs(60), "Mattermost session rejected shortly after login; restart instance after checking credentials");
                let renewed = self.authenticate().await?;
                ensure!(
                    renewed.user_id == session.user_id,
                    "Mattermost identity changed; restart instance"
                );
                *session = renewed;
            }
            token = session.token.clone();
        }
        read_json(self.request(path, &token).await?).await
    }

    pub(super) async fn renewal_failed(&self) -> bool {
        self.session.lock().await.renewal_failed
    }

    async fn request(&self, path: &str, token: &str) -> Result<reqwest::Response> {
        self.client
            .get(self.url(path))
            .header(header::AUTHORIZATION, bearer(token)?)
            .send()
            .await
            .map_err(|_| anyhow!("Mattermost API request failed"))
    }
}

fn bearer(token: &str) -> Result<header::HeaderValue> {
    let mut value = header::HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| anyhow!("invalid Mattermost token header"))?;
    value.set_sensitive(true);
    Ok(value)
}

async fn read_json(mut response: reqwest::Response) -> Result<Value> {
    ensure!(
        response.status().is_success(),
        "Mattermost API returned HTTP {}",
        response.status().as_u16()
    );
    ensure!(
        response.content_length().unwrap_or(0) <= BODY_LIMIT as u64,
        "Mattermost response exceeds limit"
    );
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("Mattermost response read failed"))?
    {
        ensure!(
            body.len() + chunk.len() <= BODY_LIMIT,
            "Mattermost response exceeds limit"
        );
        body.extend_from_slice(&chunk);
    }
    let value: Value =
        serde_json::from_slice(&body).map_err(|_| anyhow!("Mattermost response is not JSON"))?;
    bounded(&value)?;
    Ok(value)
}

pub(super) fn bounded(value: &Value) -> Result<()> {
    ensure!(
        serde_json::to_vec(value)?.len() <= OUTPUT_LIMIT,
        "Mattermost output exceeds limit"
    );
    Ok(())
}

pub(super) fn id_field<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    let id = value[field]
        .as_str()
        .ok_or_else(|| anyhow!("missing {field}"))?;
    ensure!(
        id.len() == 26
            && id
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
        "invalid {field}"
    );
    Ok(id)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
