use crate::api::{bounded, id_field, Api, BODY_LIMIT, DEADLINE};
use anyhow::{anyhow, bail, ensure, Result};
use futures_util::{SinkExt, StreamExt};
use relay_sdk::{ListenerHealth, TriggerEmitter, TriggerEvent};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::time::{sleep, timeout, Instant};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
};

pub(super) async fn worker(api: Arc<Api>, instance_id: String, emitter: TriggerEmitter) {
    let mut backoff = 1;
    let mut health = None;
    if report_health(
        &emitter,
        &instance_id,
        &mut health,
        ListenerHealth::Starting,
    )
    .await
    .is_err()
    {
        return;
    }
    loop {
        let started = Instant::now();
        let _ = websocket(&api, &instance_id, &emitter, &mut health).await;
        if api.renewal_failed().await {
            let _ =
                report_health(&emitter, &instance_id, &mut health, ListenerHealth::Failed).await;
            break;
        }
        if report_health(
            &emitter,
            &instance_id,
            &mut health,
            ListenerHealth::Degraded,
        )
        .await
        .is_err()
        {
            break;
        }
        if started.elapsed() >= Duration::from_secs(60) {
            backoff = 1;
        }
        sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(60);
        // Only a definitive REST 401 may initiate password renewal.
        let _ = timeout(DEADLINE, api.get("users/me")).await;
        if api.renewal_failed().await {
            let _ =
                report_health(&emitter, &instance_id, &mut health, ListenerHealth::Failed).await;
            break;
        }
    }
}

async fn report_health(
    emitter: &TriggerEmitter,
    instance_id: &str,
    current: &mut Option<ListenerHealth>,
    next: ListenerHealth,
) -> Result<()> {
    if *current != Some(next) {
        emitter.report_health(instance_id, next).await?;
        *current = Some(next);
        eprintln!(
            "Mattermost listener: {}",
            match next {
                ListenerHealth::Starting => "connecting",
                ListenerHealth::Healthy => "authenticated",
                ListenerHealth::Degraded => "connection unavailable; reconnecting",
                ListenerHealth::Failed => "session renewal failed; restart required",
            }
        );
    }
    Ok(())
}

async fn websocket(
    api: &Api,
    instance_id: &str,
    emitter: &TriggerEmitter,
    health: &mut Option<ListenerHealth>,
) -> Result<()> {
    let mut url = api.url("websocket");
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|_| anyhow!("invalid WebSocket scheme"))?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(BODY_LIMIT))
        .max_frame_size(Some(BODY_LIMIT));
    let (mut socket, _) = timeout(
        DEADLINE,
        connect_async_with_config(url.as_str(), Some(config), false),
    )
    .await
    .map_err(|_| anyhow!("Mattermost WebSocket connection timed out"))?
    .map_err(|_| anyhow!("Mattermost WebSocket connection failed"))?;
    let (token, user_id) = api.identity().await;
    timeout(DEADLINE, async {
        socket
            .send(Message::Text(
                json!({"seq":1,"action":"authentication_challenge","data":{"token":token}})
                    .to_string()
                    .into(),
            ))
            .await?;
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    let value: Value = serde_json::from_str(&text)?;
                    if value["seq_reply"] == 1 {
                        ensure!(
                            value["status"] == "OK",
                            "Mattermost WebSocket authentication rejected"
                        );
                        break;
                    }
                }
                Some(Ok(Message::Ping(data))) => socket.send(Message::Pong(data)).await?,
                Some(Ok(Message::Close(_))) | None => bail!("Mattermost WebSocket closed"),
                Some(Err(_)) => bail!("Mattermost WebSocket read failed"),
                _ => {}
            }
        }
        anyhow::Ok(())
    })
    .await
    .map_err(|_| anyhow!("Mattermost WebSocket authentication timed out"))??;
    report_health(emitter, instance_id, health, ListenerHealth::Healthy).await?;
    let mut heartbeat = tokio::time::interval(Duration::from_secs(20));
    heartbeat.tick().await;
    let mut last_seen = Instant::now();
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                ensure!(!api.renewal_failed().await, "Mattermost session renewal failed");
                ensure!(last_seen.elapsed() < Duration::from_secs(60), "Mattermost WebSocket heartbeat timed out");
                timeout(DEADLINE, socket.send(Message::Ping(Vec::new().into()))).await
                    .map_err(|_| anyhow!("Mattermost WebSocket write timed out"))??;
            }
            message = socket.next() => {
                last_seen = Instant::now();
                match message {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(value) = serde_json::from_str::<Value>(&text) {
                            if let Ok(Some((trigger_id, payload))) = timeout(DEADLINE, event_payload(api, &user_id, &value)).await.unwrap_or_else(|_| Err(anyhow!("event timed out"))) {
                                if bounded(&payload).is_ok() {
                                    emitter.emit(TriggerEvent { instance_id:instance_id.into(), trigger_id:trigger_id.into(), payload }).await?;
                                }
                            }
                            ensure!(!api.renewal_failed().await, "Mattermost session renewal failed");
                            ensure!(api.identity().await.0 == token, "Mattermost session renewed; reconnect WebSocket");
                        }
                    }
                    Some(Ok(Message::Ping(data))) => {
                        timeout(DEADLINE, socket.send(Message::Pong(data))).await
                            .map_err(|_| anyhow!("Mattermost WebSocket write timed out"))??;
                    }
                    Some(Ok(Message::Close(_))) | None => bail!("Mattermost WebSocket closed"),
                    Some(Err(_)) => bail!("Mattermost WebSocket read failed"),
                    _ => {}
                }
            }
        }
    }
}

fn nested(value: &Value, field: &str) -> Result<Value> {
    serde_json::from_str(
        value["data"][field]
            .as_str()
            .ok_or_else(|| anyhow!("missing event data"))?,
    )
    .map_err(|_| anyhow!("invalid event data"))
}

pub(super) async fn event_payload(
    api: &Api,
    own_id: &str,
    event: &Value,
) -> Result<Option<(&'static str, Value)>> {
    match event["event"].as_str() {
        Some("posted") => {
            if event["data"].get("mentions").is_none() {
                return Ok(None);
            }
            let post = nested(event, "post")?;
            let mentions = nested(event, "mentions")?;
            if id_field(&post, "user_id")? == own_id
                || !mentions
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(own_id)))
            {
                return Ok(None);
            }
            Ok(Some((
                "mattermost.mentioned",
                post_payload(&post, json!({"post":post}))?,
            )))
        }
        Some("reaction_added") => {
            let reaction = nested(event, "reaction")?;
            let actor = id_field(&reaction, "user_id")?;
            if actor == own_id {
                return Ok(None);
            }
            let post_id = id_field(&reaction, "post_id")?;
            let post = api.get(&format!("posts/{post_id}")).await?;
            if id_field(&post, "user_id")? != own_id {
                return Ok(None);
            }
            ensure!(id_field(&post, "id")? == post_id, "reaction post mismatch");
            Ok(Some((
                "mattermost.reaction_added",
                post_payload(
                    &post,
                    json!({"post":post,"reaction":reaction,"actorUserId":actor}),
                )?,
            )))
        }
        _ => Ok(None),
    }
}

fn post_payload(post: &Value, mut payload: Value) -> Result<Value> {
    payload["postId"] = json!(id_field(post, "id")?);
    payload["channelId"] = json!(id_field(post, "channel_id")?);
    payload["userId"] = json!(id_field(post, "user_id")?);
    let root = post["root_id"]
        .as_str()
        .ok_or_else(|| anyhow!("missing root_id"))?;
    if !root.is_empty() {
        id_field(post, "root_id")?;
    }
    payload["rootId"] = json!(root);
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn listener_health_transitions_and_recovery() {
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        let emitter = TriggerEmitter::new(tx);
        let mut health = None;
        for next in [
            ListenerHealth::Starting,
            ListenerHealth::Healthy,
            ListenerHealth::Degraded,
            ListenerHealth::Degraded,
            ListenerHealth::Healthy,
            ListenerHealth::Failed,
        ] {
            report_health(&emitter, "one", &mut health, next)
                .await
                .unwrap();
            assert_eq!(health, Some(next));
        }
    }
}
