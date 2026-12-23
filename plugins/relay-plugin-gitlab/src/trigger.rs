use crate::api::{self, Api, RateLimit};
use anyhow::Result;
use relay_sdk::{ListenerHealth, TriggerEmitter, TriggerEvent};
use serde_json::{json, Value};
use std::{
    collections::{HashSet, VecDeque},
    time::Duration,
};

const OVERLAP_SCANS: usize = 3;
const MAX_SEEN: usize = 5000;

#[derive(Default)]
struct Seen {
    ids: HashSet<u64>,
    initialized: bool,
    baseline: u64,
    floors: VecDeque<u64>,
}
impl Seen {
    fn floor(&self) -> Option<u64> {
        self.initialized
            .then(|| self.floors.front().copied().unwrap_or(self.baseline))
    }

    fn update(&mut self, todos: Vec<Value>, user: u64) -> Result<Vec<(&'static str, Value)>> {
        let ids: HashSet<_> = todos
            .iter()
            .map(|t| api::positive(t, "id"))
            .collect::<Result<_>>()?;
        let high = ids
            .iter()
            .copied()
            .max()
            .unwrap_or(self.baseline)
            .max(self.floors.back().copied().unwrap_or(0));
        if !self.initialized {
            self.baseline = high;
        }
        let floor = self.floor().unwrap_or(high);
        let events = todos
            .iter()
            .filter(|t| {
                self.initialized
                    && t["id"].as_u64().unwrap() > floor
                    && !self.ids.contains(&t["id"].as_u64().unwrap())
            })
            .filter_map(|todo| {
                let author = api::positive(&todo["author"], "id").ok()?;
                if author == user || todo["target_type"] != "Issue" {
                    return None;
                }
                let trigger = match todo["action_name"].as_str()? {
                    "mentioned" | "directly_addressed" => "gitlab.mentioned",
                    "assigned" => "gitlab.assigned",
                    _ => return None,
                };
                Some((
                    trigger,
                    json!({
                        "todoId":todo["id"], "projectId":api::positive(&todo["project"],"id").ok()?,
                        "issueIid":api::positive(&todo["target"],"iid").ok()?,
                        "issueId":api::positive(&todo["target"],"id").ok()?,
                        "authorId":author, "action":todo["action_name"].as_str()?
                    }),
                ))
            })
            .collect();
        self.ids.extend(ids);
        self.floors.push_back(high);
        if self.floors.len() > OVERLAP_SCANS {
            self.floors.pop_front();
        }
        let floor = self.floors.front().copied().unwrap();
        self.ids.retain(|id| *id > floor);
        self.initialized = true;
        Ok(events)
    }
}

pub(super) async fn poll(
    api: Api,
    user: u64,
    instance_id: String,
    emitter: TriggerEmitter,
    interval: Duration,
) {
    let mut seen = Seen::default();
    let mut backoff = interval;
    let mut health = ListenerHealth::Starting;
    if emitter.report_health(&instance_id, health).await.is_err() {
        return;
    }
    loop {
        let result = tokio::time::timeout(Duration::from_secs(120), api.todos(seen.floor())).await;
        let (delay, next_health) = match result {
            Ok(Ok((todos, truncated))) => {
                let events = match seen.update(todos, user) {
                    Ok(events) => events,
                    Err(_) => {
                        eprintln!("GitLab polling failed: invalid To-Do IDs");
                        if health != ListenerHealth::Degraded {
                            if emitter
                                .report_health(&instance_id, ListenerHealth::Degraded)
                                .await
                                .is_err()
                            {
                                return;
                            }
                            health = ListenerHealth::Degraded;
                        }
                        tokio::time::sleep(interval).await;
                        continue;
                    }
                };
                let overflow = seen.ids.len() > MAX_SEEN;
                if overflow || truncated {
                    // Drop the overlap after an oversized burst, then resume from this scan's head.
                    let high = *seen.floors.back().unwrap();
                    seen.floors.clear();
                    seen.floors.push_back(high);
                    seen.ids.clear();
                }
                for (trigger, payload) in events {
                    if emitter
                        .emit(TriggerEvent {
                            instance_id: instance_id.clone(),
                            trigger_id: trigger.into(),
                            payload,
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                backoff = interval;
                if truncated || overflow {
                    eprintln!("GitLab polling degraded: bounded incremental window exceeded; events may have been missed");
                    (interval, ListenerHealth::Degraded)
                } else {
                    (interval, ListenerHealth::Healthy)
                }
            }
            Ok(Err(error)) => {
                eprintln!("GitLab polling failed: {error}");
                backoff = (backoff * 2).min(Duration::from_secs(3600));
                let delay = error
                    .downcast_ref::<RateLimit>()
                    .map(|e| e.0.max(backoff))
                    .unwrap_or(backoff);
                (delay, ListenerHealth::Degraded)
            }
            Err(_) => {
                eprintln!("GitLab polling failed: snapshot deadline exceeded");
                backoff = (backoff * 2).min(Duration::from_secs(3600));
                (backoff, ListenerHealth::Degraded)
            }
        };
        if health != next_health {
            if emitter
                .report_health(&instance_id, next_health)
                .await
                .is_err()
            {
                return;
            }
            health = next_health;
        }
        tokio::time::sleep(delay).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn todo(id: u64, action: &str, author: u64) -> Value {
        json!({"id":id,"action_name":action,"author":{"id":author},"target_type":"Issue","project":{"id":7},"target":{"id":900,"iid":3}})
    }

    #[test]
    fn baseline_filter_and_bounded_dedup() {
        let mut seen = Seen::default();
        assert!(seen
            .update(vec![todo(100, "mentioned", 2)], 1)
            .unwrap()
            .is_empty());
        let events = seen
            .update(
                vec![
                    todo(100, "mentioned", 2),
                    todo(102, "directly_addressed", 2),
                    todo(103, "assigned", 2),
                    todo(104, "mentioned", 1),
                    todo(105, "marked", 2),
                ],
                1,
            )
            .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, "gitlab.mentioned");
        assert_eq!(events[0].1["issueIid"], 3);
        assert_eq!(events[1].0, "gitlab.assigned");
        assert!(seen
            .update(vec![todo(103, "assigned", 2)], 1)
            .unwrap()
            .is_empty());
        assert!(seen
            .update(vec![todo(102, "directly_addressed", 2)], 1)
            .unwrap()
            .is_empty());
        assert!(seen.ids.len() <= MAX_SEEN);
    }

    #[test]
    fn overlap_discovers_migrated_smaller_id_without_repeating_seen_todo() {
        let mut seen = Seen::default();
        seen.update(vec![todo(100, "mentioned", 2)], 1).unwrap();
        assert_eq!(
            seen.update(vec![todo(103, "mentioned", 2)], 1)
                .unwrap()
                .len(),
            1
        );
        let events = seen
            .update(vec![todo(103, "mentioned", 2), todo(102, "assigned", 2)], 1)
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].1["todoId"], 102);
        assert!(seen
            .update(vec![todo(102, "assigned", 2)], 1)
            .unwrap()
            .is_empty());
    }
}
