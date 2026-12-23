use super::*;
use crate::api::RateLimit;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Reply {
    path: &'static str,
    method: &'static str,
    status: u16,
    headers: &'static str,
    body: Value,
}
fn reply(method: &'static str, path: &'static str, body: Value) -> Reply {
    Reply {
        path,
        method,
        status: 200,
        headers: "",
        body,
    }
}
async fn server(replies: Vec<Reply>) -> (Config, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        for reply in replies {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let header_end = loop {
                let mut buf = [0; 2048];
                let n = socket.read(&mut buf).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buf[..n]);
                if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
            assert!(
                headers.starts_with(&format!("{} {} HTTP/1.1\r\n", reply.method, reply.path)),
                "{headers}"
            );
            assert!(headers
                .to_lowercase()
                .contains("private-token: test-token\r\n"));
            let length = headers
                .lines()
                .find_map(|l| {
                    l.to_lowercase()
                        .strip_prefix("content-length: ")
                        .and_then(|s| s.parse::<usize>().ok())
                })
                .unwrap_or(0);
            while bytes.len() < header_end + length {
                let mut buf = [0; 2048];
                let n = socket.read(&mut buf).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buf[..n]);
            }
            if reply.method == "POST" {
                let body: Value = serde_json::from_slice(&bytes[header_end..]).unwrap();
                assert!(body.get("body").is_some() || body.get("name").is_some());
            }
            let body = reply.body.to_string();
            socket.write_all(format!("HTTP/1.1 {} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n", reply.status, body.len(), reply.headers).as_bytes()).await.unwrap();
            if let Err(error) = socket.write_all(body.as_bytes()).await {
                assert!(matches!(
                    error.kind(),
                    std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                ));
                assert!(reply.status != 200 || body.len() > 1024 * 1024);
            }
        }
    });
    (
        Config {
            base_url: format!("http://{address}"),
            token: "test-token".into(),
            poll_interval_seconds: 10,
        },
        task,
    )
}
async fn finished(task: JoinHandle<()>) {
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}
fn todo(id: u64, action: &str, author: u64) -> Value {
    json!({"id":id,"action_name":action,"author":{"id":author},"target_type":"Issue","project":{"id":7},"target":{"id":900,"iid":3}})
}

#[tokio::test]
async fn paths_auth_pagination_and_first_note_reaction() {
    let mut first = reply(
        "GET",
        "/api/v4/todos?type=Issue&state=pending&per_page=25&page=1",
        json!([todo(1, "mentioned", 2)]),
    );
    first.headers = "X-Next-Page: 2\r\n";
    first.body[0]["target"]["description"] = json!("x".repeat(220 * 1024));
    let (config, task) = server(vec![
        reply("GET", "/api/v4/user", json!({"id":1})),
        first,
        reply(
            "GET",
            "/api/v4/todos?type=Issue&state=pending&per_page=25&page=2",
            json!([]),
        ),
        reply(
            "GET",
            "/api/v4/todos?type=Issue&state=done&per_page=25&page=1",
            json!([todo(1, "mentioned", 2), todo(2, "assigned", 2)]),
        ),
        reply(
            "GET",
            "/api/v4/projects/7/issues/3",
            json!({"id":900,"iid":3}),
        ),
        reply("POST", "/api/v4/projects/7/issues/3/notes", json!({"id":4})),
        reply(
            "POST",
            "/api/v4/projects/7/issues/3/discussions/thread/notes",
            json!({"id":5}),
        ),
        reply(
            "GET",
            "/api/v4/projects/7/issues/3/discussions/thread",
            json!({"notes":[{"id":4},{"id":5}]}),
        ),
        reply(
            "POST",
            "/api/v4/projects/7/issues/3/notes/4/award_emoji",
            json!({"id":6}),
        ),
    ])
    .await;
    let api = Api::new(&config).unwrap();
    assert_eq!(api.identity().await.unwrap(), 1);
    assert_eq!(api.todos(Some(0)).await.unwrap().0.len(), 2);
    for action in [
        "get_issue",
        "create_issue_note",
        "reply_discussion",
        "add_discussion_reaction",
    ] {
        api.execute(&format!("gitlab.{action}"),json!({"projectId":7,"issueIid":3,"discussionId":"thread","body":"hello","name":"thumbsup"})).await.unwrap();
    }
    finished(task).await;
}

#[tokio::test]
async fn pagination_without_headers_continues_full_pages() {
    let (config, task) = server(vec![
        reply(
            "GET",
            "/api/v4/todos?type=Issue&state=pending&per_page=25&page=1",
            json!((1..=25)
                .map(|id| todo(id, "mentioned", 2))
                .collect::<Vec<_>>()),
        ),
        reply(
            "GET",
            "/api/v4/todos?type=Issue&state=pending&per_page=25&page=2",
            json!([]),
        ),
        reply(
            "GET",
            "/api/v4/todos?type=Issue&state=done&per_page=25&page=1",
            json!([]),
        ),
    ])
    .await;
    assert_eq!(
        Api::new(&config)
            .unwrap()
            .todos(Some(0))
            .await
            .unwrap()
            .0
            .len(),
        25
    );
    finished(task).await;
}

#[tokio::test]
async fn baseline_reads_only_first_pages_and_incremental_stops_at_floor() {
    let mut pending = reply(
        "GET",
        "/api/v4/todos?type=Issue&state=pending&per_page=25&page=1",
        json!([todo(100, "mentioned", 2)]),
    );
    pending.headers = "X-Next-Page: 2\r\n";
    let mut done = reply(
        "GET",
        "/api/v4/todos?type=Issue&state=done&per_page=25&page=1",
        json!([todo(90, "assigned", 2)]),
    );
    done.headers = "X-Next-Page: 2\r\n";
    let mut incremental = reply(
        "GET",
        "/api/v4/todos?type=Issue&state=pending&per_page=25&page=1",
        json!([todo(101, "mentioned", 2), todo(100, "mentioned", 2)]),
    );
    incremental.headers = "X-Next-Page: 2\r\n";
    let (config, task) = server(vec![
        pending,
        done,
        incremental,
        reply(
            "GET",
            "/api/v4/todos?type=Issue&state=done&per_page=25&page=1",
            json!([todo(101, "mentioned", 2), todo(90, "assigned", 2)]),
        ),
    ])
    .await;
    let api = Api::new(&config).unwrap();
    let (baseline, truncated) = api.todos(None).await.unwrap();
    assert_eq!(baseline.len(), 2);
    assert!(!truncated);
    let (next, truncated) = api.todos(Some(100)).await.unwrap();
    assert_eq!(next.iter().filter(|todo| todo["id"] == 101).count(), 1);
    assert!(!truncated);
    finished(task).await;
}

#[tokio::test]
async fn incremental_page_limit_is_reported_as_truncated() {
    let mut burst = reply(
        "GET",
        "/api/v4/todos?type=Issue&state=pending&per_page=25&page=1",
        json!([todo(101, "mentioned", 2)]),
    );
    burst.headers = "X-Next-Page: 101\r\n";
    let (config, task) = server(vec![
        burst,
        reply(
            "GET",
            "/api/v4/todos?type=Issue&state=done&per_page=25&page=1",
            json!([]),
        ),
    ])
    .await;
    let (todos, truncated) = Api::new(&config).unwrap().todos(Some(100)).await.unwrap();
    assert_eq!(todos.len(), 1);
    assert!(truncated);
    finished(task).await;
}

#[tokio::test]
async fn stopped_instance_cancels_polling_and_cannot_execute() {
    let (config, task) = server(vec![reply("GET", "/api/v4/user", json!({"id":1}))]).await;
    let plugin = GitLabPlugin::default();
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let value = json!({"baseUrl":config.base_url,"token":config.token,"pollIntervalSeconds":10});
    plugin
        .start_instance("a", value, TriggerEmitter::new(tx))
        .await
        .unwrap();
    plugin.stop_instance("a").await.unwrap();
    assert!(plugin.instances.lock().await.is_empty());
    assert!(rx.recv().await.is_none());
    let (log_tx, _) = tokio::sync::mpsc::channel(1);
    assert!(plugin
        .execute(ExecuteContext {
            execution_id: "x".into(),
            instance_id: "a".into(),
            instance_config: json!({}),
            action_id: "gitlab.get_issue".into(),
            params: json!({"projectId":7,"issueIid":3}),
            artifacts: vec![],
            log_tx
        })
        .await
        .is_err());
    finished(task).await;
}

#[tokio::test]
async fn failed_identity_does_not_start_instance_and_bad_pagination_stops() {
    let mut rejected = reply(
        "GET",
        "/api/v4/user",
        json!({"message":"secret server body"}),
    );
    rejected.status = 401;
    let mut page = reply(
        "GET",
        "/api/v4/todos?type=Issue&state=pending&per_page=25&page=1",
        json!([]),
    );
    page.headers = "X-Next-Page: 1\r\n";
    let (config, task) = server(vec![rejected, page]).await;
    let plugin = GitLabPlugin::default();
    let (tx, _) = tokio::sync::mpsc::channel(1);
    let error = plugin
        .start_instance(
            "bad",
            json!({"baseUrl":config.base_url,"token":config.token}),
            TriggerEmitter::new(tx),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("401"));
    assert!(!error.to_string().contains("secret server body"));
    assert!(plugin.instances.lock().await.is_empty());
    assert!(Api::new(&config)
        .unwrap()
        .todos(Some(0))
        .await
        .unwrap_err()
        .to_string()
        .contains("progression"));
    finished(task).await;
}

#[tokio::test]
async fn redirects_rate_limits_and_response_limits() {
    let mut redirect = reply("GET", "/api/v4/user", json!({"token":"must-not-leak"}));
    redirect.status = 302;
    redirect.headers = "Location: https://example.invalid/stolen\r\n";
    let mut limited = reply("GET", "/api/v4/user", json!({}));
    limited.status = 429;
    limited.headers = "Retry-After: 120\r\n";
    let (config, task) = server(vec![
        redirect,
        limited,
        reply(
            "GET",
            "/api/v4/user",
            json!({"large":"x".repeat(1024*1024)}),
        ),
    ])
    .await;
    let api = Api::new(&config).unwrap();
    let error = api.identity().await.unwrap_err().to_string();
    assert!(error.contains("302") && !error.contains("must-not-leak"));
    assert_eq!(
        api.identity()
            .await
            .unwrap_err()
            .downcast_ref::<RateLimit>()
            .unwrap()
            .0,
        Duration::from_secs(120)
    );
    assert!(api
        .identity()
        .await
        .unwrap_err()
        .to_string()
        .contains("too large"));
    finished(task).await;
}

#[test]
fn rejects_unsafe_config() {
    for base in [
        "http://example.com",
        "https://test-user@example.com",
        "https://example.com/?x=1",
        "https://example.com/#fragment",
        "file:///local",
    ] {
        assert!(Api::new(&Config {
            base_url: base.into(),
            token: "secret".into(),
            poll_interval_seconds: 60
        })
        .is_err());
    }
    assert_eq!(manifest::describe().quick_actions.len(), 0);
    assert_eq!(
        manifest::describe().config_schema["properties"]["token"]["x-widget"],
        "secret"
    );
}

#[tokio::test]
async fn lost_post_response_is_uncertain_but_read_and_rejection_are_definitive() {
    for writing in [false, true] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            assert!(socket.read(&mut buf).await.unwrap() > 0);
            // Simulate a server that accepted the request but lost its response.
        });
        let api = Api::new(&Config {
            base_url: format!("http://{address}"),
            token: "fake-pat".into(),
            poll_interval_seconds: 10,
        })
        .unwrap();
        let action = if writing {
            "gitlab.create_issue_note"
        } else {
            "gitlab.get_issue"
        };
        let error = api
            .execute(action, json!({"projectId":7,"issueIid":3,"body":"hello"}))
            .await
            .unwrap_err();
        assert_eq!(error.is::<relay_sdk::UncertainExecution>(), writing);
        finished(task).await;
    }
    let mut denied = reply("POST", "/api/v4/projects/7/issues/3/notes", json!({}));
    denied.status = 403;
    let mut failed = reply("POST", "/api/v4/projects/7/issues/3/notes", json!({}));
    failed.status = 502;
    let (config, task) = server(vec![denied, failed]).await;
    let api = Api::new(&config).unwrap();
    for uncertain in [false, true] {
        let error = api
            .execute(
                "gitlab.create_issue_note",
                json!({"projectId":7,"issueIid":3,"body":"hello"}),
            )
            .await
            .unwrap_err();
        assert_eq!(error.is::<relay_sdk::UncertainExecution>(), uncertain);
    }
    finished(task).await;
}
