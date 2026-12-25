use super::{valid_model_id, Tool};
use agent_client_protocol::{
    schema::ProtocolVersion,
    v1::{
        schema::{
            ContentBlock, InitializeRequest, InitializeResponse, NewSessionRequest,
            PermissionOptionKind, PromptRequest, RequestPermissionOutcome,
            RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
            SessionConfigId, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
            SessionConfigSelect, SessionConfigSelectOption, SessionConfigSelectOptions, SessionId,
            SessionNotification, SessionOptionsRequest, SessionUpdate,
            SetSessionConfigOptionRequest, StopReason,
        },
        ConnectionTo, Dispatch,
    },
    Agent, ByteStreams, Client,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use relay_sdk::UncertainExecution;
use std::{
    future::Future,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{timeout_at, Instant},
};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

const MAX_TEXT: usize = 64 * 1024;
const MAX_STDOUT: u64 = 4 * 1024 * 1024;
const HOST_HEADROOM: Duration = Duration::from_millis(250);
const CLEANUP_BUDGET: Duration = Duration::from_millis(250);
const EXIT_GRACE: Duration = Duration::from_millis(100);

pub(super) struct Model {
    pub id: String,
    pub name: String,
}

pub(super) struct Reply {
    pub text: String,
    pub model: Option<String>,
    pub stop_reason: StopReason,
}

struct Catalog {
    config_id: SessionConfigId,
    current: String,
    models: Vec<Model>,
}

fn model_option(
    options: &[SessionConfigOption],
) -> Option<(&SessionConfigId, &SessionConfigSelect)> {
    options
        .iter()
        .filter_map(|option| {
            let SessionConfigKind::Select(select) = &option.kind else {
                return None;
            };
            let categorized = option.category == Some(SessionConfigOptionCategory::Model);
            (categorized || option.id.0.as_ref() == "model").then_some((
                categorized,
                &option.id,
                select,
            ))
        })
        .min_by_key(|(categorized, _, _)| !categorized)
        .map(|(_, id, select)| (id, select))
}

fn catalog(options: &[SessionConfigOption]) -> Result<Option<Catalog>> {
    let Some((id, select)) = model_option(options) else {
        return Ok(None);
    };
    let into_model = |entry: &SessionConfigSelectOption| Model {
        id: entry.value.to_string(),
        name: entry.name.clone(),
    };
    let models: Vec<_> = match &select.options {
        SessionConfigSelectOptions::Ungrouped(options) => options.iter().map(into_model).collect(),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| &group.options)
            .map(into_model)
            .collect(),
        _ => bail!("unsupported ACP model select options"),
    };
    let current = select.current_value.to_string();
    ensure!(
        valid_model_id(&current) && models.iter().all(|model| valid_model_id(&model.id)),
        "ACP agent reported an invalid model ID"
    );
    Ok(Some(Catalog {
        config_id: id.clone(),
        current,
        models,
    }))
}

struct Turn {
    session: SessionId,
    model: Option<String>,
    text: String,
    overflow: bool,
    invalid_model: bool,
    responded: bool,
}

impl Turn {
    fn update(&mut self, notification: SessionNotification) {
        if self.responded || notification.session_id != self.session {
            return;
        }
        match notification.update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                if let ContentBlock::Text(text) = chunk.content {
                    self.overflow |= self.text.len() + text.text.len() > MAX_TEXT;
                    if !self.overflow {
                        self.text.push_str(&text.text);
                    }
                }
            }
            SessionUpdate::ConfigOptionUpdate(update) => {
                if let Some((_, select)) = model_option(&update.config_options) {
                    let model = select.current_value.0.as_ref();
                    self.invalid_model |= !valid_model_id(model);
                    if !self.invalid_model {
                        self.model = Some(model.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
}

type TurnState = Arc<Mutex<Option<Turn>>>;

pub(super) async fn models(
    tool: &Tool,
    command: Command,
    budget: Duration,
    workspace: Option<&str>,
) -> Result<Vec<Model>> {
    run_agent(
        tool,
        command,
        budget,
        workspace,
        |connection, cwd, _| async move {
            let init = initialize(&connection).await?;
            let catalog = if init
                .agent_capabilities
                .session_capabilities
                .options
                .is_some()
            {
                let response = connection
                    .send_request(SessionOptionsRequest::new(cwd).meta(tool.session_meta()))
                    .block_task()
                    .await
                    .map_err(|error| agent_error("list models", error))?;
                catalog(response.config_options.as_deref().unwrap_or_default())?
            } else {
                open_session(
                    &connection,
                    NewSessionRequest::new(cwd).meta(tool.session_meta()),
                )
                .await?
                .1
            };
            Ok(catalog.map_or_else(Vec::new, |catalog| catalog.models))
        },
    )
    .await
}

pub(super) async fn prompt(
    tool: &Tool,
    command: Command,
    budget: Duration,
    workspace: Option<&str>,
    model: Option<&str>,
    text: &str,
) -> Result<Reply> {
    run_agent(
        tool,
        command,
        budget,
        workspace,
        |connection, cwd, state| async move {
            initialize(&connection).await?;
            let (session, catalog) = open_session(
                &connection,
                NewSessionRequest::new(cwd).meta(tool.session_meta()),
            )
            .await?;
            let selected = select_model(&connection, &session, catalog, model).await?;
            *state.lock().unwrap() = Some(Turn {
                session: session.clone(),
                model: selected,
                text: String::new(),
                overflow: false,
                invalid_model: false,
                responded: false,
            });
            let response = connection
                .send_request(PromptRequest::new(session, vec![text.into()]))
                .block_task()
                .await;
            let turn = state.lock().unwrap().take().unwrap();
            let response = response.map_err(|error| {
                if !turn.responded
                    || agent_client_protocol::is_incoming_transport_closed(&error)
                    || agent_client_protocol::is_connection_terminated(&error)
                {
                    unknown(
                        "ACP connection lost or returned an invalid response after sending prompt",
                    )
                } else {
                    agent_error("prompt", error)
                }
            })?;
            ensure!(
                response.stop_reason == StopReason::EndTurn,
                "ACP prompt did not complete ({:?})",
                response.stop_reason
            );
            ensure!(!turn.overflow, "ACP response exceeds the 64 KiB text limit");
            ensure!(
                !turn.invalid_model,
                "ACP agent reported an invalid model ID"
            );
            ensure!(
                model.is_none() || model == turn.model.as_deref(),
                "ACP agent changed the selected model during the prompt"
            );
            Ok(Reply {
                text: turn.text,
                model: turn.model,
                stop_reason: response.stop_reason,
            })
        },
    )
    .await
}

async fn select_model(
    connection: &ConnectionTo<Agent>,
    session: &SessionId,
    catalog: Option<Catalog>,
    model: Option<&str>,
) -> Result<Option<String>> {
    let Some(model) = model else {
        return Ok(catalog.map(|catalog| catalog.current));
    };
    let catalog = catalog.context("ACP agent does not expose a model catalog")?;
    ensure!(
        catalog.models.iter().any(|entry| entry.id == model),
        "requested model is not in the ACP agent's catalog"
    );
    let id = catalog.config_id;
    let response = connection
        .send_request(SetSessionConfigOptionRequest::new(
            session.clone(),
            id.clone(),
            model,
        ))
        .block_task()
        .await
        .map_err(|error| agent_error("set model", error))?;
    let confirmed = response
        .config_options
        .into_iter()
        .find_map(|option| match option.kind {
            SessionConfigKind::Select(select) if option.id == id => {
                Some(select.current_value.to_string())
            }
            _ => None,
        })
        .context("ACP agent did not confirm the requested model")?;
    ensure!(confirmed == model, "ACP agent returned a different model");
    Ok(Some(confirmed))
}

async fn run_agent<T, F: Future<Output = Result<T>>>(
    tool: &Tool,
    mut command: Command,
    budget: Duration,
    workspace: Option<&str>,
    run: impl FnOnce(ConnectionTo<Agent>, PathBuf, TurnState) -> F,
) -> Result<T> {
    let started = Instant::now();
    let budget = budget.saturating_sub(HOST_HEADROOM);
    let deadline = started.checked_add(budget).context("invalid ACP timeout")?;
    let temp = tempfile::tempdir().context("create ACP working directory")?;
    let process_dir = std::path::absolute(temp.path()).context("resolve ACP working directory")?;
    tool.configure_adapter(&mut command, workspace);
    let mut child = command
        .current_dir(&process_dir)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("start ACP agent")?;
    let stdin = child.stdin.take().unwrap().compat_write();
    let stdout = child.stdout.take().unwrap().take(MAX_STDOUT).compat();
    let cwd = workspace.map_or(process_dir, PathBuf::from);
    let state = TurnState::default();
    let mut result = None;
    let connection = Client
        .v1()
        .on_receive_request(
            async |request: RequestPermissionRequest, responder, _| {
                let outcome = [
                    PermissionOptionKind::RejectOnce,
                    PermissionOptionKind::RejectAlways,
                ]
                .iter()
                .find_map(|kind| request.options.iter().find(|option| option.kind == *kind))
                .map_or(RequestPermissionOutcome::Cancelled, |option| {
                    RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                        option.option_id.clone(),
                    ))
                });
                responder.respond(RequestPermissionResponse::new(outcome))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_dispatch(
            {
                let state = state.clone();
                async move |message: Dispatch<PromptRequest, SessionNotification>, _| match message
                {
                    Dispatch::Notification(notification) => {
                        if let Some(turn) = state.lock().unwrap().as_mut() {
                            turn.update(notification);
                        }
                        Ok(())
                    }
                    Dispatch::Response(response, router) => {
                        // Freeze the turn before releasing ordered dispatch to later updates.
                        if let Some(turn) = state.lock().unwrap().as_mut() {
                            turn.responded = true;
                        }
                        router.route_with_result(response)
                    }
                    Dispatch::Request(_, responder) => responder
                        .respond_with_error(agent_client_protocol::Error::method_not_found()),
                }
            },
            agent_client_protocol::on_receive_dispatch!(),
        )
        .connect_with(ByteStreams::new(stdin, stdout), async |connection| {
            result = Some(run(connection, cwd, state.clone()).await);
            Ok(())
        });
    let exchange = timeout_at(started + budget.saturating_sub(CLEANUP_BUDGET), connection).await;
    if !matches!(
        timeout_at((Instant::now() + EXIT_GRACE).min(deadline), child.wait()).await,
        Ok(Ok(_))
    ) {
        let _ = child.start_kill();
        let _ = timeout_at(deadline, child.wait()).await;
    }

    if let Some(result) = result {
        return result;
    }
    let prompt_sent = state.lock().unwrap().is_some();
    match (exchange, prompt_sent) {
        (Err(_), true) => Err(unknown("ACP prompt timed out after sending")),
        (Err(_), false) => bail!("ACP agent setup timed out"),
        (_, true) => Err(unknown("ACP connection failed after sending prompt")),
        (_, false) => bail!("ACP connection failed during setup"),
    }
}

async fn initialize(connection: &ConnectionTo<Agent>) -> Result<InitializeResponse> {
    let init = connection
        .send_request(InitializeRequest::new(ProtocolVersion::V1))
        .block_task()
        .await
        .map_err(|error| agent_error("initialize", error))?;
    ensure!(
        init.protocol_version == ProtocolVersion::V1,
        "unsupported ACP protocol version"
    );
    Ok(init)
}

async fn open_session(
    connection: &ConnectionTo<Agent>,
    request: NewSessionRequest,
) -> Result<(SessionId, Option<Catalog>)> {
    let session = connection
        .send_request(request)
        .block_task()
        .await
        .map_err(|error| agent_error("new session", error))?;
    let catalog = catalog(session.config_options.as_deref().unwrap_or_default())?;
    Ok((session.session_id, catalog))
}

fn agent_error(stage: &str, error: agent_client_protocol::Error) -> anyhow::Error {
    anyhow!(
        "ACP {stage} failed (code {}: {})",
        error.code.value(),
        error.code
    )
}

fn unknown(message: &str) -> anyhow::Error {
    UncertainExecution(message.to_owned()).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::SessionConfigSelectGroup;

    #[test]
    fn prefers_categorized_grouped_select_to_model_id() {
        let catalog = catalog(&[
            SessionConfigOption::select(
                "model",
                "Other",
                "other",
                Vec::<SessionConfigSelectOption>::new(),
            ),
            SessionConfigOption::select(
                "engine",
                "Model",
                "grouped",
                vec![SessionConfigSelectGroup::new(
                    "group",
                    "Group",
                    vec![SessionConfigSelectOption::new("grouped", "Grouped")],
                )],
            )
            .category(SessionConfigOptionCategory::Model),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(catalog.config_id.0.as_ref(), "engine");
        assert_eq!(catalog.current, "grouped");
        assert_eq!(catalog.models[0].id, "grouped");
    }
}
