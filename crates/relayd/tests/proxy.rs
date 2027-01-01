//! Host settings: persistence, opt-in scope, and child process environment.
//!
//! The launcher records the environment passed to the demo stdio fixture on
//! each host start, then execs the fixture binary unchanged.

use poem::{http::StatusCode, test::TestClient};
use relayd::{Kernel, RuntimeConfig};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

const PROXY_URL: &str = "http://127.0.0.1:8787";
const PROXY_KEYS: [&str; 4] = ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"];
const BYPASS_KEYS: [&str; 2] = ["NO_PROXY", "no_proxy"];

fn fixture_binary() -> PathBuf {
    static BINARY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BINARY
        .get_or_init(|| {
            let output = std::process::Command::new(env!("CARGO"))
                .args([
                    "build",
                    "-p",
                    "relay-plugin-demo",
                    "--example",
                    "stdio-fixture",
                    "--message-format=json",
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .find_map(|value| {
                    if value["target"]["name"] == "stdio-fixture" {
                        value["executable"].as_str().map(PathBuf::from)
                    } else {
                        None
                    }
                })
                .unwrap()
        })
        .clone()
}

fn write_plugin(root: &Path, fixture: &Path, env_log: &Path) {
    let dir = root.join("demo");
    std::fs::create_dir_all(&dir).unwrap();
    let run = dir.join("run");
    std::fs::write(
        &run,
        format!(
            "#!/bin/sh\nenv > '{}'\nexec '{}' \"$@\"\n",
            env_log.display(),
            fixture.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        dir.join("plugin.json"),
        serde_json::to_vec(&json!({
            "id": "demo", "protocolVersion": 1, "hostVersion": "^0.1",
            "command": "./run", "args": []
        }))
        .unwrap(),
    )
    .unwrap();
}

fn recorded_env(log: &Path) -> HashMap<String, String> {
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

fn assert_proxied(log: &Path, url: &str) {
    let env = recorded_env(log);
    for key in PROXY_KEYS {
        assert_eq!(env.get(key).map(String::as_str), Some(url), "{key}");
    }
    for key in BYPASS_KEYS {
        let value = env.get(key).unwrap_or_else(|| panic!("missing {key}"));
        assert!(
            value.contains("localhost") && value.contains("127.0.0.1"),
            "{key}={value}"
        );
    }
}

fn assert_clean(log: &Path) {
    let env = recorded_env(log);
    for key in PROXY_KEYS.into_iter().chain(BYPASS_KEYS) {
        assert!(!env.contains_key(key), "{key} leaked");
    }
}

fn assert_saved(directory: &Path, expected: Value) {
    let bytes = std::fs::read(directory.join("settings.json")).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);
}

async fn restart<E: poem::Endpoint>(
    directory: &Path,
    root: &Path,
    client: TestClient<E>,
    kernel: std::sync::Arc<Kernel>,
) -> (TestClient<impl poem::Endpoint>, std::sync::Arc<Kernel>) {
    drop(client);
    kernel.shutdown().await;
    drop(kernel);
    let kernel = Kernel::open(directory, root).await.unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    (client, kernel)
}

fn settings_view(url: Option<&str>, plugins: Value) -> Value {
    json!({
        "proxy": {"url": url, "plugins": plugins, "urlManagedByEnv": false},
        "network": {"allowLan": false, "port": 3000, "effectiveListen": "127.0.0.1:3000", "managedByEnv": false, "requiresAuth": false},
        "auth": {"hasPassword": false, "authRequired": false, "managedByEnv": false},
        "web": {"enabled": false, "effectiveEnabled": false, "dirReady": false, "managedByEnv": false},
    })
}

fn saved_settings(url: Option<&str>, plugins: Value) -> Value {
    json!({
        "proxy": {"url": url, "plugins": plugins},
        "network": {"allowLan": false, "port": 3000},
        "auth": {"passwordHash": null},
        "web": {"enabled": false},
    })
}

#[tokio::test]
async fn proxy_settings_persist_and_apply_only_to_opted_in_plugin() {
    let directory = tempfile::tempdir().unwrap();
    let fixture = fixture_binary();
    let root = directory.path().join("plugins");
    let env_log = directory.path().join("demo.env");
    write_plugin(&root, &fixture, &env_log);

    let kernel = Kernel::open(directory.path(), &root).await.unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    let default = settings_view(None, json!({}));
    client
        .get("/api/config")
        .send()
        .await
        .assert_json(default)
        .await;
    assert_clean(&env_log);

    let with_url = settings_view(Some(PROXY_URL), json!({}));
    client
        .patch("/api/config")
        .body_json(&json!({"proxy": {"url": PROXY_URL}}))
        .send()
        .await
        .assert_json(with_url.clone())
        .await;
    assert_saved(directory.path(), saved_settings(Some(PROXY_URL), json!({})));

    for bad in [
        json!({"proxy": {"url": "http://fixture@127.0.0.1:8787"}}),
        json!({"proxy": {"url": "http://256.0.0.1:8787"}}),
        json!([null]),
        json!({"proxy": [true]}),
        json!({"proxy": {"plugins": ["demo"]}}),
        json!({"unknown": true}),
        json!({"proxy": {"unknown": true}}),
    ] {
        client
            .patch("/api/config")
            .body_json(&bad)
            .send()
            .await
            .assert_status(StatusCode::BAD_REQUEST);
        client
            .get("/api/config")
            .send()
            .await
            .assert_json(with_url.clone())
            .await;
    }
    client
        .get("/api/settings/proxy")
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND);
    client
        .put("/api/settings/proxy")
        .body_json(&json!({"proxyUrl": PROXY_URL}))
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND);
    client
        .put("/api/plugins/demo/proxy")
        .body_json(&json!({"useRelayProxy": true}))
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND);

    let selected = settings_view(Some(PROXY_URL), json!({"demo": true}));
    client
        .patch("/api/config")
        .body_json(&json!({"proxy": {"plugins": {"demo": true}}}))
        .send()
        .await
        .assert_json(selected.clone())
        .await;
    assert_saved(
        directory.path(),
        saved_settings(Some(PROXY_URL), json!({"demo": true})),
    );
    assert_clean(&env_log);

    let (client, kernel) = restart(directory.path(), &root, client, kernel).await;
    client
        .get("/api/config")
        .send()
        .await
        .assert_json(selected.clone())
        .await;
    assert_proxied(&env_log, PROXY_URL);

    std::fs::remove_dir_all(root.join("demo")).unwrap();
    std::fs::remove_file(directory.path().join("manifests/demo.json")).unwrap();
    let (client, kernel) = restart(directory.path(), &root, client, kernel).await;
    client
        .get("/api/config")
        .send()
        .await
        .assert_json(selected)
        .await;

    client
        .patch("/api/config")
        .body_json(&json!({"proxy": {"plugins": {"ghost": false}}}))
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND);

    let unselected = settings_view(Some(PROXY_URL), json!({"demo": false}));
    client
        .patch("/api/config")
        .body_json(&json!({"proxy": {"plugins": {"demo": false}}}))
        .send()
        .await
        .assert_json(unselected.clone())
        .await;
    assert_saved(
        directory.path(),
        saved_settings(Some(PROXY_URL), json!({"demo": false})),
    );

    write_plugin(&root, &fixture, &env_log);
    let (client, kernel) = restart(directory.path(), &root, client, kernel).await;
    client
        .get("/api/config")
        .send()
        .await
        .assert_json(unselected)
        .await;
    assert_clean(&env_log);

    let cleared = settings_view(None, json!({"demo": false}));
    client
        .patch("/api/config")
        .body_json(&json!({"proxy": {"url": null}}))
        .send()
        .await
        .assert_json(cleared.clone())
        .await;
    assert_saved(
        directory.path(),
        saved_settings(None, json!({"demo": false})),
    );
    drop(client);
    kernel.shutdown().await;
}

#[tokio::test]
async fn env_proxy_url_overrides_saved_url_but_preserves_plugin_opt_in() {
    const OVERRIDE_URL: &str = "http://127.0.0.1:8788";

    let directory = tempfile::tempdir().unwrap();
    let data = directory.path();
    let root = data.join("plugins");
    let env_log = data.join("demo.env");
    write_plugin(&root, &fixture_binary(), &env_log);
    let saved = saved_settings(Some(PROXY_URL), json!({"demo": true}));
    std::fs::write(
        data.join("settings.json"),
        serde_json::to_vec(&saved).unwrap(),
    )
    .unwrap();

    let config = RuntimeConfig {
        proxy_url_override: Some(OVERRIDE_URL.into()),
        web_dir: data.join("web"),
        ..RuntimeConfig::default()
    };
    let kernel = Kernel::open_with_config(data, &root, config.clone())
        .await
        .unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    let mut expected = settings_view(Some(OVERRIDE_URL), json!({"demo": true}));
    expected["proxy"]["urlManagedByEnv"] = json!(true);
    client
        .get("/api/config")
        .send()
        .await
        .assert_json(expected.clone())
        .await;
    assert_proxied(&env_log, OVERRIDE_URL);

    for url in [json!(null), json!("http://localhost:8789")] {
        client
            .patch("/api/config")
            .body_json(&json!({"proxy": {"url": url, "plugins": {"demo": false}}}))
            .send()
            .await
            .assert_status(StatusCode::CONFLICT);
        assert_saved(data, saved.clone());
    }

    expected["proxy"]["plugins"]["demo"] = json!(false);
    client
        .patch("/api/config")
        .body_json(&json!({"proxy": {"plugins": {"demo": false}}}))
        .send()
        .await
        .assert_json(expected)
        .await;
    assert_saved(
        data,
        saved_settings(Some(PROXY_URL), json!({"demo": false})),
    );
    assert_proxied(&env_log, OVERRIDE_URL);
    drop(client);
    kernel.shutdown().await;
    drop(kernel);

    let kernel = Kernel::open_with_config(data, &root, config).await.unwrap();
    assert_clean(&env_log);
    kernel.shutdown().await;
}
