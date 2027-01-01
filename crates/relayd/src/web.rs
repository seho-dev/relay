use crate::{
    auth::{
        build_session_cookie, check_csrf, check_ws_origin, clear_session_cookie, extract_bearer,
        extract_client_ip, extract_session_cookie, hash_password, is_https_request,
        time_until_expiry, validate_ui_password, AuthState, VerifiedSession, SESSION_TTL_SECS,
    },
    config::{
        AuthPatch, ConfigView, NetworkPatch, PreparedSettingsPatch, ProxyPatch, SettingsBadRequest,
        SettingsConflict, SettingsDurabilityUnconfirmed, SettingsPatch, WebPatch,
    },
    install_archive::{InvalidPackage, PackageTooLarge, MAX_UPLOAD_BYTES},
    installations::InstallationIssue,
    model::*,
    process::validate_plugin_id,
    proxy::validate_proxy_url,
    Kernel,
};
use futures_util::{Sink, SinkExt, StreamExt};
use poem::{
    get, handler,
    http::{header, Method, StatusCode},
    post,
    web::{
        websocket::{CloseCode, Message, WebSocket, WebSocketStream},
        Data, Json, Path, Query, RequestBody,
    },
    Body, Endpoint, EndpointExt, FromRequest, IntoResponse, Middleware, Request, Response, Route,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Component, Path as FsPath},
    sync::Arc,
    time::Duration,
};

const WS_PING_INTERVAL: Duration = Duration::from_secs(25);
const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const WS_SEND_TIMEOUT: Duration = Duration::from_secs(2);
const LOGIN_BODY_LIMIT: usize = 8 * 1024;
const LOGIN_BODY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
struct AuthMiddleware {
    kernel: Arc<Kernel>,
}

struct AuthEndpoint<E> {
    ep: E,
    kernel: Arc<Kernel>,
}

impl<E: Endpoint> Middleware<E> for AuthMiddleware {
    type Output = AuthEndpoint<E>;

    fn transform(&self, ep: E) -> Self::Output {
        AuthEndpoint {
            ep,
            kernel: self.kernel.clone(),
        }
    }
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn unauthorized_response() -> Response {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(header::WWW_AUTHENTICATE, r#"Bearer realm="relayd""#)
        .header(header::CACHE_CONTROL, "no-store")
        .body("Unauthorized")
}

fn rate_limited_response(retry_after: u64) -> Response {
    Response::builder()
        .status(StatusCode::TOO_MANY_REQUESTS)
        .header(header::RETRY_AFTER, retry_after.to_string())
        .header(header::CACHE_CONTROL, "no-store")
        .body("Too many failed authentication attempts")
}

fn auth_busy_response() -> Response {
    Response::builder()
        .status(StatusCode::TOO_MANY_REQUESTS)
        .header(header::RETRY_AFTER, "1")
        .header(header::CACHE_CONTROL, "no-store")
        .body("Authentication is busy; retry shortly")
}

fn forbidden_response(message: &'static str) -> Response {
    Response::builder()
        .status(StatusCode::FORBIDDEN)
        .header(header::CACHE_CONTROL, "no-store")
        .body(message)
}

fn is_unsafe_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

async fn verify_bearer_credential(
    kernel: &Kernel,
    token: String,
    ip: std::net::IpAddr,
) -> Result<VerifiedSession, Response> {
    if let Some(claims) = kernel.auth.signed_session_claims(&token) {
        let session = VerifiedSession::Session(claims);
        return if kernel.auth.session_is_active(&session) {
            Ok(session)
        } else {
            Err(unauthorized_response())
        };
    }
    if kernel.auth.direct_credential_matches_fast(&token) {
        return Ok(VerifiedSession::Unbound);
    }
    if let Some(retry_after) = kernel.auth.check_rate_limit(ip) {
        return Err(rate_limited_response(retry_after));
    }
    if kernel.auth.uses_password_hash() {
        if verify_access_password(kernel, token).await? {
            kernel.auth.clear_failures(ip);
            return Ok(VerifiedSession::Unbound);
        }
    }
    if let Some(retry_after) = kernel.auth.record_failure(ip) {
        return Err(rate_limited_response(retry_after));
    }
    Err(unauthorized_response())
}

async fn verify_access_password(kernel: &Kernel, value: String) -> Result<bool, Response> {
    match kernel.auth.verify_password(value).await {
        Ok(Some(matched)) => Ok(matched),
        Ok(None) => Err(auth_busy_response()),
        Err(error) => {
            eprintln!("auth verification: {error:#}");
            Err(no_store(StatusCode::INTERNAL_SERVER_ERROR.into_response()))
        }
    }
}

async fn authenticate(kernel: &Kernel, req: &Request) -> Result<VerifiedSession, Response> {
    if !kernel.auth.is_required() {
        return Ok(VerifiedSession::Unbound);
    }
    if let Some(token) = extract_bearer(req) {
        let ip = extract_client_ip(req, kernel.auth.trust_proxy());
        return verify_bearer_credential(kernel, token, ip).await;
    }
    if let Some(cookie) = extract_session_cookie(req) {
        if let Some(session) = kernel.auth.verify_session_token(&cookie) {
            if is_unsafe_method(req.method()) && !check_csrf(req, kernel.auth.trust_proxy()) {
                return Err(forbidden_response("CSRF check failed"));
            }
            return Ok(session);
        }
    }
    Err(unauthorized_response())
}

impl<E: Endpoint> Endpoint for AuthEndpoint<E> {
    type Output = Response;

    async fn call(&self, mut req: Request) -> poem::Result<Self::Output> {
        match authenticate(&self.kernel, &req).await {
            Ok(session) => req.extensions_mut().insert(session),
            Err(response) => return Ok(response),
        };
        let response = self.ep.call(req).await?.into_response();
        Ok(no_store(response))
    }
}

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
    let response = Json(json!({
        "compatible": requirement.matches(&version),
        "version": version.to_string(),
    }))
    .into_response();
    Ok(no_store(response))
}

#[handler]
async fn auth_status(Data(k): Data<&Arc<Kernel>>, req: &Request) -> Response {
    let authenticated = match authenticate(k, req).await {
        Ok(_) => true,
        Err(response) if response.status() == StatusCode::UNAUTHORIZED => false,
        Err(response) => return response,
    };
    no_store(
        Json(json!({
            "authRequired": k.auth.is_required(),
            "authenticated": authenticated,
        }))
        .into_response(),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionRequest {
    password: String,
}

async fn read_session_request(req: &Request, body: Body) -> poem::Result<SessionRequest> {
    if req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .is_some_and(|length| length > LOGIN_BODY_LIMIT as u64)
    {
        return Err(StatusCode::PAYLOAD_TOO_LARGE.into());
    }
    let bytes = tokio::time::timeout(LOGIN_BODY_TIMEOUT, body.into_bytes_limit(LOGIN_BODY_LIMIT))
        .await
        .map_err(|_| poem::Error::from_status(StatusCode::REQUEST_TIMEOUT))??;
    let Json(body) = Json::from_request(req, &mut RequestBody::new(Body::from(bytes))).await?;
    Ok(body)
}

#[handler]
async fn create_session(Data(k): Data<&Arc<Kernel>>, req: &Request, body: Body) -> Response {
    let body = match read_session_request(req, body).await {
        Ok(body) => body,
        Err(error) => return no_store(error.into_response()),
    };
    if !k.auth.is_required() {
        return no_store(
            Json(json!({
                "authRequired": false,
                "authenticated": true,
                "token": null,
                "expiresAt": null,
            }))
            .into_response(),
        );
    }
    let ip = extract_client_ip(req, k.auth.trust_proxy());
    if let Some(retry_after) = k.auth.check_rate_limit(ip) {
        return rate_limited_response(retry_after);
    }
    let matched = match verify_access_password(k, body.password).await {
        Ok(matched) => matched,
        Err(response) => return response,
    };
    if !matched {
        if let Some(retry_after) = k.auth.record_failure(ip) {
            return rate_limited_response(retry_after);
        }
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header(header::CACHE_CONTROL, "no-store")
            .body("Invalid password");
    }
    k.auth.clear_failures(ip);
    let (token, expires_at) = match k.auth.issue_session() {
        Ok(pair) => pair,
        Err(error) => {
            eprintln!("auth session: {error:#}");
            return no_store(StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
    };
    let secure = is_https_request(req, k.auth.trust_proxy());
    let mut response = Json(json!({
        "authRequired": true,
        "authenticated": true,
        "token": token,
        "expiresAt": expires_at,
    }))
    .into_response();
    if let Ok(cookie) =
        header::HeaderValue::from_str(&build_session_cookie(&token, SESSION_TTL_SECS, secure))
    {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    no_store(response)
}

#[handler]
async fn logout_session(Data(k): Data<&Arc<Kernel>>, req: &Request) -> Response {
    if k.auth.is_required() {
        let bearer = extract_bearer(req);
        let cookie = extract_session_cookie(req);
        let bearer_claims = bearer
            .as_deref()
            .and_then(|token| k.auth.signed_session_claims(token));
        if bearer_claims.is_none() && cookie.is_some() && !check_csrf(req, k.auth.trust_proxy()) {
            return forbidden_response("CSRF check failed");
        }
        let claims = bearer_claims.or_else(|| {
            cookie
                .as_deref()
                .and_then(|token| k.auth.signed_session_claims(token))
        });
        if let Some(claims) = claims {
            let writer = k.auth.revocation_write_guard().await;
            let kernel = Arc::clone(k);
            let result =
                tokio::task::spawn_blocking(move || kernel.auth.revoke_session(writer, claims))
                    .await;
            if let Err(error) = result
                .map_err(anyhow::Error::from)
                .and_then(|result| result)
            {
                eprintln!("auth logout: {error:#}");
                return no_store(
                    Response::builder()
                        .status(StatusCode::INTERNAL_SERVER_ERROR)
                        .body("Could not confirm durable sign-out; retry"),
                );
            }
        }
    }
    let secure = is_https_request(req, k.auth.trust_proxy());
    let mut response = Json(json!({ "ok": true })).into_response();
    if let Ok(cookie) = header::HeaderValue::from_str(&clear_session_cookie(secure)) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    no_store(response)
}

#[handler]
async fn issue_ws_ticket(Data(k): Data<&Arc<Kernel>>, req: &Request) -> poem::Result<Json<Value>> {
    let session = req
        .extensions()
        .get::<VerifiedSession>()
        .cloned()
        .ok_or_else(|| poem::Error::from_status(StatusCode::INTERNAL_SERVER_ERROR))?;
    let ticket = k.auth.issue_ws_ticket(session).map_err(|error| {
        poem::Error::from_string(error.to_string(), StatusCode::TOO_MANY_REQUESTS)
    })?;
    Ok(Json(json!({ "ticket": ticket })))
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
    if error.is::<SettingsBadRequest>() {
        return poem::Error::from_string(error.to_string(), StatusCode::BAD_REQUEST);
    }
    if error.is::<SettingsConflict>() {
        return poem::Error::from_string(error.to_string(), StatusCode::CONFLICT);
    }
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
async fn config(Data(k): Data<&Arc<Kernel>>) -> Json<ConfigView> {
    Json(k.config_view())
}

#[handler]
async fn update_config(
    Data(k): Data<&Arc<Kernel>>,
    body: poem::Result<Json<SettingsPatch>>,
) -> poem::Result<Json<ConfigView>> {
    let Json(SettingsPatch::Fields {
        proxy,
        network,
        auth,
        web,
    }) =
        body.map_err(|error| poem::Error::from_string("invalid settings request", error.status()))?;

    if network.is_some() && k.startup.listen_override_requires_auth.is_some() {
        return Err(poem::Error::from_string(
            "network settings are managed by environment variables",
            StatusCode::CONFLICT,
        ));
    }
    if auth.is_some() && k.startup.auth_managed_by_env {
        return Err(poem::Error::from_string(
            "access password is managed by environment variables",
            StatusCode::CONFLICT,
        ));
    }
    if web.is_some() && k.startup.web_enabled_managed_by_env {
        return Err(poem::Error::from_string(
            "web UI setting is managed by environment variables",
            StatusCode::CONFLICT,
        ));
    }

    if let Some(ProxyPatch::Fields {
        url,
        plugins: plugin_updates,
    }) = &proxy
    {
        if url.is_some() && k.startup.proxy_url_managed_by_env {
            return Err(poem::Error::from_string(
                "proxy URL is managed by environment variables",
                StatusCode::CONFLICT,
            ));
        }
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

    let password_hash = match auth {
        None => None,
        Some(AuthPatch::Fields { password: None }) => None,
        Some(AuthPatch::Fields {
            password: Some(None),
        }) => Some(None),
        Some(AuthPatch::Fields {
            password: Some(Some(password)),
        }) => {
            api(validate_ui_password(&password))?;
            let hashed = k
                .auth
                .pbkdf2_work(move || hash_password(&password))
                .await
                .map_err(settings_store_error)?
                .ok_or_else(|| poem::Error::from_response(auth_busy_response()))?
                .map_err(settings_store_error)?;
            Some(Some(hashed))
        }
    };

    if let Some(NetworkPatch::Fields { port: Some(0), .. }) = &network {
        return Err(poem::Error::from_string(
            "port must be between 1 and 65535",
            StatusCode::BAD_REQUEST,
        ));
    }
    if let Some(WebPatch::Fields { .. }) = &web {
        // Validated strictly during deserialization.
    }

    let saved = k
        .settings
        .update(
            PreparedSettingsPatch {
                proxy,
                network,
                password_hash,
                web,
            },
            k.startup.auth_managed_by_env,
            k.startup.listen_override_requires_auth,
        )
        .map_err(settings_store_error)?;
    Ok(Json(k.config_view_for(saved)))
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

#[derive(Deserialize, Default)]
struct WsQuery {
    ticket: Option<String>,
}

#[handler]
async fn ws(
    Data(k): Data<&Arc<Kernel>>,
    req: &Request,
    Query(query): Query<WsQuery>,
    ws: WebSocket,
) -> Response {
    if !check_ws_origin(req, k.auth.trust_proxy()) {
        return forbidden_response("Cross-origin WebSocket rejected");
    }

    let session = if let Some(ticket) = query.ticket.as_deref().filter(|_| k.auth.is_required()) {
        match k.auth.consume_ws_ticket(ticket) {
            Some(session) => session,
            None => return unauthorized_response(),
        }
    } else {
        match authenticate(k, req).await {
            Ok(session) => session,
            Err(response) => return response,
        }
    };

    let Ok(permit) = k.ws_slots.clone().try_acquire_owned() else {
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header(header::CACHE_CONTROL, "no-store")
            .body("Too many WebSocket connections");
    };

    let auth = k.auth.clone();
    let events = k.events.subscribe();
    ws.on_upgrade(move |socket| async move {
        let _permit = permit;
        run_socket(&auth, session, socket, events).await;
    })
    .into_response()
}

async fn wait_for_session_end(auth: &AuthState, session: &VerifiedSession) {
    let VerifiedSession::Session(claims) = session else {
        return std::future::pending().await;
    };
    let mut revocations = auth.subscribe_revocations();
    let expiry = tokio::time::sleep(time_until_expiry(claims.exp));
    tokio::pin!(expiry);
    while auth.session_is_active(session) {
        tokio::select! {
            _ = &mut expiry => break,
            changed = revocations.changed() => {
                if changed.is_err() {
                    break;
                }
            }
        }
    }
}

async fn send_ws(sink: &mut (impl Sink<Message> + Unpin), message: Message) -> bool {
    matches!(
        tokio::time::timeout(WS_SEND_TIMEOUT, sink.send(message)).await,
        Ok(Ok(()))
    )
}

async fn next_ws_event(events: &mut tokio::sync::broadcast::Receiver<Event>) -> Option<Message> {
    use tokio::sync::broadcast::error::RecvError;
    let event = match events.recv().await {
        Ok(event) => event,
        Err(RecvError::Lagged(_)) => {
            // Drop retained history; the unversioned resync is a snapshot hint, not a barrier.
            *events = events.resubscribe();
            Event {
                kind: EventKind::Resync,
                data: Value::Null,
                run_id: None,
                plugin_id: None,
                instance_id: None,
            }
        }
        Err(RecvError::Closed) => return None,
    };
    serde_json::to_string(&event).ok().map(Message::Text)
}

async fn run_socket(
    auth: &AuthState,
    session: VerifiedSession,
    socket: WebSocketStream,
    mut events: tokio::sync::broadcast::Receiver<Event>,
) {
    let (mut sink, mut stream) = socket.split();
    let mut ping_interval = tokio::time::interval_at(
        tokio::time::Instant::now() + WS_PING_INTERVAL,
        WS_PING_INTERVAL,
    );
    let mut last_activity = tokio::time::Instant::now();
    let unauthorized = tokio::select! {
        biased;
        _ = wait_for_session_end(auth, &session) => true,
        _ = async {
            while auth.session_is_active(&session) {
                let outgoing = tokio::select! {
                    event = next_ws_event(&mut events) => event,
                    _ = ping_interval.tick() => {
                        if last_activity.elapsed() > WS_IDLE_TIMEOUT { break; }
                        Some(Message::Ping(Vec::new()))
                    }
                    message = stream.next() => match message {
                        Some(Ok(Message::Ping(data))) => {
                            last_activity = tokio::time::Instant::now();
                            Some(Message::Pong(data))
                        }
                        None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                        Some(Ok(_)) => {
                            last_activity = tokio::time::Instant::now();
                            continue;
                        }
                    }
                };
                let Some(message) = outgoing else { break; };
                if !auth.session_is_active(&session) || !send_ws(&mut sink, message).await {
                    break;
                }
            }
        } => !auth.session_is_active(&session),
    };
    if unauthorized {
        send_ws(
            &mut sink,
            Message::Close(Some((CloseCode::Reserved(4001), "unauthorized".into()))),
        )
        .await;
    }
}

fn cache_control_for(path: &FsPath, direct: bool) -> &'static str {
    let fingerprinted = direct
        && path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.rsplit_once('.'))
            .is_some_and(|(name, hash)| {
                !name.is_empty()
                    && hash.len() == 10
                    && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            });
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "no-cache",
        Some(
            "js" | "mjs" | "css" | "wasm" | "woff" | "woff2" | "svg" | "png" | "jpg" | "jpeg"
            | "webp" | "ico",
        ) if fingerprinted => "public, max-age=31536000, immutable",
        _ => "public, max-age=3600",
    }
}

fn is_safe_relative_path(raw: &str) -> bool {
    if raw.contains('\\') || raw.contains('\0') || raw.starts_with('/') {
        return false;
    }
    FsPath::new(raw)
        .components()
        .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

#[handler]
async fn static_asset(
    Data(k): Data<&Arc<Kernel>>,
    Path(path): Path<String>,
) -> poem::Result<Response> {
    if path == "api" || path.starts_with("api/") || path == "ws" || path.starts_with("ws/") {
        return Err(poem::Error::from_status(StatusCode::NOT_FOUND));
    }
    if !k.startup.web_enabled {
        return Err(poem::Error::from_status(StatusCode::NOT_FOUND));
    }
    let relative = if path.is_empty() { "index.html" } else { &path };
    if !is_safe_relative_path(relative) {
        return Err(poem::Error::from_status(StatusCode::NOT_FOUND));
    }
    let site = k
        .web_ui
        .site()
        .ok_or_else(|| poem::Error::from_status(StatusCode::NOT_FOUND))?;
    let root = tokio::fs::canonicalize(site)
        .await
        .map_err(|_| poem::Error::from_status(StatusCode::NOT_FOUND))?;
    let candidate = root.join(relative);
    let canonical = tokio::fs::canonicalize(&candidate)
        .await
        .map_err(|_| poem::Error::from_status(StatusCode::NOT_FOUND))?;
    if !canonical.starts_with(&root) {
        return Err(poem::Error::from_status(StatusCode::NOT_FOUND));
    }
    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(|_| poem::Error::from_status(StatusCode::NOT_FOUND))?;
    if !metadata.is_file() {
        return Err(poem::Error::from_status(StatusCode::NOT_FOUND));
    }
    let bytes = tokio::fs::read(&canonical)
        .await
        .map_err(|_| poem::Error::from_status(StatusCode::NOT_FOUND))?;
    let content_type = mime_guess::from_path(&canonical)
        .first_or_octet_stream()
        .to_string();
    Ok(Response::builder()
        .content_type(content_type)
        .header(
            header::CACHE_CONTROL,
            cache_control_for(&canonical, candidate == canonical),
        )
        .header("x-content-type-options", "nosniff")
        .header("x-frame-options", "DENY")
        .body(bytes))
}

pub fn app(kernel: Arc<Kernel>) -> impl poem::Endpoint {
    let auth = AuthMiddleware {
        kernel: kernel.clone(),
    };
    Route::new()
        .at("/api/version", get(version))
        .at("/api/auth/status", get(auth_status))
        .at("/api/auth/session", post(create_session))
        .at("/api/auth/logout", post(logout_session))
        .at("/api/ws-ticket", post(issue_ws_ticket).with(auth.clone()))
        .at(
            "/api/config",
            get(config).patch(update_config).with(auth.clone()),
        )
        .at("/api/plugins", get(plugins).with(auth.clone()))
        .at("/api/plugin-states", get(plugin_states).with(auth.clone()))
        .at(
            "/api/plugin-installations",
            get(plugin_installations).with(auth.clone()),
        )
        .at(
            "/api/plugin-installations/:id",
            post(upload_plugin)
                .delete(uninstall_plugin)
                .with(auth.clone()),
        )
        .at(
            "/api/instance-states",
            get(instance_states).with(auth.clone()),
        )
        .at(
            "/api/instances",
            get(instances).post(create_instance).with(auth.clone()),
        )
        .at(
            "/api/instances/:id",
            poem::put(update_instance)
                .delete(delete_instance)
                .with(auth.clone()),
        )
        .at(
            "/api/instances/:id/toggle",
            post(toggle_instance).with(auth.clone()),
        )
        .at(
            "/api/instances/:id/options",
            post(options).with(auth.clone()),
        )
        .at(
            "/api/workflows",
            get(workflows).post(create_workflow).with(auth.clone()),
        )
        .at(
            "/api/workflows/:id",
            poem::put(update_workflow)
                .delete(delete_workflow)
                .with(auth.clone()),
        )
        .at("/api/workflows/:id/run", post(start_run).with(auth.clone()))
        .at("/api/runs", get(runs).with(auth.clone()))
        .at("/api/runs/:id", get(run).with(auth.clone()))
        .at("/api/runs/:id/draft", poem::patch(draft).with(auth.clone()))
        .at("/api/runs/:id/resume", post(resume).with(auth.clone()))
        .at("/api/runs/:id/rerun", post(rerun).with(auth.clone()))
        .at("/api/runs/:id/archive", post(archive).with(auth.clone()))
        .at(
            "/api/runs/:id/quick-actions/:action_id",
            post(quick).with(auth.clone()),
        )
        .at(
            "/api/*path",
            poem::endpoint::make_sync(|_| StatusCode::NOT_FOUND).with(auth),
        )
        .at("/ws", get(ws))
        .at("/*path", get(static_asset))
        .data(kernel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ws_lag_resync_skips_to_live_events() {
        let (sender, mut receiver) = tokio::sync::broadcast::channel(2);
        let log = |n| Event {
            kind: EventKind::Log,
            data: json!(n),
            run_id: None,
            plugin_id: None,
            instance_id: None,
        };
        for n in 1..=3 {
            sender.send(log(n)).unwrap();
        }
        let Message::Text(resync) =
            tokio::time::timeout(Duration::from_secs(1), next_ws_event(&mut receiver))
                .await
                .unwrap()
                .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            serde_json::from_str::<Value>(&resync).unwrap()["kind"],
            "resync"
        );
        sender.send(log(4)).unwrap();
        let Message::Text(live) =
            tokio::time::timeout(Duration::from_secs(1), next_ws_event(&mut receiver))
                .await
                .unwrap()
                .unwrap()
        else {
            panic!()
        };
        assert_eq!(serde_json::from_str::<Value>(&live).unwrap()["data"], 4);
    }

    #[tokio::test(start_paused = true)]
    async fn ws_send_releases_backpressured_socket() {
        let mut sink = Box::pin(futures_util::sink::unfold((), |(), _: Message| {
            std::future::pending::<Result<(), std::io::Error>>()
        }));
        assert!(!send_ws(&mut sink, Message::Ping(Vec::new())).await);
    }

    #[tokio::test]
    async fn websocket_closes_when_ticket_session_expires() {
        use poem::{
            listener::{Acceptor, Listener, TcpListener},
            test::TestClient,
        };
        use tokio_tungstenite::tungstenite::Message as ClientMessage;

        let data = tempfile::tempdir().unwrap();
        let kernel = Kernel::open_with_config(
            data.path(),
            data.path().join("plugins"),
            crate::RuntimeConfig {
                auth_token_override: Some("ws-secret-token".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let acceptor = TcpListener::bind("127.0.0.1:0")
            .into_acceptor()
            .await
            .unwrap();
        let addr = *acceptor.local_addr()[0].as_socket_addr().unwrap();
        let server =
            tokio::spawn(poem::Server::new_with_acceptor(acceptor).run(app(kernel.clone())));
        let client = TestClient::new(app(kernel.clone()));
        let exp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3;
        let (token, _) = kernel.auth.issue_session_until(exp).unwrap();

        let ticket = async {
            let response = client
                .post("/api/ws-ticket")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .send()
                .await;
            response.assert_status_is_ok();
            let value: Value = response.0.into_body().into_json().await.unwrap();
            value["ticket"].as_str().unwrap().to_owned()
        }
        .await;
        let uri = format!("ws://{addr}/ws?ticket={ticket}");
        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(2),
            tokio_tungstenite::connect_async(uri),
        )
        .await
        .unwrap()
        .unwrap();
        let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let ClientMessage::Close(Some(frame)) = message else {
            panic!("expected unauthorized close");
        };
        assert_eq!(u16::from(frame.code), 4001);
        server.abort();
        kernel.shutdown().await;
    }
}
