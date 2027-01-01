use futures_util::StreamExt;
use poem::{
    listener::{Acceptor, Listener, TcpListener},
    test::TestClient,
};
use relayd::{model::*, Kernel};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

#[tokio::test]
async fn version_endpoint_checks_the_client_requirement() {
    use poem::http::StatusCode;

    let directory = tempfile::tempdir().unwrap();
    let kernel = Kernel::open(directory.path(), &directory.path().join("plugins"))
        .await
        .unwrap();
    let client = TestClient::new(relayd::web::app(kernel));
    for (url, compatible) in [
        ("/api/version?requirement=%3E%3D0.0.0", true),
        ("/api/version?requirement=%3C0.0.0", false),
    ] {
        let response = client.get(url).send().await;
        response.assert_status_is_ok();
        response.assert_header("cache-control", "no-store");
        response
            .assert_json(json!({"version": env!("CARGO_PKG_VERSION"), "compatible": compatible}))
            .await;
    }
    for url in ["/api/version", "/api/version?requirement=invalid"] {
        client
            .get(url)
            .send()
            .await
            .assert_status(StatusCode::BAD_REQUEST);
    }
}

fn fixture_binary() -> std::path::PathBuf {
    static BINARY: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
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
                        value["executable"].as_str().map(std::path::PathBuf::from)
                    } else {
                        None
                    }
                })
                .unwrap()
        })
        .clone()
}

fn write_descriptor(directory: &std::path::Path, descriptor: Value) {
    std::fs::create_dir_all(directory).unwrap();
    std::fs::write(
        directory.join("plugin.json"),
        serde_json::to_vec(&descriptor).unwrap(),
    )
    .unwrap();
}

fn plugin_directory(path: &std::path::Path) -> std::path::PathBuf {
    let root = path.join("plugins");
    write_descriptor(
        &root.join("demo"),
        json!({"id":"demo","protocolVersion":1,"hostVersion":"^0.1","command":fixture_binary(),"args":[]}),
    );
    root
}

async fn setup() -> (tempfile::TempDir, Arc<Kernel>, ()) {
    let directory = tempfile::tempdir().unwrap();
    let root = plugin_directory(directory.path());
    let kernel = Kernel::open(directory.path(), root).await.unwrap();
    for (id, name) in [("a", "Alpha"), ("b", "Beta")] {
        kernel
            .save_instance(
                Instance {
                    id: id.into(),
                    plugin_id: "demo".into(),
                    name: name.into(),
                    config: json!({"name":name,"token":format!("secret-{id}")}),
                    enabled: true,
                    timeout_seconds: None,
                },
                true,
            )
            .await
            .unwrap();
    }
    (directory, kernel, ())
}

/// Pauses time and advances it one second at a time so a hanging lifecycle RPC
/// reaches its deadline without waiting it out for real, then resumes the clock
/// for the process cleanup the invalidation needs.
async fn advance_to_timeout<T>(task: &mut tokio::task::JoinHandle<T>) -> T {
    tokio::time::pause();
    for _ in 0..130 {
        tokio::time::advance(Duration::from_secs(1)).await;
        if task.is_finished() {
            break;
        }
    }
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the hanging call did not time out")
        .expect("the timed out call panicked")
}

fn workflow() -> Workflow {
    serde_json::from_value(json!({"id":"flow","name":"Flow","trigger":{"instanceId":"a","triggerId":"demo.ping"},"steps":[
        {"id":"produce","instanceId":"a","actionId":"demo.produce","params":{"text":"{{ trigger.text }}","count":"{{ trigger.count }}"}},
        {"id":"skip","instanceId":"b","actionId":"demo.consume","when":"false","params":{"message":"{{ absent.value }}"}},
        {"id":"consume","instanceId":"b","actionId":"demo.consume","executionMode":"manual","params":{"message":"Got {{ steps.produce.output.params.text }}","item":"{{ steps.produce.output }}","nested":["{{ trigger.count }}","{{ true }}"]}},
        {"id":"last","instanceId":"b","actionId":"demo.consume","executionMode":"manual","params":{"message":"last"}}
    ]})).unwrap()
}

/// One step that lets the fixture report a listener health for an instance.
fn health_workflow(id: &str, instance_id: &str) -> Workflow {
    serde_json::from_value(json!({"id":id,"name":id,"steps":[
        {"id":"produce","instanceId":instance_id,"actionId":"demo.produce","params":{
            "healthOp":"{{ trigger.healthOp }}","healthTarget":"{{ trigger.healthTarget }}"}}
    ]}))
    .unwrap()
}

/// One ordinary step, without any health reporting.
fn plain_workflow(id: &str, instance_id: &str) -> Workflow {
    serde_json::from_value(json!({"id":id,"name":id,"steps":[
        {"id":"produce","instanceId":instance_id,"actionId":"demo.produce","params":{"text":"still working"}}
    ]})).unwrap()
}

/// One step whose parameters push the execute request past the frame limit.
fn oversized_workflow(id: &str, instance_id: &str) -> Workflow {
    serde_json::from_value(json!({"id":id,"name":id,"steps":[
        {"id":"produce","instanceId":instance_id,"actionId":"demo.produce",
         "params":{"text":"x".repeat(relay_sdk::MAX_FRAME_BYTES + 64)}}
    ]}))
    .unwrap()
}

/// One step that keeps the action busy while it logs.
fn delayed_workflow(id: &str, instance_id: &str, delay_ms: u64) -> Workflow {
    serde_json::from_value(json!({"id":id,"name":id,"steps":[
        {"id":"produce","instanceId":instance_id,"actionId":"demo.produce",
         "params":{"text":"delayed","delayMs":delay_ms}}
    ]}))
    .unwrap()
}

/// A flow that is triggered by a burst and calls another instance.
fn burst_workflow(id: &str, trigger_instance: &str, step_instance: &str) -> Workflow {
    serde_json::from_value(json!({
        "id": id,
        "name": id,
        "trigger": {"instanceId": trigger_instance, "triggerId": "demo.ping"},
        "steps": [
            {"id":"produce","instanceId":step_instance,"actionId":"demo.produce","params":{"text":"from burst"}}
        ]
    }))
    .unwrap()
}

fn state_of<'a>(states: &'a [Value], id: &str) -> &'a Value {
    states
        .iter()
        .find(|state| state["instanceId"] == json!(id))
        .unwrap_or_else(|| panic!("missing instance state {id}"))
}

fn health_of<'a>(states: &'a [Value], id: &str) -> Option<&'a str> {
    state_of(states, id)["listenerHealth"].as_str()
}

fn status_of<'a>(states: &'a [Value], id: &str) -> &'a str {
    state_of(states, id)["status"].as_str().unwrap()
}

async fn instance_states(client: &TestClient<impl poem::Endpoint>) -> Vec<Value> {
    client
        .get("/api/instance-states")
        .send()
        .await
        .0
        .into_body()
        .into_json()
        .await
        .unwrap()
}

/// Waits until every listed instance reports the expected health and status.
async fn wait_instance_states(
    client: &TestClient<impl poem::Endpoint>,
    expected: &[(&str, Option<&str>, &str)],
) -> Vec<Value> {
    let mut last = Vec::new();
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            last = instance_states(client).await;
            if expected.iter().all(|(id, health, status)| {
                health_of(&last, id) == *health && status_of(&last, id) == *status
            }) {
                return last.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    result.unwrap_or_else(|_| panic!("instance states never matched: {last:?}"))
}

/// Waits until a run is persisted and returns its id.
async fn wait_run_id(kernel: &Arc<Kernel>) -> String {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(run) = kernel.runs().unwrap().first() {
                return run.id.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no run was created"))
}

/// Waits until a persisted run carries the given log line.
async fn wait_run_with_log(kernel: &Arc<Kernel>, needle: &str) -> Run {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            for run in kernel.runs().unwrap() {
                if run.logs.iter().any(|log| log.contains(needle)) {
                    return run;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("run log {needle} never appeared"))
}

/// Waits until a persisted run reaches a terminal state.
async fn wait_terminal_run(kernel: &Arc<Kernel>, id: &str) -> Run {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let run = kernel.runs().unwrap().into_iter().find(|run| run.id == id);
            if let Some(run) = run {
                if matches!(
                    run.status,
                    RunStatus::Completed
                        | RunStatus::Failed
                        | RunStatus::Unknown
                        | RunStatus::Archived
                ) {
                    return run;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("run {id} never finished"))
}

#[tokio::test]
async fn step_when_false_policy() {
    struct Case {
        name: &'static str,
        when: &'static str,
        when_false: Option<&'static str>,
        params: Value,
        status: RunStatus,
        step_status: StepStatus,
        cursor: usize,
        steps: usize,
        consume_dispatches: usize,
        resume: bool,
    }
    let cases = [
        Case {
            name: "stop_false",
            when: r#"(trigger["text"] == "hello") and (trigger["count"] == 9)"#,
            when_false: Some("stop"),
            params: json!({"message":"{{ absent.value }}"}),
            status: RunStatus::Filtered,
            step_status: StepStatus::Skipped,
            cursor: 2,
            steps: 2,
            consume_dispatches: 0,
            resume: false,
        },
        Case {
            name: "skip_explicit_false",
            when: r#"(trigger["text"] == "hello") and (trigger["count"] == 9)"#,
            when_false: Some("skip"),
            params: json!({"message":"{{ absent.value }}"}),
            status: RunStatus::WaitingApproval,
            step_status: StepStatus::Skipped,
            cursor: 2,
            steps: 2,
            consume_dispatches: 0,
            resume: false,
        },
        Case {
            name: "stop_true",
            when: r#"(trigger["text"] == "hello") and (trigger["count"] == 7)"#,
            when_false: Some("stop"),
            params: json!({"message":"allowed"}),
            status: RunStatus::WaitingApproval,
            step_status: StepStatus::Completed,
            cursor: 2,
            steps: 2,
            consume_dispatches: 1,
            resume: true,
        },
        Case {
            name: "undefined_condition",
            when: r#"trigger["missing"]"#,
            when_false: Some("stop"),
            params: json!({"message":"allowed"}),
            status: RunStatus::Failed,
            step_status: StepStatus::Failed,
            cursor: 1,
            steps: 2,
            consume_dispatches: 0,
            resume: false,
        },
        Case {
            name: "invalid_condition",
            when: "{{ 1 + }}",
            when_false: None,
            params: json!({"message":"allowed"}),
            status: RunStatus::Failed,
            step_status: StepStatus::Failed,
            cursor: 1,
            steps: 2,
            consume_dispatches: 0,
            resume: false,
        },
    ];
    for case in cases {
        let (_directory, kernel, _) = setup().await;
        let mut definition = serde_json::to_value(workflow()).unwrap();
        definition["id"] = json!(case.name);
        definition["steps"][1]["when"] = json!(case.when);
        definition["steps"][1]["params"] = case.params;
        if let Some(policy) = case.when_false {
            definition["steps"][1]["whenFalse"] = json!(policy);
        }
        let flow: Workflow = serde_json::from_value(definition).unwrap();
        kernel.save_workflow(flow, true).unwrap();
        let run = kernel
            .start_run(case.name, json!({"text":"hello","count":7}))
            .await
            .unwrap();
        let persisted = kernel.run(&run.id).unwrap();
        assert_eq!(persisted.status, case.status, "{}", case.name);
        assert_eq!(persisted.cursor, case.cursor, "{}", case.name);
        assert_eq!(persisted.steps.len(), case.steps, "{}", case.name);
        assert_eq!(persisted.steps[1].status, case.step_status, "{}", case.name);
        assert_eq!(
            persisted
                .logs
                .iter()
                .filter(|log| log.contains("demo.consume started"))
                .count(),
            case.consume_dispatches,
            "{}",
            case.name
        );
        if case.status == RunStatus::Filtered {
            assert!(persisted.steps[1].execution_id.is_none());
            assert_eq!(persisted.steps[1].resolved_config, Value::Null);
            assert_eq!(persisted.steps[1].output, Value::Null);
            assert_eq!(persisted.resolved_config, None);
            assert_eq!(persisted.artifacts.len(), 1);
            assert!(kernel.resume(&run.id, "consume", "all").await.is_err());
        }
        if case.status == RunStatus::Failed {
            assert!(persisted.error.is_some(), "{}", case.name);
        }
        if case.resume {
            let resumed = kernel.resume(&run.id, "consume", "all").await.unwrap();
            assert_eq!(resumed.status, RunStatus::Completed);
            assert_eq!(resumed.cursor, 4);
        }
    }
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
    kernel.shutdown().await;
    drop(kernel);
    let reopened = Kernel::open(directory.path(), plugin_directory(directory.path()))
        .await
        .unwrap();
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
async fn failed_reload_is_reported_without_affecting_other_instances() {
    let (_directory, kernel, _) = setup().await;
    let mut instance = kernel
        .instances()
        .unwrap()
        .into_iter()
        .find(|i| i.id == "a")
        .unwrap();
    instance.config["name"] = json!("Rejected");
    kernel.save_instance(instance, false).await.unwrap();
    assert!(kernel.options("a", "choices", json!({})).await.is_err());
    let state = kernel
        .instance_states()
        .unwrap()
        .into_iter()
        .find(|s| s.instance_id == "a")
        .unwrap();
    assert_eq!(state.status, InstanceStatus::Failed);
    assert!(state.last_error.unwrap().contains("plugin rejected reload"));
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    let states: Vec<InstanceState> = client
        .get("/api/instance-states")
        .send()
        .await
        .0
        .into_body()
        .into_json()
        .await
        .unwrap();
    assert!(states.iter().any(|s| s.instance_id == "a"
        && s.status == InstanceStatus::Failed
        && s.last_error
            .as_ref()
            .is_some_and(|e| e.contains("plugin rejected reload"))));
    assert!(kernel.options("b", "choices", json!({})).await.is_ok());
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
    assert_eq!(run.status, RunStatus::WaitingApproval);
    assert_eq!(run.steps[1].status, StepStatus::Skipped);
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
    assert!(run.steps[0].execution_id.is_some());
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
    assert_eq!(quick.quick_actions[0].status, QuickActionStatus::Completed);
    assert_ne!(
        quick.quick_actions[0].execution_id,
        run.steps[0].execution_id.as_ref().unwrap().as_str()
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
    assert_eq!(resumed.status, RunStatus::WaitingApproval);
    assert_eq!(resumed.cursor, 3);
    assert_eq!(resumed.steps[2].output["message"], "edited");
    assert_ne!(resumed.workflow.steps[2].params, changed.steps[2].params);
    assert_eq!(
        kernel.workflows().unwrap()[0].steps[2].params,
        changed.steps[2].params
    );
    let completed = kernel.resume(&run.id, "last", "all").await.unwrap();
    assert_eq!(completed.status, RunStatus::Completed);
    assert!(kernel.resume(&run.id, "last", "step").await.is_err());
    let archived = kernel.archive(&run.id).await.unwrap();
    assert_eq!(archived.status, RunStatus::Archived);
    assert!(kernel
        .quick_action(&run.id, "a", "demo.quick_note", json!({"note":"x"}))
        .await
        .is_err());
    let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    let logs: Vec<_> = events
        .iter()
        .filter(|e| e.kind == EventKind::Log && e.run_id.as_deref() == Some(run.id.as_str()))
        .map(|e| e.data.clone())
        .collect();
    assert!(!logs.is_empty());
    let persisted: Vec<_> = archived
        .logs
        .iter()
        .enumerate()
        .map(|(index, line)| json!({ "index": index, "line": line }))
        .collect();
    assert_eq!(logs, persisted);
    assert!(events
        .iter()
        .any(|e| e.kind == EventKind::State && e.data["status"] == "waiting_approval"));
}

#[tokio::test]
async fn real_trigger_and_quick_action_requirement() {
    let (_directory, kernel, _) = setup().await;
    let mut disabled = workflow();
    disabled.id = "disabled".into();
    disabled.enabled = false;
    kernel.save_workflow(disabled, true).unwrap();
    assert!(workflow().enabled);
    kernel.save_workflow(workflow(), true).unwrap();
    let mut events = kernel.events.subscribe();
    let mut emit = workflow();
    emit.id = "emit".into();
    emit.trigger = None;
    emit.steps.truncate(1);
    emit.steps[0].instance_id = "b".into();
    emit.steps[0].params = json!({"triggerPayload":{"text":"wrong instance","count":1}});
    kernel.save_workflow(emit.clone(), true).unwrap();
    kernel.start_run("emit", json!({})).await.unwrap();
    emit.steps[0].instance_id = "a".into();
    emit.steps[0].params = json!({"triggerPayload":{"text":"triggered","count":2}});
    kernel.save_workflow(emit, false).unwrap();
    kernel.start_run("emit", json!({})).await.unwrap();
    let id = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.data["status"] == "waiting_approval" {
                break event.run_id.unwrap();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(kernel.runs().unwrap().len(), 3);
    assert_eq!(
        kernel.run(&id).unwrap().steps[0].output["params"]["text"],
        "triggered"
    );
    let archived = kernel.archive(&id).await.unwrap();
    assert_eq!(archived.status, RunStatus::Archived);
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
    assert_eq!(rejected.status, RunStatus::Completed);
    assert!(rejected.quick_actions[0]
        .error
        .as_ref()
        .unwrap()
        .contains("artifact"));
}

/// A subscriber that cannot be persisted must not stop the other subscribers
/// of the same trigger.
#[tokio::test]
async fn a_failing_subscriber_does_not_stop_the_other_subscribers() {
    let (directory, kernel, _) = setup().await;
    // Two subscribers of the same trigger, saved in dispatch order.
    kernel
        .save_workflow(burst_workflow("first", "b", "b"), true)
        .unwrap();
    kernel
        .save_workflow(burst_workflow("second", "b", "b"), true)
        .unwrap();
    // The emit workflow triggers both of them.
    let mut emit = plain_workflow("emit", "b");
    emit.steps[0].params = json!({"triggerPayload":{"text":"ping","count":1}});
    kernel.save_workflow(emit, true).unwrap();
    // The first subscriber cannot be persisted.
    let db = rusqlite::Connection::open(directory.path().join("relay.sqlite")).unwrap();
    db.execute_batch(
        r#"
        CREATE TRIGGER reject_first_subscriber BEFORE INSERT ON runs
        WHEN json_extract(NEW.data,'$.workflow.id') = 'first'
        BEGIN
          SELECT RAISE(ABORT,'injected subscriber failure');
        END;
        "#,
    )
    .unwrap();
    let mut events = kernel.events.subscribe();
    kernel.start_run("emit", json!({})).await.unwrap();
    // The second subscriber still runs to the end.
    let id = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.kind == EventKind::State && event.data["status"] == "completed" {
                let run = kernel.run(event.run_id.as_ref().unwrap()).unwrap();
                if run.workflow.id == "second" {
                    break run.id;
                }
            }
        }
    })
    .await
    .expect("the second subscriber never completed");
    let run = kernel.run(&id).unwrap();
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.steps[0].output["params"]["text"], "from burst");
    // The rejected subscriber never got a run.
    let runs = kernel.runs().unwrap();
    assert!(runs.iter().all(|run| run.workflow.id != "first"));
    assert_eq!(runs.len(), 2);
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
                break event.run_id.unwrap();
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
    assert_eq!(waiting.status, RunStatus::WaitingApproval);
    assert_eq!(waiting.cursor, 3);
    assert_eq!(waiting.resolved_config, Some(json!({"message":"last"})));
    let completed = kernel.resume(&run.id, "last", "step").await.unwrap();
    assert_eq!(completed.status, RunStatus::Completed);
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
    let plugins: Vec<Value> = client
        .get("/api/plugins")
        .send()
        .await
        .0
        .into_body()
        .into_json()
        .await
        .unwrap();
    let demo = plugins.iter().find(|plugin| plugin["id"] == "demo").unwrap();
    let produce = demo["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|action| action["id"] == "demo.produce")
        .unwrap();
    assert_eq!(
        produce["schema"]["properties"]["text"]["description"],
        "Text to include in the generated output."
    );
    assert_eq!(
        produce["outputSchema"]["properties"]["params"]["properties"]["text"]["description"],
        "Text supplied to the action."
    );
    // Descriptions are optional: a schema without them still deserializes as is.
    let legacy: relay_sdk::ActionDef = serde_json::from_value(json!({
        "id":"legacy","name":"Legacy","schema":{"type":"object","properties":{"x":{"type":"string"}}}
    }))
    .unwrap();
    assert!(legacy.output_schema.is_none());
    assert!(legacy.schema["properties"]["x"].get("description").is_none());
    assert!(demo["triggers"][0].get("outputSchema").is_none());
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
    assert_eq!(kernel.run(id).unwrap().status, RunStatus::Completed);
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

#[tokio::test]
async fn crash_fails_pending_preserves_enabled_and_offline_manifest() {
    let (directory, kernel, _) = setup().await;
    let mut flow = workflow();
    flow.trigger = None;
    flow.steps.truncate(1);
    flow.steps[0].params = json!({"hang":true});
    kernel.save_workflow(flow.clone(), true).unwrap();
    flow.id = "crash".into();
    flow.steps[0].params = json!({"crash":true});
    kernel.save_workflow(flow, true).unwrap();
    let pending = kernel.start_run("flow", json!({}));
    let crash = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        kernel.start_run("crash", json!({})).await.unwrap()
    };
    let (pending, crash) = tokio::join!(pending, crash);
    for run in [pending.unwrap(), crash] {
        assert_eq!(run.status, RunStatus::Unknown);
        assert_eq!(run.steps[0].status, StepStatus::Unknown);
        assert!(run.steps[0].error.is_some());
    }
    assert!(kernel.instances().unwrap().iter().all(|i| i.enabled));
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Failed);
    assert!(kernel
        .instance_states()
        .unwrap()
        .iter()
        .all(|s| s.status == InstanceStatus::Failed));
    std::fs::remove_file(directory.path().join("plugins/demo/plugin.json")).unwrap();
    kernel.shutdown().await;
    drop(kernel);
    let reopened = Kernel::open(directory.path(), directory.path().join("plugins"))
        .await
        .unwrap();
    assert_eq!(reopened.plugins()[0].id, "demo");
    assert!(reopened
        .instances()
        .unwrap()
        .iter()
        .all(|i| i.enabled && i.config["token"].is_null()));
}

#[tokio::test]
async fn instance_timeout_bounds_the_action_and_keeps_the_record() {
    let (_directory, kernel, _) = setup().await;
    kernel
        .save_instance(
            Instance {
                id: "short".into(),
                plugin_id: "demo".into(),
                name: "short".into(),
                config: json!({"name":"short","token":"secret"}),
                enabled: true,
                timeout_seconds: Some(1),
            },
            true,
        )
        .await
        .unwrap();
    // A deadline outside 1..=300 is refused before the instance is stored.
    assert!(kernel
        .save_instance(
            Instance {
                id: "bad".into(),
                plugin_id: "demo".into(),
                name: "bad".into(),
                config: json!({"name":"bad","token":"secret"}),
                enabled: true,
                timeout_seconds: Some(301),
            },
            true,
        )
        .await
        .is_err());
    assert!(kernel.instances().unwrap().iter().all(|i| i.id != "bad"));

    // Instance "a" keeps the default deadline: a 5.5s action exceeds the old 5s
    // default and only completes under the 120s default.
    for (id, delay, status) in [
        ("short", 1500, StepStatus::Unknown),
        ("a", 5500, StepStatus::Completed),
    ] {
        let mut flow = workflow();
        flow.id = format!("flow-{id}");
        flow.trigger = None;
        flow.steps.truncate(1);
        flow.steps[0].instance_id = id.into();
        flow.steps[0].params = json!({"text":"hello","delayMs":delay});
        kernel.save_workflow(flow, true).unwrap();
        let run = kernel
            .start_run(&format!("flow-{id}"), json!({}))
            .await
            .unwrap();
        assert_eq!(run.steps[0].status, status);
        // The record survives the roundtrip.
        let stored = kernel.run(&run.id).unwrap();
        assert_eq!(stored.steps[0].status, status);
        if status == StepStatus::Completed {
            assert_eq!(stored.steps[0].output["params"]["text"], "hello");
        }
    }
}

#[tokio::test]
async fn timeout_unknown_and_explicit_shutdown() {
    let (_directory, kernel, _) = setup().await;
    // The workflow and quick-action default is long; make the hangs fail fast.
    let mut instance = kernel
        .instances()
        .unwrap()
        .into_iter()
        .find(|i| i.id == "a")
        .unwrap();
    instance.timeout_seconds = Some(1);
    kernel.save_instance(instance, false).await.unwrap();
    let mut flow = workflow();
    flow.trigger = None;
    flow.steps.truncate(1);
    flow.steps[0].params = json!({"hang":true});
    kernel.save_workflow(flow, true).unwrap();
    let run = kernel.start_run("flow", json!({})).await.unwrap();
    assert_eq!(run.status, RunStatus::Unknown);
    assert!(kernel.resume(&run.id, "produce", "step").await.is_err());
    let mut completed = workflow();
    completed.id = "complete".into();
    completed.trigger = None;
    completed.steps.truncate(1);
    completed.steps[0].params = json!({});
    kernel.save_workflow(completed, true).unwrap();
    let run = kernel.start_run("complete", json!({})).await.unwrap();
    let run = kernel
        .quick_action(
            &run.id,
            "a",
            "demo.quick_note",
            json!({"note":"uncertain","hang":true}),
        )
        .await
        .unwrap();
    assert_eq!(run.quick_actions[0].status, QuickActionStatus::Unknown);
    kernel.shutdown().await;
    let state = &kernel.plugin_states()[0];
    assert_eq!(state.status, PluginStatus::Stopped);
    assert!(state.last_error.is_none());
    assert!(kernel
        .instance_states()
        .unwrap()
        .iter()
        .all(|s| s.status == InstanceStatus::Stopped && s.last_error.is_none()));
}

#[tokio::test]
async fn first_install_failures_are_visible_as_typed_state_without_manifest() {
    for (host, command, expected) in [
        ("^99", "never-run", "incompatible hostVersion"),
        ("^0.1", "missing-executable", "missing-executable"),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("plugins");
        let plugin = root.join("broken");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("plugin.json"),
            serde_json::to_vec(
                &json!({"id":"broken","protocolVersion":1,"hostVersion":host,"command":command}),
            )
            .unwrap(),
        )
        .unwrap();
        let kernel = Kernel::open(directory.path(), root).await.unwrap();
        assert!(kernel.plugins().is_empty());
        let client = TestClient::new(relayd::web::app(kernel.clone()));
        let states: Vec<PluginState> = client
            .get("/api/plugin-states")
            .send()
            .await
            .0
            .into_body()
            .into_json()
            .await
            .unwrap();
        assert_eq!(states.len(), 1);
        assert_eq!(states[0].plugin_id, "broken");
        assert_eq!(states[0].status, PluginStatus::Failed);
        assert!(states[0].last_error.as_ref().unwrap().contains(expected));
        assert!(kernel
            .save_instance(
                Instance {
                    id: "new".into(),
                    plugin_id: "broken".into(),
                    name: "No manifest".into(),
                    config: json!({}),
                    enabled: true,
                    timeout_seconds: None,
                },
                true
            )
            .await
            .is_err());
    }
}

#[tokio::test]
async fn startup_notifications_do_not_block_start_response() {
    let (_directory, kernel, _) = setup().await;
    let mut flow = workflow();
    flow.steps.clear();
    kernel.save_workflow(flow, true).unwrap();
    let mut instance = kernel
        .instances()
        .unwrap()
        .into_iter()
        .find(|i| i.id == "a")
        .unwrap();
    instance.config["startupBurst"] = json!(32);
    kernel.save_instance(instance, false).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if kernel.runs().unwrap().len() == 32 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(kernel
        .runs()
        .unwrap()
        .iter()
        .all(|r| r.status == RunStatus::Completed));
}

#[tokio::test]
async fn reopened_inflight_records_are_unknown_without_replay() {
    let (directory, kernel, _) = setup().await;
    let mut flow = workflow();
    flow.trigger = None;
    flow.steps.truncate(1);
    flow.steps[0].params = json!({});
    kernel.save_workflow(flow, true).unwrap();
    let mut run = kernel.start_run("flow", json!({})).await.unwrap();
    run.status = RunStatus::Running;
    run.steps[0].status = StepStatus::Running;
    run.quick_actions.push(QuickActionRecord {
        execution_id: "interrupted-quick".into(),
        status: QuickActionStatus::Running,
        instance_id: "a".into(),
        action_id: "demo.quick_note".into(),
        params: json!({"note":"never replay"}),
        result: None,
        error: None,
    });
    let db = rusqlite::Connection::open(directory.path().join("relay.sqlite")).unwrap();
    db.execute(
        "UPDATE runs SET data=?1 WHERE id=?2",
        rusqlite::params![serde_json::to_string(&run).unwrap(), run.id],
    )
    .unwrap();
    kernel.shutdown().await;
    drop(kernel);
    let reopened = Kernel::open(directory.path(), plugin_directory(directory.path()))
        .await
        .unwrap();
    let recovered = reopened.run(&run.id).unwrap();
    assert_eq!(recovered.status, RunStatus::Unknown);
    assert_eq!(recovered.steps[0].status, StepStatus::Unknown);
    assert_eq!(
        recovered.quick_actions[0].status,
        QuickActionStatus::Unknown
    );
    assert_eq!(recovered.logs, run.logs);
}

#[tokio::test]
async fn static_compatibility_rejects_before_spawn_and_handshake_must_match() {
    let directory = tempfile::tempdir().unwrap();
    let root = plugin_directory(directory.path());
    let descriptor = root.join("demo/plugin.json");
    let original: Value = serde_json::from_slice(&std::fs::read(&descriptor).unwrap()).unwrap();
    for (key, value) in [
        ("hostVersion", json!(">=99")),
        ("protocolVersion", json!(99)),
        ("id", json!("../escape")),
    ] {
        let mut bad = original.clone();
        bad[key] = value;
        bad["command"] = json!("does-not-exist");
        std::fs::write(&descriptor, serde_json::to_vec(&bad).unwrap()).unwrap();
        let kernel = Kernel::open(directory.path(), &root).await.unwrap();
        assert!(kernel.plugins().is_empty());
    }
    let mut mismatch = original.clone();
    mismatch["hostVersion"] = json!(">=0.1, <0.2");
    std::fs::write(&descriptor, serde_json::to_vec(&mismatch).unwrap()).unwrap();
    let kernel = Kernel::open(directory.path(), &root).await.unwrap();
    assert!(kernel.plugins().is_empty());
    assert!(relayd::process::PluginDescriptor {
        id: "demo".into(),
        protocol_version: 1,
        host_version: ">=99".into(),
        command: "no".into(),
        args: vec![],
    }
    .validate()
    .is_err());
}

#[tokio::test]
async fn late_trigger_after_stop_keeps_plugin_and_other_instances_alive() {
    let (directory, kernel, _) = setup().await;
    let marker = directory.path().join("late-trigger");
    let mut instance = kernel
        .instances()
        .unwrap()
        .into_iter()
        .find(|i| i.id == "a")
        .unwrap();
    instance.config["lateAfterStop"] = json!(1200);
    instance.config["lateMarker"] = json!(marker.to_string_lossy().to_string());
    instance.config["lateCompanion"] = json!("b");
    kernel.save_instance(instance, false).await.unwrap();
    kernel.toggle_instance("a").await.unwrap();
    assert!(
        !kernel
            .instances()
            .unwrap()
            .iter()
            .find(|i| i.id == "a")
            .unwrap()
            .enabled
    );
    let mut flow = workflow();
    flow.trigger = Some(Trigger {
        instance_id: "b".into(),
        trigger_id: "demo.ping".into(),
    });
    flow.steps.truncate(1);
    flow.steps[0].instance_id = "b".into();
    kernel.save_workflow(flow, true).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let done = kernel
                .runs()
                .unwrap()
                .first()
                .is_some_and(|run| run.status == RunStatus::Completed);
            if done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // The child really emitted the late trigger for the stopped instance.
    assert!(marker.exists(), "fixture did not emit the late trigger");
    // The late trigger was ignored instead of killing the plugin process.
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Ready);
    // The notification right after the late one still reached the host and other
    // instances still execute.
    let run = kernel.runs().unwrap().remove(0);
    assert_eq!(run.steps[0].output["params"]["text"], "late");
    assert_eq!(kernel.runs().unwrap().len(), 1);
    assert_eq!(
        kernel
            .instance_states()
            .unwrap()
            .iter()
            .find(|s| s.instance_id == "b")
            .unwrap()
            .status,
        InstanceStatus::Running
    );
}

#[tokio::test]
async fn start_timeout_fails_plugin_without_late_restart() {
    let (_directory, kernel, _) = setup().await;
    // A fresh enabled instance whose start hangs. The lifecycle deadline is
    // minutes long, so the test advances the paused clock instead of waiting
    // it out.
    let mut saving = {
        let kernel = kernel.clone();
        tokio::spawn(async move {
            kernel
                .save_instance(
                    Instance {
                        id: "late-start-1".into(),
                        plugin_id: "demo".into(),
                        name: "Late start".into(),
                        config: json!({"name":"Late","token":"secret","startDelayMs":2000}),
                        enabled: true,
                        timeout_seconds: None,
                    },
                    true,
                )
                .await
        })
    };
    let saved = advance_to_timeout(&mut saving).await.unwrap();
    assert!(saved.enabled);
    let state = &kernel.plugin_states()[0];
    assert_eq!(state.status, PluginStatus::Failed);
    let error = state.last_error.clone().unwrap();
    assert!(error.contains("lifecycle start timed out"), "{error}");
    let failed = kernel
        .instance_states()
        .unwrap()
        .into_iter()
        .find(|s| s.instance_id == "late-start-1")
        .unwrap();
    assert_eq!(failed.status, InstanceStatus::Failed);
    assert!(failed.last_error.unwrap().contains("timed out"));
    // enabled stays the user intent, not the plugin outcome.
    assert!(
        kernel
            .instances()
            .unwrap()
            .iter()
            .find(|i| i.id == "late-start-1")
            .unwrap()
            .enabled
    );
    // The delayed start lands after the invalidation and must not restart anything.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Failed);
    assert_eq!(kernel.plugin_states()[0].last_error.clone().unwrap(), error);
    assert!(kernel
        .instance_states()
        .unwrap()
        .iter()
        .all(|s| s.status == InstanceStatus::Failed));
}

#[tokio::test]
async fn stop_timeout_fails_plugin_and_keeps_disabled_intent() {
    let (_directory, kernel, _) = setup().await;
    kernel
        .save_instance(
            Instance {
                id: "slow-stop-1".into(),
                plugin_id: "demo".into(),
                name: "Slow stop".into(),
                config: json!({"name":"Slow","token":"secret-slow"}),
                enabled: true,
                timeout_seconds: None,
            },
            true,
        )
        .await
        .unwrap();
    let mut toggling = {
        let kernel = kernel.clone();
        tokio::spawn(async move { kernel.toggle_instance("slow-stop-1").await })
    };
    let toggled = advance_to_timeout(&mut toggling).await.unwrap();
    assert!(!toggled.enabled);
    let state = &kernel.plugin_states()[0];
    assert_eq!(state.status, PluginStatus::Failed);
    let error = state.last_error.clone().unwrap();
    assert!(error.contains("lifecycle stop timed out"), "{error}");
    // The disabled intent survives the failed stop.
    assert!(
        !kernel
            .instances()
            .unwrap()
            .iter()
            .find(|i| i.id == "slow-stop-1")
            .unwrap()
            .enabled
    );
    let stopped = kernel
        .instance_states()
        .unwrap()
        .into_iter()
        .find(|s| s.instance_id == "slow-stop-1")
        .unwrap();
    // The failed stop stays visible even though the instance is disabled.
    assert_eq!(stopped.status, InstanceStatus::Failed);
    assert!(stopped.last_error.unwrap().contains("stop"));
    // No late restart once the hanging stop would have returned.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Failed);
    assert_eq!(kernel.plugin_states()[0].last_error.clone().unwrap(), error);
}

#[tokio::test]
async fn duplicate_plugin_id_keeps_first_directory_and_never_starts_the_second() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("plugins");
    write_descriptor(
        &root.join("a-demo"),
        json!({"id":"demo","protocolVersion":1,"hostVersion":"^0.1","command":fixture_binary(),"args":[]}),
    );
    let marker = directory.path().join("second-started");
    let script = directory.path().join("second.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf started > \"{}\"\nread -r request\n",
            marker.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    write_descriptor(
        &root.join("b-dup"),
        json!({"id":"demo","protocolVersion":1,"hostVersion":"^0.1","command":script,"args":[]}),
    );
    let kernel = Kernel::open(directory.path(), &root).await.unwrap();
    assert!(!marker.exists(), "duplicate plugin must not be spawned");
    assert_eq!(kernel.plugins().len(), 1);
    assert_eq!(kernel.plugin_states().len(), 1);
    assert_eq!(kernel.plugin_states()[0].plugin_id, "demo");
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Ready);
    kernel
        .save_instance(
            Instance {
                id: "x".into(),
                plugin_id: "demo".into(),
                name: "X".into(),
                config: json!({"name":"X","token":"secret-x"}),
                enabled: true,
                timeout_seconds: None,
            },
            true,
        )
        .await
        .unwrap();
    assert_eq!(
        kernel.instance_states().unwrap()[0].status,
        InstanceStatus::Running
    );
    let mut flow = workflow();
    flow.trigger = None;
    flow.steps.truncate(1);
    flow.steps[0].instance_id = "x".into();
    flow.steps[0].params = json!({"text":"first wins"});
    kernel.save_workflow(flow, true).unwrap();
    let run = kernel.start_run("flow", json!({})).await.unwrap();
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.steps[0].output["params"]["text"], "first wins");
    assert!(!marker.exists(), "duplicate plugin must not be spawned");
}

#[tokio::test]
async fn log_persistence_failure_does_not_cancel_the_action_result() {
    let (directory, kernel, _) = setup().await;
    let db = rusqlite::Connection::open(directory.path().join("relay.sqlite")).unwrap();
    db.execute_batch(
        r#"
        CREATE TRIGGER fail_log_persist_update BEFORE UPDATE ON runs
        WHEN json_array_length(json_extract(NEW.data,'$.logs')) > 0
         AND json_extract(NEW.data,'$.steps[0].status') = 'running'
        BEGIN
          SELECT RAISE(ABORT,'injected log persistence failure');
        END;
        CREATE TRIGGER fail_log_persist_insert BEFORE INSERT ON runs
        WHEN json_array_length(json_extract(NEW.data,'$.logs')) > 0
         AND json_extract(NEW.data,'$.steps[0].status') = 'running'
        BEGIN
          SELECT RAISE(ABORT,'injected log persistence failure');
        END;
        "#,
    )
    .unwrap();
    let injected = db
        .execute(
            "INSERT INTO runs (id,data) VALUES ('probe','{\"logs\":[\"x\"],\"steps\":[{\"status\":\"running\"}]}')",
            [],
        )
        .unwrap_err();
    assert!(
        injected
            .to_string()
            .contains("injected log persistence failure"),
        "{injected}"
    );
    let mut flow = workflow();
    flow.trigger = None;
    flow.steps.truncate(1);
    flow.steps[0].params = json!({"text":"logged","delayMs":500});
    kernel.save_workflow(flow, true).unwrap();
    let running = kernel.clone();
    let handle = tokio::spawn(async move { running.start_run("flow", json!({})).await });
    // While the action is pending, the rejected log write must not reach the
    // database while the step is still running.
    let mut observed = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let row: Option<String> = db
            .query_row(
                "SELECT data FROM runs ORDER BY rowid DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .ok();
        if let Some(row) = row {
            let value: Value = serde_json::from_str(&row).unwrap();
            if value["steps"][0]["status"] == "running" {
                observed = true;
                assert_eq!(
                    value["logs"].as_array().map_or(0, Vec::len),
                    0,
                    "the log write was persisted"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
                let row: String = db
                    .query_row(
                        "SELECT data FROM runs ORDER BY rowid DESC LIMIT 1",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                let value: Value = serde_json::from_str(&row).unwrap();
                assert_eq!(
                    value["logs"].as_array().map_or(0, Vec::len),
                    0,
                    "the log write was persisted"
                );
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(observed, "the running step was never observed");
    let run = handle.await.unwrap().unwrap();
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.steps[0].status, StepStatus::Completed);
    assert!(run.error.is_none());
    assert!(!run.logs.is_empty());
    let persisted = kernel.run(&run.id).unwrap();
    assert_eq!(persisted.status, RunStatus::Completed);
    // The injection rejects exactly the write shape the engine uses for logs.
    let data: String = db
        .query_row("SELECT data FROM runs WHERE id=?1", [&run.id], |r| r.get(0))
        .unwrap();
    let mut log_shape: Value = serde_json::from_str(&data).unwrap();
    log_shape["steps"][0]["status"] = json!("running");
    let rejected = db
        .execute(
            "UPDATE runs SET data=?1 WHERE id=?2",
            rusqlite::params![log_shape.to_string(), run.id],
        )
        .unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("injected log persistence failure"),
        "{rejected}"
    );
    let after: String = db
        .query_row("SELECT data FROM runs WHERE id=?1", [&run.id], |r| r.get(0))
        .unwrap();
    assert_eq!(after, data);
}

#[tokio::test]
async fn listener_health_is_per_instance_runtime_state() {
    let (directory, kernel, _) = setup().await;
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    // Two instances of the same plugin report a listener health, one never does.
    for id in ["a", "b"] {
        let mut instance = kernel
            .instances()
            .unwrap()
            .into_iter()
            .find(|i| i.id == id)
            .unwrap();
        instance.config["reportHealth"] = json!(true);
        kernel.save_instance(instance, false).await.unwrap();
    }
    kernel
        .save_instance(
            Instance {
                id: "c".into(),
                plugin_id: "demo".into(),
                name: "Gamma".into(),
                config: json!({"name":"Gamma","token":"secret-c"}),
                enabled: true,
                timeout_seconds: None,
            },
            true,
        )
        .await
        .unwrap();
    kernel
        .save_workflow(health_workflow("health-a", "a"), true)
        .unwrap();
    kernel
        .save_workflow(health_workflow("health-b", "b"), true)
        .unwrap();
    kernel
        .save_workflow(plain_workflow("plain-a", "a"), true)
        .unwrap();

    // Both reporting instances are healthy, the silent one omits the field.
    let states = wait_instance_states(
        &client,
        &[
            ("a", Some("healthy"), "running"),
            ("b", Some("healthy"), "running"),
        ],
    )
    .await;
    assert_eq!(
        health_of(&states, "c"),
        None,
        "an instance that never reported must omit listenerHealth"
    );

    // A degraded listener belongs to a single instance.
    kernel
        .start_run(
            "health-a",
            json!({"healthOp":"degraded","healthTarget":"a"}),
        )
        .await
        .unwrap();
    let states = wait_instance_states(&client, &[("a", Some("degraded"), "running")]).await;
    assert_eq!(
        health_of(&states, "b"),
        Some("healthy"),
        "instances of one plugin are independent"
    );
    assert_eq!(health_of(&states, "c"), None);

    // The listener recovers.
    kernel
        .start_run("health-a", json!({"healthOp":"healthy","healthTarget":"a"}))
        .await
        .unwrap();
    wait_instance_states(&client, &[("a", Some("healthy"), "running")]).await;

    // A dead listener keeps the instance running and its action usable.
    kernel
        .start_run("health-a", json!({"healthOp":"failed","healthTarget":"a"}))
        .await
        .unwrap();
    let states = wait_instance_states(&client, &[("a", Some("failed"), "running")]).await;
    assert_eq!(health_of(&states, "b"), Some("healthy"));
    let run = kernel.start_run("plain-a", json!({})).await.unwrap();
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.steps[0].output["params"]["text"], "still working");

    // Stopping the instance clears its health.
    kernel.toggle_instance("a").await.unwrap();
    let states = wait_instance_states(&client, &[("a", None, "stopped")]).await;
    assert_eq!(health_of(&states, "b"), Some("healthy"));

    // A late report of the stopped instance must neither show up nor pollute
    // the other instances.
    let run = kernel
        .start_run("health-b", json!({"healthOp":"failed","healthTarget":"a"}))
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Completed);
    let states = instance_states(&client).await;
    assert_eq!(
        health_of(&states, "a"),
        None,
        "a late report must not resurrect a stopped instance"
    );
    assert_eq!(
        health_of(&states, "b"),
        Some("healthy"),
        "a late report must not pollute other instances"
    );
    assert_eq!(health_of(&states, "c"), None);
    assert_eq!(status_of(&states, "b"), "running");

    // A restart without a new report must not keep the previous health.
    let mut instance = kernel
        .instances()
        .unwrap()
        .into_iter()
        .find(|i| i.id == "a")
        .unwrap();
    instance.config["reportHealth"] = json!(false);
    kernel.save_instance(instance, false).await.unwrap();
    kernel.toggle_instance("a").await.unwrap();
    let states = wait_instance_states(&client, &[("a", None, "running")]).await;
    assert_eq!(
        health_of(&states, "a"),
        None,
        "a restarted instance must not keep the previous health"
    );

    // A failed start leaves no health behind.
    let mut instance = kernel
        .instances()
        .unwrap()
        .into_iter()
        .find(|i| i.id == "a")
        .unwrap();
    instance.config["name"] = json!("Rejected");
    kernel.save_instance(instance, false).await.unwrap();
    let states = wait_instance_states(&client, &[("a", None, "failed")]).await;
    assert_eq!(health_of(&states, "a"), None);
    let mut instance = kernel
        .instances()
        .unwrap()
        .into_iter()
        .find(|i| i.id == "a")
        .unwrap();
    instance.config["name"] = json!("Alpha");
    kernel.save_instance(instance, false).await.unwrap();
    let states = wait_instance_states(&client, &[("a", None, "running")]).await;
    assert_eq!(health_of(&states, "a"), None);

    // The health is runtime state and is never persisted.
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
        .all(|row| !row.contains("listenerHealth") && !row.contains("healthy")));

    kernel.shutdown().await;
    drop(client);
    drop(kernel);
    let reopened = Kernel::open(directory.path(), plugin_directory(directory.path()))
        .await
        .unwrap();
    let client = TestClient::new(relayd::web::app(reopened.clone()));
    let states = wait_instance_states(&client, &[("b", Some("healthy"), "running")]).await;
    assert_eq!(status_of(&states, "a"), "running");
    assert_eq!(
        health_of(&states, "a"),
        None,
        "listener health must not survive a restart"
    );
}

#[tokio::test]
async fn oversized_action_fails_locally_and_the_plugin_keeps_serving() {
    let (_directory, kernel, _) = setup().await;
    kernel
        .save_workflow(oversized_workflow("huge", "a"), true)
        .unwrap();
    kernel
        .save_workflow(plain_workflow("small", "a"), true)
        .unwrap();
    let run = kernel.start_run("huge", json!({})).await.unwrap();
    // The frame never reaches the child, so the outcome is definitive.
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.steps[0].status, StepStatus::Failed);
    assert!(run.steps[0].error.as_ref().unwrap().contains("frame"));
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Ready);
    // The same plugin process still serves the next action.
    let run = kernel.start_run("small", json!({})).await.unwrap();
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.steps[0].output["params"]["text"], "still working");
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Ready);
}

#[tokio::test]
async fn definitive_stop_error_kills_the_plugin_and_keeps_the_disabled_intent() {
    let (_directory, kernel, _) = setup().await;
    kernel
        .save_instance(
            Instance {
                id: "reject-stop-1".into(),
                plugin_id: "demo".into(),
                name: "Reject stop".into(),
                config: json!({"name":"Reject","token":"synthetic-stop-token"}),
                enabled: true,
                timeout_seconds: None,
            },
            true,
        )
        .await
        .unwrap();
    let toggled = kernel.toggle_instance("reject-stop-1").await.unwrap();
    assert!(!toggled.enabled);
    // A definitive stop error leaves the plugin unusable, so it is invalidated.
    let state = &kernel.plugin_states()[0];
    assert_eq!(state.status, PluginStatus::Failed);
    assert!(state.last_error.clone().unwrap().contains("stop"));
    // The disabled intent survives the failed stop, the other intents are untouched.
    let instances = kernel.instances().unwrap();
    assert!(
        !instances
            .iter()
            .find(|i| i.id == "reject-stop-1")
            .unwrap()
            .enabled
    );
    assert!(instances
        .iter()
        .filter(|i| i.id != "reject-stop-1")
        .all(|i| i.enabled));
}

#[tokio::test]
async fn early_startup_burst_waits_for_the_instance_restored_later() {
    let (directory, kernel, _) = setup().await;
    let mut instance = kernel
        .instances()
        .unwrap()
        .into_iter()
        .find(|i| i.id == "a")
        .unwrap();
    instance.config["startupBurst"] = json!(1);
    kernel.save_instance(instance, false).await.unwrap();
    kernel
        .save_workflow(burst_workflow("burst", "a", "b"), true)
        .unwrap();
    kernel.shutdown().await;
    drop(kernel);
    // On the reopen the burst of "a" is sent while "b" is not started yet.
    let reopened = Kernel::open(directory.path(), plugin_directory(directory.path()))
        .await
        .unwrap();
    let run = wait_terminal_run(&reopened, &wait_run_id(&reopened).await).await;
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.steps[0].output["params"]["text"], "from burst");
    assert_eq!(
        reopened
            .instance_states()
            .unwrap()
            .into_iter()
            .find(|state| state.instance_id == "b")
            .unwrap()
            .status,
        InstanceStatus::Running
    );
}

#[tokio::test]
async fn aborted_run_caller_does_not_cancel_the_running_action() {
    let (_directory, kernel, _) = setup().await;
    kernel
        .save_workflow(delayed_workflow("slow", "a", 800), true)
        .unwrap();
    let caller = tokio::spawn({
        let kernel = kernel.clone();
        async move { kernel.start_run("slow", json!({})).await }
    });
    // The action is running and its log is already persisted.
    let run = wait_run_with_log(&kernel, "fixture delayed execute").await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    // The detached operation keeps the run alive until it completes.
    let run = wait_terminal_run(&kernel, &run.id).await;
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.steps[0].output["params"]["text"], "delayed");
}

/// A plugin that keeps the log sender alive after the action returned must not
/// hold back the reply: the host waits for that reply.
#[tokio::test]
async fn retained_log_sender_does_not_block_the_execute_reply() {
    let (_directory, kernel, _) = setup().await;
    let mut flow = plain_workflow("held", "a");
    flow.steps[0].params = json!({"text":"held","holdLog":true});
    kernel.save_workflow(flow, true).unwrap();
    // The retained sender used to keep the reply back until the 120s RPC
    // timeout, so the action has to answer well inside that.
    let run = tokio::time::timeout(Duration::from_secs(10), kernel.start_run("held", json!({})))
        .await
        .expect("the action did not answer inside the short timeout")
        .unwrap();
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.steps[0].output["params"]["text"], "held");
    // The log the fixture sent before it returned is still readable.
    let run = wait_run_with_log(&kernel, "fixture held log").await;
    assert_eq!(run.status, RunStatus::Completed);
    // The host never had to isolate the plugin.
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Ready);
    // The fixture is shut down even though it still holds the sender.
    kernel.shutdown().await;
    let state = &kernel.plugin_states()[0];
    assert_eq!(state.status, PluginStatus::Stopped);
    assert!(state.last_error.is_none());
}

#[tokio::test]
async fn invalid_config_reports_a_fixed_error_without_the_secret() {
    let (_directory, kernel, _) = setup().await;
    let secret = "synthetic-secret-value";
    kernel
        .save_instance(
            Instance {
                id: "secretive".into(),
                plugin_id: "demo".into(),
                name: "Secretive".into(),
                config: json!({"name":"Secretive","token":secret}),
                enabled: true,
                timeout_seconds: None,
            },
            true,
        )
        .await
        .unwrap();
    let invalid = |value: &str| {
        let mut instance = kernel
            .instances()
            .unwrap()
            .into_iter()
            .find(|i| i.id == "secretive")
            .unwrap();
        instance.config["autoPing"] = json!(value);
        instance
    };
    let error = kernel
        .save_instance(invalid("not-a-boolean"), false)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        !error.contains(secret),
        "the error leaked the secret: {error}"
    );
    assert!(
        !error.contains("not-a-boolean"),
        "the error echoed the rejected config: {error}"
    );
    // The same fixed error is reported for another rejected value.
    let other = kernel
        .save_instance(invalid("still-not-a-boolean"), false)
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(other, error);
    // The rejected config was never stored.
    let stored = kernel
        .instances()
        .unwrap()
        .into_iter()
        .find(|i| i.id == "secretive")
        .unwrap();
    assert!(stored.config["autoPing"].is_null());
}

const INSTALLATIONS: &str = "/api/plugin-installations";
const INSTALL_UPLOAD: &str = "/api/plugin-installations/upload";
const INSTALL_DEMO: &str = "/api/plugin-installations/demo";

fn demo_archive(binary: Option<&std::path::Path>) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut archive = tar::Builder::new(encoder);
    let descriptor = br#"{"id":"demo","protocolVersion":1,"hostVersion":"^0.1","command":"../../target/debug/fixture"}"#;
    let mut header = tar::Header::new_gnu();
    header.set_size(descriptor.len() as u64);
    header.set_mode(0o644);
    archive
        .append_data(
            &mut header,
            "plugins/relay-plugin-demo/plugin.json",
            &descriptor[..],
        )
        .unwrap();
    if let Some(binary) = binary {
        let mut file = std::fs::File::open(binary).unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_size(file.metadata().unwrap().len());
        header.set_mode(0o755);
        archive
            .append_data(&mut header, "target/debug/fixture", &mut file)
            .unwrap();
    }
    archive.into_inner().unwrap().finish().unwrap()
}

#[tokio::test]
async fn plugin_installation_preserves_layout_and_removes_on_restart() {
    use poem::http::StatusCode;

    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("data");
    let root = directory.path().join("plugins");
    let outside = data.join("plugins/demo");
    write_descriptor(
        &outside,
        json!({"id":"demo","protocolVersion":1,"hostVersion":"^0.1","command":fixture_binary(),"args":[]}),
    );

    let kernel = Kernel::open(&data, &root).await.unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    client
        .get(INSTALLATIONS)
        .send()
        .await
        .assert_json(json!([]))
        .await;
    assert!(kernel.plugin_states().is_empty());
    let package = demo_archive(Some(&fixture_binary()));
    let upload = || {
        client
            .post(INSTALL_UPLOAD)
            .header("Content-Type", "application/gzip")
            .body(package.clone())
    };
    let installed = json!({"pluginId":"demo","pendingRemoval":false,"restartRequired":true});
    let response = upload().send().await;
    response.assert_status(StatusCode::CREATED);
    response.assert_json(&installed).await;
    upload().send().await.assert_status(StatusCode::CONFLICT);
    let files = root.join("demo");
    assert!(files
        .join("plugins/relay-plugin-demo/plugin.json")
        .is_file());
    assert!(files.join("target/debug/fixture").is_file());
    assert!(kernel.plugin_states().is_empty());
    client
        .get(INSTALLATIONS)
        .send()
        .await
        .assert_json(json!([installed]))
        .await;
    kernel.shutdown().await;
    drop(client);
    drop(kernel);

    let kernel = Kernel::open(&data, &root).await.unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Ready);
    client
        .get(INSTALLATIONS)
        .send()
        .await
        .assert_json(json!([{"pluginId":"demo","pendingRemoval":false,"restartRequired":false}]))
        .await;

    let instance = Instance {
        id: "package-instance".into(),
        plugin_id: "demo".into(),
        name: "Package instance".into(),
        config: json!({"name":"Package instance","token":"fixture"}),
        enabled: false,
        timeout_seconds: None,
    };
    kernel.save_instance(instance.clone(), true).await.unwrap();
    let remove = || client.delete(INSTALL_DEMO);
    remove().send().await.assert_status(StatusCode::CONFLICT);
    kernel.delete_instance(&instance.id).await.unwrap();
    let response = remove().send().await;
    response.assert_status(StatusCode::OK);
    response
        .assert_json(json!({"pluginId":"demo","pendingRemoval":true,"restartRequired":true}))
        .await;
    assert!(kernel.save_instance(instance, true).await.is_err());
    assert!(files.is_dir());
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Ready);
    assert!(data.join("manifests/demo.json").is_file());
    kernel.shutdown().await;
    drop(client);
    drop(kernel);

    let kernel = Kernel::open(&data, &root).await.unwrap();
    assert!(kernel.plugin_states().is_empty());
    assert!(kernel.plugins().is_empty());
    assert!(!files.exists());
    assert!(!data.join("manifests/demo.json").exists());
    assert!(outside.join("plugin.json").is_file());
    TestClient::new(relayd::web::app(kernel))
        .get(INSTALLATIONS)
        .send()
        .await
        .assert_json(json!([]))
        .await;
}

#[tokio::test]
async fn plugin_installation_rejects_invalid_uploads_and_allows_manual_removal() {
    use poem::http::StatusCode;

    let directory = tempfile::tempdir().unwrap();
    let data = directory.path();
    let root = directory.path().join("plugins");
    let manual = root.join("manual-demo");
    write_descriptor(
        &manual,
        json!({"id":"demo","protocolVersion":1,"hostVersion":"^0.1","command":fixture_binary(),"args":[]}),
    );
    let kernel = Kernel::open(data, &root).await.unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    let listed = json!([{"pluginId":"demo","pendingRemoval":false,"restartRequired":false}]);
    client
        .get(INSTALLATIONS)
        .send()
        .await
        .assert_json(&listed)
        .await;
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Ready);
    let upload = || {
        client
            .post(INSTALL_UPLOAD)
            .header("Content-Type", "application/gzip")
    };
    upload()
        .header("Content-Length", (64 * 1024 * 1024 + 1).to_string())
        .send()
        .await
        .assert_status(StatusCode::PAYLOAD_TOO_LARGE);
    upload()
        .body(demo_archive(None))
        .send()
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    upload()
        .body(demo_archive(Some(&fixture_binary())))
        .send()
        .await
        .assert_status(StatusCode::CONFLICT);
    client
        .delete(INSTALL_UPLOAD)
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND);
    assert!(manual.join("plugin.json").is_file());
    assert!(data.join("manifests/demo.json").is_file());
    let response = client.delete(INSTALL_DEMO).send().await;
    response.assert_status(StatusCode::OK);
    response
        .assert_json(json!({"pluginId":"demo","pendingRemoval":true,"restartRequired":true}))
        .await;
    client
        .get(INSTALLATIONS)
        .send()
        .await
        .assert_json(json!([{"pluginId":"demo","pendingRemoval":true,"restartRequired":true}]))
        .await;
    assert!(manual.is_dir());
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Ready);
    kernel.shutdown().await;
    drop(client);
    drop(kernel);

    let kernel = Kernel::open(data, &root).await.unwrap();
    assert!(kernel.plugin_states().is_empty());
    assert!(kernel.plugins().is_empty());
    assert!(!manual.exists());
    assert!(!data.join("manifests/demo.json").exists());
    let client = TestClient::new(relayd::web::app(kernel));
    client
        .get(INSTALLATIONS)
        .send()
        .await
        .assert_json(json!([]))
        .await;
    client
        .delete(INSTALL_DEMO)
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rerun_failed_step_requires_exact_cursor_and_preserves_history() {
    use poem::http::StatusCode;

    let (_directory, kernel, _) = setup().await;
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    let mut flow = workflow();
    flow.trigger = None;
    flow.steps.truncate(4);
    flow.steps.remove(1); // drop the conditional skip step, keep produce, consume and last
    flow.steps[0].params = json!({"text":"seed","count":1});
    flow.steps[1].params = json!({"message":"from definition"});
    flow.steps[2].execution_mode = ExecutionMode::Auto;
    kernel.save_workflow(flow, true).unwrap();

    let run = kernel.start_run("flow", json!({})).await.unwrap();
    assert_eq!(run.status, RunStatus::WaitingApproval);
    assert_eq!(run.cursor, 1);
    client
        .post(format!(
            "/api/runs/{}/quick-actions/demo.quick_note",
            run.id
        ))
        .body_json(&json!({"instanceId":"a","params":{"note":"seed"}}))
        .send()
        .await
        .assert_status_is_ok();
    client
        .patch(format!("/api/runs/{}/draft", run.id))
        .body_json(&json!({"stepId":"consume","resolvedConfig":{"message":"edited draft"}}))
        .send()
        .await
        .assert_status_is_ok();

    // A disabled instance fails definitively without killing the plugin process.
    kernel.toggle_instance("b").await.unwrap();
    let response = client
        .post(format!("/api/runs/{}/resume", run.id))
        .body_json(&json!({"stepId":"consume","mode":"all"}))
        .send()
        .await;
    response.assert_status_is_ok();
    let failed: Run = response.0.into_body().into_json().await.unwrap();
    assert_eq!(failed.status, RunStatus::Failed);
    assert_eq!(failed.cursor, 1);
    assert!(failed.approve_all);
    assert_eq!(
        failed.resolved_config,
        Some(json!({"message":"edited draft"}))
    );
    assert_eq!(failed.steps[1].status, StepStatus::Failed);
    assert_eq!(failed.quick_actions.len(), 1);
    let old_execution_id = failed.steps[1].execution_id.clone().unwrap();

    let rerun_url = format!("/api/runs/{}/rerun", failed.id);
    for body in [
        json!({}),
        json!({"stepId":"consume","mode":"all"}),
        json!({"stepId":"produce"}),
    ] {
        client
            .post(rerun_url.clone())
            .body_json(&body)
            .send()
            .await
            .assert_status(StatusCode::BAD_REQUEST);
    }

    kernel.toggle_instance("b").await.unwrap();
    let response = client
        .post(rerun_url)
        .body_json(&json!({"stepId":"consume"}))
        .send()
        .await;
    response.assert_status_is_ok();
    let rerun: Run = response.0.into_body().into_json().await.unwrap();
    assert_eq!(rerun.id, failed.id);
    assert_eq!(rerun.status, RunStatus::WaitingApproval);
    assert_eq!(rerun.cursor, 1);
    assert!(!rerun.approve_all);
    assert_eq!(
        rerun.resolved_config,
        Some(json!({"message":"edited draft"}))
    );
    assert_eq!(
        serde_json::to_value(&rerun.workflow).unwrap(),
        serde_json::to_value(&failed.workflow).unwrap()
    );
    assert_eq!(rerun.trigger, failed.trigger);
    assert_eq!(
        serde_json::to_value(&rerun.artifacts).unwrap(),
        serde_json::to_value(&failed.artifacts).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&rerun.quick_actions).unwrap(),
        serde_json::to_value(&failed.quick_actions).unwrap()
    );
    assert!(failed.logs.iter().all(|log| rerun.logs.contains(log)));
    assert_eq!(
        serde_json::to_value(&rerun.steps[0]).unwrap(),
        serde_json::to_value(&failed.steps[0]).unwrap()
    );
    assert_eq!(rerun.steps.len(), 1);

    let response = client
        .post(format!("/api/runs/{}/resume", rerun.id))
        .body_json(&json!({"stepId":"consume","mode":"step"}))
        .send()
        .await;
    response.assert_status_is_ok();
    let completed: Run = response.0.into_body().into_json().await.unwrap();
    assert_eq!(completed.status, RunStatus::Completed);
    assert_eq!(completed.cursor, 3);
    assert_eq!(completed.steps.len(), 3);
    assert_eq!(
        serde_json::to_value(&completed.steps[0]).unwrap(),
        serde_json::to_value(&failed.steps[0]).unwrap()
    );
    assert_eq!(completed.steps[1].status, StepStatus::Completed);
    assert_eq!(completed.steps[1].output, json!({"message":"edited draft"}));
    assert_ne!(
        completed.steps[1].execution_id.as_deref(),
        Some(old_execution_id.as_str())
    );
    assert_eq!(completed.steps[2].id, "last");
    assert_eq!(completed.steps[2].status, StepStatus::Completed);
    assert_eq!(completed.steps[2].output, json!({"message":"last"}));
    assert_eq!(
        serde_json::to_value(&completed.artifacts).unwrap(),
        serde_json::to_value(&failed.artifacts).unwrap()
    );
    assert_eq!(
        completed
            .logs
            .iter()
            .filter(|log| log.contains("demo.produce started"))
            .count(),
        1,
        "an earlier successful step must not be replayed"
    );
    assert_eq!(
        completed
            .logs
            .iter()
            .filter(|log| log.contains("demo.consume started"))
            .count(),
        2,
        "the retried step and the downstream step each run once"
    );
    client
        .post(format!("/api/runs/{}/rerun", completed.id))
        .body_json(&json!({"stepId":"consume"}))
        .send()
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    client
        .post(format!("/api/runs/{}/archive", completed.id))
        .send()
        .await
        .assert_status_is_ok();
    client
        .post(format!("/api/runs/{}/rerun", completed.id))
        .body_json(&json!({"stepId":"consume"}))
        .send()
        .await
        .assert_status(StatusCode::BAD_REQUEST);

    let mut instance = kernel
        .instances()
        .unwrap()
        .into_iter()
        .find(|i| i.id == "a")
        .unwrap();
    instance.timeout_seconds = Some(1);
    kernel.save_instance(instance.clone(), false).await.unwrap();
    kernel
        .save_workflow(delayed_workflow("hanging", "a", 1500), true)
        .unwrap();
    let unknown = kernel.start_run("hanging", json!({})).await.unwrap();
    assert_eq!(unknown.status, RunStatus::Unknown);
    assert_eq!(unknown.steps[0].status, StepStatus::Unknown);
    let unknown_execution_id = unknown.steps[0].execution_id.clone().unwrap();
    let unknown_url = format!("/api/runs/{}/rerun", unknown.id);
    for body in [
        json!({"stepId":"produce"}),
        json!({"stepId":"produce","acknowledgeUnknown":true}),
        json!({"stepId":"produce","acknowledgeUnknown":true,"expectedExecutionId":"stale"}),
        json!({"stepId":"wrong","acknowledgeUnknown":true,"expectedExecutionId":unknown_execution_id}),
    ] {
        client
            .post(unknown_url.clone())
            .body_json(&body)
            .send()
            .await
            .assert_status(StatusCode::BAD_REQUEST);
    }
    // The timeout did not take down the plugin; restoring the default deadline
    // lets the acknowledged rerun finish deterministically.
    instance.timeout_seconds = None;
    kernel.save_instance(instance, false).await.unwrap();
    assert_eq!(kernel.plugin_states()[0].status, PluginStatus::Ready);
    let response = client
        .post(unknown_url)
        .body_json(&json!({
            "stepId":"produce",
            "acknowledgeUnknown":true,
            "expectedExecutionId":unknown_execution_id
        }))
        .send()
        .await;
    response.assert_status_is_ok();
    let retried: Run = response.0.into_body().into_json().await.unwrap();
    assert_eq!(retried.id, unknown.id);
    assert_eq!(retried.status, RunStatus::Completed);
    assert_eq!(
        serde_json::to_value(&retried.workflow).unwrap(),
        serde_json::to_value(&unknown.workflow).unwrap()
    );
    assert_eq!(retried.trigger, unknown.trigger);
    assert!(unknown.logs.iter().all(|log| retried.logs.contains(log)));
    assert_ne!(
        retried.steps[0].execution_id.as_deref(),
        Some(unknown_execution_id.as_str())
    );
    assert_eq!(retried.steps[0].output["params"]["text"], "delayed");
}

#[tokio::test]
async fn runs_are_returned_newest_first_with_created_at() {
    let (_directory, kernel, _) = setup().await;
    let mut flow = workflow();
    flow.trigger = None;
    flow.steps.truncate(1);
    flow.steps[0].params = json!({});
    kernel.save_workflow(flow, true).unwrap();

    let first = kernel.start_run("flow", json!({})).await.unwrap();
    let second = kernel.start_run("flow", json!({})).await.unwrap();
    assert!(first.created_at > 0);
    assert!(second.created_at >= first.created_at);

    // Archiving the earlier run updates its row in place without changing rowid order.
    kernel.archive(&first.id).await.unwrap();

    let runs = kernel.runs().unwrap();
    let ids: Vec<&str> = runs.iter().map(|run| run.id.as_str()).collect();
    assert_eq!(ids, vec![second.id.as_str(), first.id.as_str()]);
}
