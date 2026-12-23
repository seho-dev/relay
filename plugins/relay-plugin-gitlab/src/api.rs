use anyhow::{anyhow, bail, ensure, Result};
use relay_sdk::UncertainExecution;
use reqwest::{header, Client, Method, Url};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

const MAX_BODY: usize = 1024 * 1024;
const MAX_PAGES: u64 = 100;
const PAGE_SIZE: usize = 25;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub base_url: String,
    pub token: String,
    #[serde(default = "default_interval")]
    pub poll_interval_seconds: u64,
}
fn default_interval() -> u64 {
    60
}

#[derive(Clone)]
pub struct Api {
    client: Client,
    base: Url,
    deadline: Option<Instant>,
}

#[derive(Debug)]
pub struct RateLimit(pub Duration);
impl std::fmt::Display for RateLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitLab rate limited request")
    }
}
impl std::error::Error for RateLimit {}

impl Api {
    pub fn new(config: &Config) -> Result<Self> {
        ensure!(
            (10..=3600).contains(&config.poll_interval_seconds),
            "invalid polling interval"
        );
        let mut base =
            Url::parse(&config.base_url).map_err(|_| anyhow!("invalid GitLab baseUrl"))?;
        ensure!(
            base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none(),
            "baseUrl cannot contain credentials, query or fragment"
        );
        let loopback = base.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
                || host == "[::1]"
        });
        ensure!(
            base.scheme() == "https" || (base.scheme() == "http" && loopback),
            "baseUrl requires HTTPS (HTTP only for loopback)"
        );
        ensure!(base.host_str().is_some(), "baseUrl requires a host");
        let path = format!("{}/api/v4/", base.path().trim_end_matches('/'));
        base.set_path(&path);
        ensure!(
            !config.token.is_empty() && config.token.len() <= 4096,
            "invalid token"
        );
        let mut token = header::HeaderValue::from_str(&config.token)
            .map_err(|_| anyhow!("invalid token header"))?;
        token.set_sensitive(true);
        let mut headers = header::HeaderMap::new();
        headers.insert("PRIVATE-TOKEN", token);
        let client = Client::builder()
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(3))
            .connect_timeout(Duration::from_secs(2))
            .build()
            .map_err(|_| anyhow!("cannot create GitLab HTTP client"))?;
        Ok(Self {
            client,
            base,
            deadline: None,
        })
    }

    async fn request(
        &self,
        method: Method,
        segments: &[&str],
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<(Value, Option<String>)> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| anyhow!("invalid baseUrl"))?
            .pop_if_empty()
            .extend(segments);
        let writing = method == Method::POST;
        let mut request = self.client.request(method, url).query(query);
        if let Some(body) = body {
            request = request.json(&body);
        }
        if let Some(deadline) = self.deadline {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or_else(|| anyhow!("GitLab action deadline exceeded before request"))?;
            request = request.timeout(remaining.min(Duration::from_secs(3)));
        }
        let request = request
            .build()
            .map_err(|_| anyhow!("invalid GitLab request"))?;
        let mut response = self
            .client
            .execute(request)
            .await
            .map_err(|_| outcome_error(writing, "GitLab transport failure"))?;
        if response.status().as_u16() == 429 {
            let seconds = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(60)
                .clamp(10, 3600);
            return Err(RateLimit(Duration::from_secs(seconds)).into());
        }
        if !response.status().is_success() {
            return Err(outcome_error(
                writing && response.status().is_server_error(),
                &format!("GitLab HTTP status {}", response.status().as_u16()),
            ));
        }
        let next = response
            .headers()
            .get("x-next-page")
            .map(|v| v.to_str().map(str::to_owned))
            .transpose()
            .map_err(|_| outcome_error(writing, "invalid pagination header"))?;
        if response.content_length().unwrap_or(0) > MAX_BODY as u64 {
            return Err(outcome_error(writing, "GitLab response too large"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| outcome_error(writing, "GitLab response read failed"))?
        {
            if bytes.len() + chunk.len() > MAX_BODY {
                return Err(outcome_error(writing, "GitLab response too large"));
            }
            bytes.extend_from_slice(&chunk);
        }
        let value = serde_json::from_slice(&bytes)
            .map_err(|_| outcome_error(writing, "invalid GitLab JSON response"))?;
        Ok((value, next))
    }

    pub async fn identity(&self) -> Result<u64> {
        let value = self.request(Method::GET, &["user"], &[], None).await?.0;
        positive(&value, "id")
    }

    pub async fn todos(&self, floor: Option<u64>) -> Result<(Vec<Value>, bool)> {
        let mut todos = Vec::new();
        let mut ids = HashSet::new();
        let mut truncated = false;
        for state in ["pending", "done"] {
            let mut page = 1;
            loop {
                let query = [
                    ("type", "Issue".into()),
                    ("state", state.into()),
                    ("per_page", PAGE_SIZE.to_string()),
                    ("page", page.to_string()),
                ];
                let (value, next) = self.request(Method::GET, &["todos"], &query, None).await?;
                let values = value
                    .as_array()
                    .ok_or_else(|| anyhow!("invalid To-Do list"))?;
                for todo in values {
                    let id = positive(todo, "id")?;
                    if ids.insert(id) {
                        let action = match todo["action_name"].as_str() {
                            Some("mentioned") => "mentioned",
                            Some("directly_addressed") => "directly_addressed",
                            Some("assigned") => "assigned",
                            _ => "",
                        };
                        todos.push(json!({"id":id,"action_name":action,
                            "target_type":if todo["target_type"] == "Issue" { "Issue" } else { "" },
                            "author":{"id":todo["author"]["id"].as_u64()},
                            "project":{"id":todo["project"]["id"].as_u64()},
                            "target":{"id":todo["target"]["id"].as_u64(),"iid":todo["target"]["iid"].as_u64()}
                        }));
                    }
                }
                // GitLab TodosFinder defaults to id_desc; revisit if that upstream contract changes.
                if floor.is_none()
                    || values
                        .iter()
                        .any(|todo| todo["id"].as_u64().is_some_and(|id| id <= floor.unwrap()))
                {
                    break;
                }
                let next_page = match next.as_deref() {
                    Some("") => None,
                    Some(next) => {
                        let next = next
                            .parse::<u64>()
                            .map_err(|_| anyhow!("invalid pagination header"))?;
                        ensure!(next > page, "invalid pagination progression");
                        Some(next)
                    }
                    None if values.len() < PAGE_SIZE => None,
                    None => Some(page + 1),
                };
                let Some(next) = next_page else { break };
                if next > MAX_PAGES {
                    truncated = true;
                    break;
                }
                page = next;
            }
        }
        Ok((todos, truncated))
    }

    pub async fn execute(&self, action: &str, params: Value) -> Result<Value> {
        let mut api = self.clone();
        api.deadline = Some(Instant::now() + Duration::from_secs(4));
        api.execute_action(action, params).await
    }

    async fn execute_action(&self, action: &str, params: Value) -> Result<Value> {
        let project = positive(&params, "projectId")?.to_string();
        let iid = positive(&params, "issueIid")?.to_string();
        let mut path = vec!["projects", &project, "issues", &iid];
        match action {
            "gitlab.get_issue" => Ok(self.request(Method::GET, &path, &[], None).await?.0),
            "gitlab.create_issue_note" => {
                path.push("notes");
                Ok(self
                    .request(
                        Method::POST,
                        &path,
                        &[],
                        Some(json!({"body":text(&params,"body",32000)?})),
                    )
                    .await?
                    .0)
            }
            "gitlab.get_discussion"
            | "gitlab.reply_discussion"
            | "gitlab.add_discussion_reaction" => {
                let discussion = text(&params, "discussionId", 200)?;
                ensure!(!matches!(discussion, "." | ".."), "invalid discussionId");
                path.extend(["discussions", discussion]);
                if action == "gitlab.reply_discussion" {
                    path.push("notes");
                    return Ok(self
                        .request(
                            Method::POST,
                            &path,
                            &[],
                            Some(json!({"body":text(&params,"body",32000)?})),
                        )
                        .await?
                        .0);
                }
                let discussion = self.request(Method::GET, &path, &[], None).await?.0;
                if action == "gitlab.get_discussion" {
                    return Ok(discussion);
                }
                let notes = discussion["notes"]
                    .as_array()
                    .ok_or_else(|| anyhow!("discussion has no notes"))?;
                let note = notes
                    .first()
                    .ok_or_else(|| anyhow!("discussion has no notes"))?;
                let note_id = positive(note, "id")?.to_string();
                let path = [
                    "projects",
                    &project,
                    "issues",
                    &iid,
                    "notes",
                    &note_id,
                    "award_emoji",
                ];
                Ok(self
                    .request(
                        Method::POST,
                        &path,
                        &[],
                        Some(json!({"name":text(&params,"name",100)?})),
                    )
                    .await?
                    .0)
            }
            _ => bail!("unknown GitLab action"),
        }
    }
}

pub fn positive(value: &Value, key: &str) -> Result<u64> {
    value[key]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| anyhow!("invalid {key}: positive integer required"))
}

fn outcome_error(writing: bool, message: &str) -> anyhow::Error {
    if writing {
        UncertainExecution(format!(
            "{message}; write outcome unknown; do not retry automatically"
        ))
        .into()
    } else {
        anyhow!("{message}")
    }
}
fn text<'a>(value: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= max)
        .ok_or_else(|| anyhow!("invalid {key}"))
}
