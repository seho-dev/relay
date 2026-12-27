use super::*;
use crate::{trigger::event_payload, MattermostPlugin};
use futures_util::{SinkExt, StreamExt};
use relay_sdk::{PluginHandler, TriggerEmitter};
use tokio::time::timeout;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc,
};
use tokio_tungstenite::tungstenite::Message;

const OWN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbb";
const POST: &str = "cccccccccccccccccccccccccc";
const CHANNEL: &str = "dddddddddddddddddddddddddd";

fn config(base: &str) -> Value {
    json!({"baseUrl":base,"authMode":"pat","token":"test-token"})
}

fn dummy_api() -> Api {
    let (config, base) = Config::parse(config("http://127.0.0.1/subpath")).unwrap();
    Api {
        config,
        base,
        client: Client::new(),
        session: Mutex::new(Session {
            token: "test-token".into(),
            user_id: OWN.into(),
            renewal_failed: false,
            authenticated_at: Instant::now(),
        }),
    }
}

fn post(author: &str) -> Value {
    json!({"id":POST,"channel_id":CHANNEL,"user_id":author,"root_id":"","message":"hello"})
}

async fn request(stream: &mut tokio::net::TcpStream) -> String {
    let mut bytes = Vec::new();
    loop {
        let byte = stream.read_u8().await.unwrap();
        bytes.push(byte);
        if bytes.ends_with(b"\r\n\r\n") {
            break;
        }
        assert!(bytes.len() < 8192);
    }
    let headers = String::from_utf8(bytes).unwrap();
    let length = headers
        .lines()
        .find_map(|line| {
            line.to_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.unwrap();
    format!("{headers}{}", String::from_utf8(body).unwrap())
}

async fn respond(stream: &mut tokio::net::TcpStream, status: &str, headers: &str, body: &Value) {
    let body = body.to_string();
    stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",body.len()).as_bytes()).await.unwrap();
}

#[test]
fn config_and_path_boundaries() {
    for url in [
        "http://example.com",
        "https://user:pass@example.com",
        "https://example.com/?secret=x",
        "https://example.com/#x",
        "ftp://localhost",
    ] {
        assert!(Config::parse(config(url)).is_err(), "{url}");
    }
    assert!(Config::parse(
        json!({"baseUrl":"https://example.com","authMode":"pat","token":"x","password":"bad"})
    )
    .is_err());
    assert!(Config::parse(
        json!({"baseUrl":"https://example.com","authMode":"password","loginId":"x","password":"y"})
    )
    .is_ok());
    assert_eq!(
        dummy_api().url("users/me").as_str(),
        "http://127.0.0.1/subpath/api/v4/users/me"
    );
    assert!(id_field(&json!({"id":"../users/me"}), "id").is_err());
    assert!(bearer("secret").unwrap().is_sensitive());
    assert!(bounded(&json!("x".repeat(OUTPUT_LIMIT))).is_err());
    let manifest = MattermostPlugin::default().describe();
    assert_eq!(
        manifest.config_schema["properties"]["password"]["x-widget"],
        "secret"
    );
    let action = manifest
        .actions
        .iter()
        .find(|a| a.id == "mattermost.get_channel")
        .unwrap();
    assert_eq!(action.schema["properties"]["channelId"]["type"], "string");
    assert_eq!(action.schema["required"], json!(["channelId"]));
}

#[tokio::test]
async fn password_login_header_and_pat_identity() {
    for password in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/prefix", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = request(&mut stream).await;
            if password {
                assert!(request.starts_with("POST /prefix/api/v4/users/login "));
                assert!(request.contains("\"login_id\":\"alice\""));
                assert!(!request.contains("loginId"));
            } else {
                assert!(request.starts_with("GET /prefix/api/v4/users/me "));
                assert!(request
                    .to_lowercase()
                    .contains("authorization: bearer test-token"));
            }
            respond(
                &mut stream,
                "200 OK",
                "Token: session-token\r\n",
                &json!({"id":OWN}),
            )
            .await;
        });
        let config = if password {
            json!({"baseUrl":base,"authMode":"password","loginId":"alice","password":"test-password"})
        } else {
            config(&base)
        };
        let api = Api::open(config).await.unwrap();
        assert_eq!(
            api.identity().await,
            (
                if password {
                    "session-token"
                } else {
                    "test-token"
                }
                .into(),
                OWN.into()
            )
        );
        server.await.unwrap();
    }
}

#[tokio::test]
async fn redirects_and_remote_error_bodies_are_rejected() {
    for status in ["302 Found", "401 Unauthorized"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            request(&mut stream).await;
            respond(
                &mut stream,
                status,
                "Location: http://127.0.0.1:1/\r\n",
                &json!({"message":"sensitive-password"}),
            )
            .await;
        });
        let error = Api::open(config(&base)).await.err().unwrap().to_string();
        assert!(!error.contains("sensitive-password"));
        assert!(error.contains(&status[..3]));
        server.await.unwrap();
    }
}

#[tokio::test]
async fn mentions_decode_and_filter() {
    let api = dummy_api();
    let mut event = json!({"event":"posted","data":{"post":post(OTHER).to_string(),"mentions":json!([OWN]).to_string()}});
    let (trigger, payload) = event_payload(&api, OWN, &event).await.unwrap().unwrap();
    assert_eq!(trigger, "mattermost.mentioned");
    assert_eq!(payload["postId"], POST);
    assert_eq!(payload["channelId"], CHANNEL);
    assert_eq!(payload["rootId"], "");
    event["data"]["mentions"] = json!("[]");
    assert!(event_payload(&api, OWN, &event).await.unwrap().is_none());
    event["data"]["mentions"] = json!(json!([OWN]).to_string());
    event["data"]["post"] = json!(post(OWN).to_string());
    assert!(event_payload(&api, OWN, &event).await.unwrap().is_none());
    event["data"]["post"] = json!("bad-json");
    assert!(event_payload(&api, OWN, &event).await.is_err());
    event["data"].as_object_mut().unwrap().remove("mentions");
    assert!(event_payload(&api, OWN, &event).await.unwrap().is_none());
}

#[tokio::test]
async fn reactions_require_own_post_for_any_actor() {
    for author in [OWN, OTHER] {
        for actor in [OWN, OTHER] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut api = dummy_api();
            api.base = Url::parse(&format!(
                "http://{}/prefix/",
                listener.local_addr().unwrap()
            ))
            .unwrap();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                assert!(request(&mut stream)
                    .await
                    .starts_with(&format!("GET /prefix/api/v4/posts/{POST} ")));
                respond(&mut stream, "200 OK", "", &post(author)).await;
            });
            let reaction = json!({"user_id":actor,"post_id":POST,"emoji_name":"+1"}).to_string();
            let event = json!({"event":"reaction_added","data":{"reaction":reaction}});
            let payload = event_payload(&api, OWN, &event).await.unwrap();
            if author == OWN {
                let (trigger, payload) = payload.unwrap();
                assert_eq!(trigger, "mattermost.reaction_added");
                assert_eq!(payload["actorUserId"], actor);
                assert_eq!(payload["userId"], author);
                assert_eq!(payload["postId"], POST);
            } else {
                assert!(payload.is_none());
            }
            server.await.unwrap();
        }
    }
}

#[tokio::test]
async fn expired_password_renews_once_and_latches_failure() {
    for succeeds in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/prefix/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            assert!(request(&mut stream)
                .await
                .starts_with("GET /prefix/api/v4/users/me "));
            respond(&mut stream, "401 Unauthorized", "", &json!({})).await;
            let (mut stream, _) = listener.accept().await.unwrap();
            assert!(request(&mut stream)
                .await
                .starts_with("POST /prefix/api/v4/users/login "));
            respond(
                &mut stream,
                if succeeds {
                    "200 OK"
                } else {
                    "401 Unauthorized"
                },
                "Token: renewed-token\r\n",
                &json!({"id":OWN}),
            )
            .await;
            let (mut stream, _) = listener.accept().await.unwrap();
            let req = request(&mut stream).await;
            assert!(req.starts_with("GET /prefix/api/v4/users/me "));
            if succeeds {
                assert!(req
                    .to_lowercase()
                    .contains("authorization: bearer renewed-token"));
            }
            respond(
                &mut stream,
                if succeeds {
                    "200 OK"
                } else {
                    "401 Unauthorized"
                },
                "",
                &json!({"id":OWN}),
            )
            .await;
        });
        let mut api = dummy_api();
        api.base = Url::parse(&base).unwrap();
        api.config.auth_mode = "password".into();
        api.config.token = None;
        api.config.login_id = Some("alice".into());
        api.config.password = Some("test-password".into());
        api.session.lock().await.authenticated_at = Instant::now() - Duration::from_secs(120);
        assert_eq!(api.get("users/me").await.is_ok(), succeeds);
        if !succeeds {
            assert!(api.session.lock().await.renewal_failed);
            assert!(api
                .get("users/me")
                .await
                .unwrap_err()
                .to_string()
                .contains("renewal failed"));
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn websocket_auth_reconnect_and_stop() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/prefix/", listener.local_addr().unwrap());
    let (connected_tx, mut connected_rx) = mpsc::channel(4);
    let server = tokio::spawn(async move {
        for attempt in 0..2 {
            let (mut http, _) = listener.accept().await.unwrap();
            assert!(request(&mut http)
                .await
                .starts_with("GET /prefix/api/v4/users/me "));
            respond(&mut http, "200 OK", "", &json!({"id":OWN})).await;
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(
                stream,
                |request: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
                    assert_eq!(request.uri().to_string(), "/prefix/api/v4/websocket");
                    Ok(response)
                },
            )
            .await
            .unwrap();
            let auth: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(auth["action"], "authentication_challenge");
            assert_eq!(auth["data"]["token"], "test-token");
            ws.send(Message::Text(
                json!({"seq_reply":1,"status":"OK"}).to_string().into(),
            ))
            .await
            .unwrap();
            if attempt == 0 {
                ws.send(Message::Text(
                    json!({"event":"posted","data":{
                        "post":post(OTHER).to_string(),"mentions":json!([OWN]).to_string()
                    }})
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
            }
            ws.send(Message::Ping(b"check".to_vec().into()))
                .await
                .unwrap();
            assert!(matches!(
                ws.next().await.unwrap().unwrap(),
                Message::Pong(_)
            ));
            connected_tx.send(()).await.unwrap();
            ws.close(None).await.unwrap();
        }
    });
    let plugin = MattermostPlugin::default();
    let (tx, mut rx) = mpsc::channel(4);
    plugin
        .start_instance("one", config(&base), TriggerEmitter::new(tx))
        .await
        .unwrap();
    let event = timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.instance_id, "one");
    assert_eq!(event.trigger_id, "mattermost.mentioned");
    assert_eq!(
        event.payload,
        json!({"postId":POST,"channelId":CHANNEL,
        "rootId":"","userId":OTHER,"post":post(OTHER)})
    );
    for _ in 0..2 {
        timeout(Duration::from_secs(5), connected_rx.recv())
            .await
            .unwrap()
            .unwrap();
    }
    plugin.stop_instance("one").await.unwrap();
    assert!(plugin.instances.lock().await.is_empty());
    server.await.unwrap();
    plugin.stop_instance("one").await.unwrap();
}
