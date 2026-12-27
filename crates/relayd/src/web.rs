use crate::{
    install_archive::{InvalidPackage, PackageTooLarge, MAX_UPLOAD_BYTES},
    installations::InstallationIssue,
    model::*,
    process::validate_plugin_id,
    proxy::validate_proxy_url,
    settings::{ProxyPatch, Settings, SettingsDurabilityUnconfirmed, SettingsPatch},
    Kernel,
};
use futures_util::{SinkExt, StreamExt};
use poem::{
    get, handler,
    http::{header, StatusCode},
    post,
    web::{
        websocket::{Message, WebSocket},
        Data, Json, Path, Query,
    },
    Body, EndpointExt, IntoResponse, Request, Response, Route,
};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

#[derive(RustEmbed)]
#[folder = "static/"]
struct Assets;

fn api<T>(result: anyhow::Result<T>) -> poem::Result<Json<T>> {
    result
        .map(Json)
        .map_err(|e| poem::Error::from_string(e.to_string(), StatusCode::BAD_REQUEST))
}

#[derive(Deserialize)]
struct VersionQuery {
    requirement: String,
}

#[handler]
async fn version(Query(query): Query<VersionQuery>) -> poem::Result<Response> {
    let requirement = semver::VersionReq::parse(&query.requirement).map_err(|_| {
        poem::Error::from_string("Invalid version requirement", StatusCode::BAD_REQUEST)
    })?;
    let version = semver::Version::parse(env!("CARGO_PKG_VERSION"))
        .expect("Cargo package version must be valid SemVer");
    let mut response = Json(json!({
        "compatible": requirement.matches(&version),
        "version": version.to_string(),
    }))
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

#[handler]
async fn plugins(Data(k): Data<&Arc<Kernel>>) -> Json<Vec<relay_sdk::PluginManifest>> {
    Json(k.plugins())
}
#[handler]
async fn plugin_states(Data(k): Data<&Arc<Kernel>>) -> Json<Vec<PluginState>> {
    Json(k.plugin_states())
}

fn settings_store_error(error: anyhow::Error) -> poem::Error {
    eprintln!("settings: {error:#}");
    if error.is::<SettingsDurabilityUnconfirmed>() {
        return poem::Error::from_string(
            SettingsDurabilityUnconfirmed.to_string(),
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    }
    poem::Error::from_status(StatusCode::INTERNAL_SERVER_ERROR)
}

#[handler]
async fn settings(Data(k): Data<&Arc<Kernel>>) -> Json<Settings> {
    Json(k.settings.snapshot())
}

#[handler]
async fn update_settings(
    Data(k): Data<&Arc<Kernel>>,
    body: poem::Result<Json<SettingsPatch>>,
) -> poem::Result<Json<Settings>> {
    let Json(patch) =
        body.map_err(|error| poem::Error::from_string("invalid settings request", error.status()))?;
    if let SettingsPatch::Fields {
        proxy:
            Some(ProxyPatch::Fields {
                url,
                plugins: plugin_updates,
            }),
    } = &patch
    {
        if let Some(url) = url {
            api(validate_proxy_url(url.as_deref()))?;
        }
        for id in plugin_updates.keys() {
            api(validate_plugin_id(id))?;
        }
        for (id, enabled) in plugin_updates {
            if !k.plugins.contains_key(id)
                && !k.plugin_failures.contains_key(id)
                && !k.installations.contains(id).map_err(settings_store_error)?
                && (*enabled || !k.settings.has_proxy_plugin(id))
            {
                return Err(poem::Error::from_string(
                    "unknown plugin",
                    StatusCode::NOT_FOUND,
                ));
            }
        }
    }
    k.settings
        .update(patch)
        .map(Json)
        .map_err(settings_store_error)
}

fn installation_error(error: anyhow::Error) -> poem::Error {
    let status = match error.downcast_ref::<InstallationIssue>() {
        Some(InstallationIssue::Conflict(_)) => StatusCode::CONFLICT,
        Some(InstallationIssue::NotFound) => StatusCode::NOT_FOUND,
        None if error.is::<InvalidPackage>() => StatusCode::BAD_REQUEST,
        None if error.is::<PackageTooLarge>() => StatusCode::PAYLOAD_TOO_LARGE,
        None => {
            eprintln!("plugin installation: {error:#}");
            return poem::Error::from_status(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    poem::Error::from_string(error.to_string(), status)
}

#[handler]
async fn plugin_installations(
    Data(k): Data<&Arc<Kernel>>,
) -> poem::Result<Json<Vec<PluginInstallation>>> {
    k.plugin_installations()
        .map(Json)
        .map_err(installation_error)
}

#[handler]
async fn upload_plugin(
    Data(k): Data<&Arc<Kernel>>,
    request: &Request,
    Path(segment): Path<String>,
    body: Body,
) -> poem::Result<(StatusCode, Json<PluginInstallation>)> {
    if segment != "upload" {
        return Err(poem::Error::from_status(StatusCode::NOT_FOUND));
    }
    let headers = request.headers();
    if !headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"application/gzip"))
    {
        return Err(poem::Error::from_string(
            "Content-Type must be application/gzip",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ));
    }
    if headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .is_some_and(|length| length > MAX_UPLOAD_BYTES as u64)
    {
        return Err(poem::Error::from_status(StatusCode::PAYLOAD_TOO_LARGE));
    }
    let upload = k.plugin_upload.clone().try_acquire_owned().map_err(|_| {
        poem::Error::from_string(
            "plugin upload already in progress",
            StatusCode::TOO_MANY_REQUESTS,
        )
    })?;
    let bytes = tokio::time::timeout(
        Duration::from_secs(60),
        body.into_bytes_limit(MAX_UPLOAD_BYTES),
    )
    .await
    .map_err(|_| poem::Error::from_status(StatusCode::REQUEST_TIMEOUT))??;
    let installation = k
        .install_plugin(bytes, upload)
        .await
        .map_err(installation_error)?;
    Ok((StatusCode::CREATED, Json(installation)))
}

#[handler]
async fn uninstall_plugin(
    Data(k): Data<&Arc<Kernel>>,
    Path(id): Path<String>,
) -> poem::Result<Json<PluginInstallation>> {
    validate_plugin_id(&id)
        .map_err(|error| poem::Error::from_string(error.to_string(), StatusCode::BAD_REQUEST))?;
    k.uninstall_plugin(id)
        .await
        .map(Json)
        .map_err(installation_error)
}

#[handler]
async fn instance_states(Data(k): Data<&Arc<Kernel>>) -> poem::Result<Json<Vec<InstanceState>>> {
    api(k.instance_states())
}
#[handler]
async fn instances(Data(k): Data<&Arc<Kernel>>) -> poem::Result<Json<Vec<Instance>>> {
    api(k.instances())
}
#[handler]
async fn create_instance(
    Data(k): Data<&Arc<Kernel>>,
    Json(value): Json<Instance>,
) -> poem::Result<Json<Instance>> {
    api(k.save_instance(value, true).await)
}
#[handler]
async fn update_instance(
    Data(k): Data<&Arc<Kernel>>,
    Path(id): Path<String>,
    Json(mut value): Json<Instance>,
) -> poem::Result<Json<Instance>> {
    value.id = id;
    api(k.save_instance(value, false).await)
}
#[handler]
async fn delete_instance(
    Data(k): Data<&Arc<Kernel>>,
    Path(id): Path<String>,
) -> poem::Result<Json<Value>> {
    api(k.delete_instance(&id).await.map(|_| json!({"ok":true})))
}
#[handler]
async fn toggle_instance(
    Data(k): Data<&Arc<Kernel>>,
    Path(id): Path<String>,
) -> poem::Result<Json<Instance>> {
    api(k.toggle_instance(&id).await)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Options {
    source: String,
    form_state: Value,
}
#[handler]
async fn options(
    Data(k): Data<&Arc<Kernel>>,
    Path(id): Path<String>,
    Json(value): Json<Options>,
) -> poem::Result<Json<Vec<relay_sdk::SelectOption>>> {
    api(k.options(&id, &value.source, value.form_state).await)
}
#[handler]
async fn workflows(Data(k): Data<&Arc<Kernel>>) -> poem::Result<Json<Vec<Workflow>>> {
    api(k.workflows())
}
#[handler]
async fn create_workflow(
    Data(k): Data<&Arc<Kernel>>,
    Json(value): Json<Workflow>,
) -> poem::Result<Json<Workflow>> {
    api(k.save_workflow(value, true))
}
#[handler]
async fn update_workflow(
    Data(k): Data<&Arc<Kernel>>,
    Path(id): Path<String>,
    Json(mut value): Json<Workflow>,
) -> poem::Result<Json<Workflow>> {
    value.id = id;
    api(k.save_workflow(value, false))
}
#[handler]
async fn delete_workflow(
    Data(k): Data<&Arc<Kernel>>,
    Path(id): Path<String>,
) -> poem::Result<Json<Value>> {
    api(k.delete_workflow(&id).map(|_| json!({"ok":true})))
}
#[handler]
async fn start_run(
    Data(k): Data<&Arc<Kernel>>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> poem::Result<Json<Run>> {
    api(k.start_run(&id, payload).await)
}
#[handler]
async fn runs(Data(k): Data<&Arc<Kernel>>) -> poem::Result<Json<Vec<Run>>> {
    api(k.runs())
}
#[handler]
async fn run(Data(k): Data<&Arc<Kernel>>, Path(id): Path<String>) -> poem::Result<Json<Run>> {
    api(k.run(&id))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Draft {
    step_id: String,
    resolved_config: Value,
}
#[handler]
async fn draft(
    Data(k): Data<&Arc<Kernel>>,
    Path(id): Path<String>,
    Json(value): Json<Draft>,
) -> poem::Result<Json<Run>> {
    api(k.draft(&id, &value.step_id, value.resolved_config).await)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Resume {
    step_id: String,
    mode: String,
}
#[handler]
async fn resume(
    Data(k): Data<&Arc<Kernel>>,
    Path(id): Path<String>,
    Json(value): Json<Resume>,
) -> poem::Result<Json<Run>> {
    api(k.resume(&id, &value.step_id, &value.mode).await)
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Rerun {
    Step {
        #[serde(rename = "stepId")]
        step_id: String,
        #[serde(rename = "acknowledgeUnknown", default)]
        acknowledge_unknown: bool,
        #[serde(rename = "expectedExecutionId")]
        expected_execution_id: Option<String>,
    },
}
#[handler]
async fn rerun(
    Data(k): Data<&Arc<Kernel>>,
    Path(id): Path<String>,
    Json(Rerun::Step {
        step_id,
        acknowledge_unknown,
        expected_execution_id,
    }): Json<Rerun>,
) -> poem::Result<Json<Run>> {
    api(k
        .rerun(&id, &step_id, acknowledge_unknown, expected_execution_id)
        .await)
}
#[handler]
async fn archive(Data(k): Data<&Arc<Kernel>>, Path(id): Path<String>) -> poem::Result<Json<Run>> {
    api(k.archive(&id).await)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Quick {
    instance_id: String,
    params: Value,
}
#[handler]
async fn quick(
    Data(k): Data<&Arc<Kernel>>,
    Path((id, action_id)): Path<(String, String)>,
    Json(value): Json<Quick>,
) -> poem::Result<Json<Run>> {
    api(k
        .quick_action(&id, &value.instance_id, &action_id, value.params)
        .await)
}
#[handler]
async fn ws(Data(k): Data<&Arc<Kernel>>, ws: WebSocket) -> impl IntoResponse {
    let mut events = k.events.subscribe();
    ws.on_upgrade(move |socket| async move {
        let (mut sink, mut stream) = socket.split();
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Ok(event) => {
                        let Ok(data) = serde_json::to_string(&event) else { break; };
                        if sink.send(Message::Text(data)).await.is_err() { break; }
                    }
                    Err(_) => break,
                },
                message = stream.next() => match message {
                    Some(Ok(Message::Ping(data))) => { if sink.send(Message::Pong(data)).await.is_err() { break; } }
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    _ => {},
                }
            }
        }
    })
}
fn asset(path: &str) -> poem::Result<Response> {
    let file = Assets::get(path).ok_or_else(|| poem::Error::from_status(StatusCode::NOT_FOUND))?;
    Ok(Response::builder()
        .content_type(mime_guess::from_path(path).first_or_octet_stream().as_ref())
        .body(file.data.into_owned()))
}

#[handler]
async fn static_asset(Path(path): Path<String>) -> poem::Result<Response> {
    if path == "api" || path.starts_with("api/") || path == "ws" || path.starts_with("ws/") {
        return Err(poem::Error::from_status(StatusCode::NOT_FOUND));
    }
    asset(if path.is_empty() { "index.html" } else { &path })
}

pub fn app(kernel: Arc<Kernel>) -> impl poem::Endpoint {
    Route::new()
        .at("/api/version", get(version))
        .at("/api/settings", get(settings).patch(update_settings))
        .at("/api/plugins", get(plugins))
        .at("/api/plugin-states", get(plugin_states))
        .at("/api/plugin-installations", get(plugin_installations))
        .at(
            "/api/plugin-installations/:id",
            post(upload_plugin).delete(uninstall_plugin),
        )
        .at("/api/instance-states", get(instance_states))
        .at("/api/instances", get(instances).post(create_instance))
        .at(
            "/api/instances/:id",
            poem::put(update_instance).delete(delete_instance),
        )
        .at("/api/instances/:id/toggle", post(toggle_instance))
        .at("/api/instances/:id/options", post(options))
        .at("/api/workflows", get(workflows).post(create_workflow))
        .at(
            "/api/workflows/:id",
            poem::put(update_workflow).delete(delete_workflow),
        )
        .at("/api/workflows/:id/run", post(start_run))
        .at("/api/runs", get(runs))
        .at("/api/runs/:id", get(run))
        .at("/api/runs/:id/draft", poem::patch(draft))
        .at("/api/runs/:id/resume", post(resume))
        .at("/api/runs/:id/rerun", post(rerun))
        .at("/api/runs/:id/archive", post(archive))
        .at("/api/runs/:id/quick-actions/:action_id", post(quick))
        .at(
            "/api/*path",
            poem::endpoint::make_sync(|_| StatusCode::NOT_FOUND),
        )
        .at("/ws", get(ws))
        .at("/*path", get(static_asset))
        .data(kernel)
}
