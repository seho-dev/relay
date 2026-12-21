use futures_util::StreamExt;
use poem::{
    listener::{Acceptor, Listener, TcpListener},
    test::TestClient,
};
use relay_plugin_demo::DemoPlugin;
use relay_sdk::{
    ExecuteContext, ExecuteOutput, PluginManifest, RelayPlugin, TriggerEmitter, TriggerEvent,
};
use relayd::{model::*, Kernel, Registry};
use serde_json::{json, Value};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

async fn setup() -> (tempfile::TempDir, Arc<Kernel>, Arc<DemoPlugin>) {
    let directory = tempfile::tempdir().unwrap();
    let demo = Arc::new(DemoPlugin::default());
    let registry: Registry = [("demo".into(), demo.clone() as Arc<dyn RelayPlugin>)]
        .into_iter()
        .collect();
    let kernel = Kernel::open(directory.path(), registry).await.unwrap();
    for (id, name) in [("a", "Alpha"), ("b", "Beta")] {
        kernel
            .save_instance(
                Instance {
                    id: id.into(),
                    plugin_id: "demo".into(),
                    name: name.into(),
                    config: json!({"name":name,"token":format!("secret-{id}")}),
                    enabled: true,
                },
                true,
            )
            .await
            .unwrap();
    }
    (directory, kernel, demo)
}

fn workflow() -> Workflow {
    serde_json::from_value(json!({"id":"flow","name":"Flow","trigger":{"instanceId":"a","triggerId":"demo.ping"},"steps":[
        {"id":"produce","instanceId":"a","actionId":"demo.produce","params":{"text":"{{ trigger.text }}","count":"{{ trigger.count }}"}},
        {"id":"skip","instanceId":"b","actionId":"demo.consume","when":"false","params":{"message":"{{ absent.value }}"}},
        {"id":"consume","instanceId":"b","actionId":"demo.consume","executionMode":"manual","params":{"message":"Got {{ steps.produce.output.params.text }}","item":"{{ steps.produce.output }}","nested":["{{ trigger.count }}","{{ true }}"]}},
        {"id":"last","instanceId":"b","actionId":"demo.consume","executionMode":"manual","params":{"message":"last"}}
    ]})).unwrap()
}

#[tokio::test]
async fn instances_encryption_reload_and_options() {
    let (directory, kernel, _) = setup().await;
    let instances = kernel.instances().unwrap();
    let token_schema = &kernel.plugins()[0].config_schema["properties"]["token"];
    assert_eq!(token_schema["x-widget"], "secret");
    assert!(token_schema.get("writeOnly").is_none());
    assert!(token_schema.get("format").is_none());
    let schema = kernel.plugins()[0].config_schema.clone();
    assert_eq!(schema["properties"]["name"]["x-widget"], "text");
    let choice = &schema["properties"]["choice"];
    assert_eq!(choice["x-widget"], "select");
    assert_eq!(choice["x-options-source"], "choices");
    assert_eq!(choice["x-depends-on"], json!(["prefix"]));
    assert!(choice.get("optionsSource").is_none());
    assert!(instances.iter().all(|i| i.config["token"].is_null()));
    let db = rusqlite::Connection::open(directory.path().join("relay.sqlite")).unwrap();
    let rows: Vec<String> = db
        .prepare("SELECT data FROM plugin_instances")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(rows
        .iter()
        .all(|r| r.contains("$encrypted") && !r.contains("secret-a") && !r.contains("secret-b")));
    let tables: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 3);
    let mut updated = instances.into_iter().find(|i| i.id == "a").unwrap();
    updated.config["name"] = json!("Reloaded");
    kernel.save_instance(updated, false).await.unwrap();
    assert_eq!(
        kernel
            .options("a", "choices", json!({"prefix":"X-"}))
            .await
            .unwrap()[0]
            .label,
        "X-Reloaded"
    );
    assert_eq!(
        kernel.options("b", "choices", json!({})).await.unwrap()[0].value,
        "Beta"
    );
    kernel.toggle_instance("a").await.unwrap();
    assert!(kernel.options("a", "choices", json!({})).await.is_err());
    assert!(kernel.options("b", "choices", json!({})).await.is_ok());
    kernel.toggle_instance("a").await.unwrap();
    let other: Registry = [(
        "demo".into(),
        Arc::new(DemoPlugin::default()) as Arc<dyn RelayPlugin>,
    )]
    .into_iter()
    .collect();
    let reopened = Kernel::open(directory.path(), other).await.unwrap();
    assert_eq!(
        reopened.options("a", "choices", json!({})).await.unwrap()[0].value,
        "Reloaded"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(directory.path().join("secret.key"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

#[tokio::test]
async fn hot_reload_routes_startup_burst_and_disables_failed_instance() {
    const BURST: usize = 260;
    type PluginFuture<'a, T> = Pin<Box<dyn Future<Output = anyhow::Result<T>> + Send + 'a>>;

    #[derive(Default)]
    struct RejectReload(DemoPlugin);

    impl RelayPlugin for RejectReload {
        fn describe(&self) -> PluginManifest {
            self.0.describe()
        }

        fn start_instance<'a, 'b, 'f>(
            &'a self,
            id: &'b str,
            config: Value,
            emitter: TriggerEmitter,
        ) -> PluginFuture<'f, ()>
        where
            'a: 'f,
            'b: 'f,
            Self: 'f,
        {
            Box::pin(async move {
                anyhow::ensure!(config["name"] != "Rejected", "plugin rejected reload");
                if config["name"] == "Burst" {
                    for seq in 0..BURST {
                        emitter
                            .emit(TriggerEvent {
                                instance_id: id.into(),
                                trigger_id: "demo.ping".into(),
                                payload: json!(seq),
                            })
                            .await?;
                    }
                }
                self.0.start_instance(id, config, emitter).await
            })
        }

        fn stop_instance<'a, 'b, 'f>(&'a self, id: &'b str) -> PluginFuture<'f, ()>
        where
            'a: 'f,
            'b: 'f,
            Self: 'f,
        {
            self.0.stop_instance(id)
        }

        fn execute<'a, 'f>(&'a self, ctx: ExecuteContext) -> PluginFuture<'f, ExecuteOutput>
        where
            'a: 'f,
            Self: 'f,
        {
            self.0.execute(ctx)
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let plugin = Arc::new(RejectReload::default());
    let registry = Registry::from([("demo".into(), plugin.clone() as Arc<dyn RelayPlugin>)]);
    let kernel = Kernel::open(directory.path(), registry.clone())
        .await
        .unwrap();
    let mut instance = kernel
        .save_instance(
            Instance {
                id: "a".into(),
                plugin_id: "demo".into(),
                name: "Alpha".into(),
                config: json!({"name":"Alpha","token":"secret-a"}),
                enabled: true,
            },
            true,
        )
        .await
        .unwrap();
    assert!(instance.enabled);

    let mut flow = workflow();
    flow.steps.truncate(1);
    flow.steps[0].params = json!({});
    kernel.save_workflow(flow, true).unwrap();
    let mut events = kernel.events.subscribe();
    instance.config["name"] = json!("Burst");
    instance = tokio::time::timeout(Duration::from_secs(3), async {
        let updated = kernel.save_instance(instance, false).await.unwrap();
        loop {
            match events.recv().await {
                Ok(event) if event.data["status"] == "completed" => {
                    if kernel.run(&event.run_id).unwrap().trigger == json!(BURST - 1) {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => panic!("events closed"),
                _ => {}
            }
        }
        updated
    })
    .await
    .unwrap();
    assert!(instance.enabled);
    let runs = kernel.runs().unwrap();
    assert_eq!(runs.len(), BURST);
    assert!(runs.iter().all(|run| run.status == "completed"));

    instance.config["name"] = json!("Rejected");
    let error = kernel.save_instance(instance, false).await.unwrap_err();
    assert_eq!(error.to_string(), "plugin rejected reload");
    assert!(plugin.0.ping("a", json!({})).await.is_err());
    let reopened = Kernel::open(directory.path(), registry).await.unwrap();
    let stored = &reopened.instances().unwrap()[0];
    assert!(!stored.enabled);
    assert_eq!(stored.config["name"], "Rejected");
}

#[tokio::test]
async fn approval_snapshot_artifacts_and_quick_actions() {
    let (_directory, kernel, _) = setup().await;
    kernel.save_workflow(workflow(), true).unwrap();
    let mut events = kernel.events.subscribe();
    let run = kernel
        .start_run("flow", json!({"text":"hello","count":7}))
        .await
        .unwrap();
    assert_eq!(run.status, "waiting_approval");
    assert_eq!(run.steps[1].status, "skipped");
    assert_eq!(
        run.resolved_config.as_ref().unwrap()["nested"],
        json!([7, true])
    );
    assert_eq!(
        run.resolved_config.as_ref().unwrap()["message"],
        "Got hello"
    );
    assert!(run.resolved_config.as_ref().unwrap()["item"].is_object());
    assert_eq!(run.artifacts[0].kind, "demo.item");
    let artifact = serde_json::to_value(&run.artifacts[0]).unwrap();
    assert_eq!(artifact["type"], "demo.item");
    assert!(artifact.get("kind").is_none());
    assert!(run.logs.len() >= 3);
    let persisted = kernel.run(&run.id).unwrap();
    assert_eq!(persisted.resolved_config, run.resolved_config);
    let quick = kernel
        .quick_action(&run.id, "a", "demo.quick_note", json!({"note":"note"}))
        .await
        .unwrap();
    assert_eq!(quick.status, run.status);
    assert_eq!(
        quick.quick_actions[0].result.as_ref().unwrap().output["note"],
        "note"
    );
    let mut changed = workflow();
    changed.steps[2].params = json!({"message":"changed definition"});
    kernel.save_workflow(changed.clone(), false).unwrap();
    kernel
        .draft(
            &run.id,
            "consume",
            json!({"message":"edited","item":{"ok":true}}),
        )
        .await
        .unwrap();
    let resumed = kernel.resume(&run.id, "consume", "step").await.unwrap();
    assert_eq!(resumed.status, "waiting_approval");
    assert_eq!(resumed.cursor, 3);
    assert_eq!(resumed.steps[2].output["message"], "edited");
    assert_ne!(resumed.workflow.steps[2].params, changed.steps[2].params);
    assert_eq!(
        kernel.workflows().unwrap()[0].steps[2].params,
        changed.steps[2].params
    );
    let completed = kernel.resume(&run.id, "last", "all").await.unwrap();
    assert_eq!(completed.status, "completed");
    assert!(kernel.resume(&run.id, "last", "step").await.is_err());
    let archived = kernel.archive(&run.id).await.unwrap();
    assert_eq!(archived.status, "archived");
    assert!(kernel
        .quick_action(&run.id, "a", "demo.quick_note", json!({"note":"x"}))
        .await
        .is_err());
    let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert!(events.iter().any(|e| e.kind == "log"));
    assert!(events
        .iter()
        .any(|e| e.kind == "state" && e.data["status"] == "waiting_approval"));
}

#[tokio::test]
async fn real_trigger_and_quick_action_requirement() {
    let (_directory, kernel, demo) = setup().await;
    let mut disabled = workflow();
    disabled.id = "disabled".into();
    disabled.enabled = false;
    kernel.save_workflow(disabled, true).unwrap();
    assert!(workflow().enabled);
    kernel.save_workflow(workflow(), true).unwrap();
    let mut events = kernel.events.subscribe();
    demo.ping("b", json!({"text":"wrong instance","count":1}))
        .await
        .unwrap();
    demo.ping("a", json!({"text":"triggered","count":2}))
        .await
        .unwrap();
    let id = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.data["status"] == "waiting_approval" {
                break event.run_id;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(kernel.runs().unwrap().len(), 1);
    assert_eq!(
        kernel.run(&id).unwrap().steps[0].output["params"]["text"],
        "triggered"
    );
    let archived = kernel.archive(&id).await.unwrap();
    assert_eq!(archived.status, "archived");
    assert!(kernel.resume(&id, "consume", "all").await.is_err());
    assert!(kernel.draft(&id, "consume", json!({})).await.is_err());
    let empty = Workflow {
        id: "empty".into(),
        name: "empty".into(),
        enabled: true,
        trigger: None,
        steps: vec![],
    };
    kernel.save_workflow(empty, true).unwrap();
    let run = kernel.start_run("empty", json!({})).await.unwrap();
    let rejected = kernel
        .quick_action(&run.id, "a", "demo.quick_note", json!({"note":"x"}))
        .await
        .unwrap();
    assert_eq!(rejected.status, "completed");
    assert!(rejected.quick_actions[0]
        .error
        .as_ref()
        .unwrap()
        .contains("artifact"));
}

#[tokio::test]
async fn timer_trigger_and_concurrent_approval() {
    let (_directory, kernel, _) = setup().await;
    kernel.save_workflow(workflow(), true).unwrap();
    let mut events = kernel.events.subscribe();
    let mut instance = kernel
        .instances()
        .unwrap()
        .into_iter()
        .find(|i| i.id == "a")
        .unwrap();
    instance.config["autoPing"] = json!(true);
    instance.config["pingDelayMs"] = json!(1);
    kernel.save_instance(instance, false).await.unwrap();
    let id = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.data["status"] == "failed" {
                break event.run_id;
            }
        }
    })
    .await
    .unwrap();
    // The one-shot event is real; this workflow deliberately requires missing payload fields.
    assert_eq!(kernel.run(&id).unwrap().trigger, json!({"automatic":true}));
    let run = kernel
        .start_run("flow", json!({"text":"concurrent","count":1}))
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        kernel.resume(&run.id, "consume", "step"),
        kernel.resume(&run.id, "consume", "step")
    );
    assert_ne!(a.is_ok(), b.is_ok());
    assert!(kernel
        .draft(&run.id, "consume", json!({"message":"stale"}))
        .await
        .is_err());
    let waiting = kernel.run(&run.id).unwrap();
    assert_eq!(waiting.status, "waiting_approval");
    assert_eq!(waiting.cursor, 3);
    assert_eq!(waiting.resolved_config, Some(json!({"message":"last"})));
    let completed = kernel.resume(&run.id, "last", "step").await.unwrap();
    assert_eq!(completed.status, "completed");
    assert_eq!(completed.steps.len(), 4);
}

#[tokio::test]
async fn http_and_real_websocket() {
    let (_directory, kernel, _) = setup().await;
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    for path in [
        "/",
        "/index.html",
        "/relay.css",
        "/missing.js",
        "/api/missing",
        "/ws/missing",
    ] {
        client
            .get(path)
            .send()
            .await
            .assert_status(poem::http::StatusCode::NOT_FOUND);
    }
    client
        .get("/api/plugins")
        .send()
        .await
        .assert_status_is_ok();
    let body = client
        .get("/api/instances")
        .send()
        .await
        .0
        .into_body()
        .into_string()
        .await
        .unwrap();
    assert!(!body.contains("secret-a"));
    assert!(body.contains("\"token\":null"));
    client
        .post("/api/workflows")
        .body_json(&workflow())
        .send()
        .await
        .assert_status_is_ok();
    client
        .post("/api/instances/a/options")
        .body_json(&json!({"source":"choices","formState":{"prefix":"HTTP-"}}))
        .send()
        .await
        .assert_json(json!([{"label":"HTTP-Alpha","value":"Alpha"}]))
        .await;
    let acceptor = TcpListener::bind("127.0.0.1:0")
        .into_acceptor()
        .await
        .unwrap();
    let address = acceptor.local_addr()[0]
        .as_socket_addr()
        .unwrap()
        .to_owned();
    let app = relayd::web::app(kernel.clone());
    let server = tokio::spawn(async move {
        poem::Server::new_with_acceptor(acceptor)
            .run(app)
            .await
            .unwrap();
    });
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{address}/ws"))
        .await
        .unwrap();
    let response = client
        .post("/api/workflows/flow/run")
        .body_json(&json!({"text":"http","count":4}))
        .send()
        .await;
    response.assert_status_is_ok();
    let message = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let event: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
    assert_eq!(event["kind"], "state");
    assert!(event["data"].get("archived").is_none());
    let id = event["runId"].as_str().unwrap();
    client
        .get(format!("/api/runs/{id}"))
        .send()
        .await
        .assert_status_is_ok();
    client
        .patch(format!("/api/runs/{id}/draft"))
        .body_json(&json!({"resolvedConfig":{"message":"HTTP edit"}}))
        .send()
        .await
        .assert_status(poem::http::StatusCode::BAD_REQUEST);
    client
        .patch(format!("/api/runs/{id}/draft"))
        .body_json(&json!({"stepId":"consume","resolvedConfig":{"message":"HTTP edit"}}))
        .send()
        .await
        .assert_status_is_ok();
    client
        .post(format!("/api/runs/{id}/resume"))
        .body_json(&json!({"mode":"all"}))
        .send()
        .await
        .assert_status(poem::http::StatusCode::BAD_REQUEST);
    client
        .post(format!("/api/runs/{id}/resume"))
        .body_json(&json!({"stepId":"consume","mode":"all"}))
        .send()
        .await
        .assert_status_is_ok();
    assert_eq!(
        kernel.run(id).unwrap().steps[2].output["message"],
        "HTTP edit"
    );
    assert_eq!(kernel.run(id).unwrap().status, "completed");
    let archived = client.post(format!("/api/runs/{id}/archive")).send().await;
    archived.assert_status_is_ok();
    let archived: Value = archived.0.into_body().into_json().await.unwrap();
    assert_eq!(archived["status"], "archived");
    assert!(archived.get("archived").is_none());
    server.abort();
}

#[test]
fn strict_templates() {
    assert!(relayd::template::resolve(&json!("{{ missing }}"), &json!({})).is_err());
    let context = json!({"value":{"a":[1,true,null]},"number":3});
    assert_eq!(
        relayd::template::resolve(&json!("{{ value }}"), &context).unwrap(),
        context["value"]
    );
    assert_eq!(
        relayd::template::resolve(&json!("{{ number }} + {{ number }}"), &context).unwrap(),
        "3 + 3"
    );
    assert!(relayd::template::resolve(&json!("{{ missing.value }}"), &context).is_err());
    assert!(relayd::template::condition("{{ number > 2 }}", &context).unwrap());
}
