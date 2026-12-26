use relay_sdk::{ActionDef, PluginManifest, TriggerDef, PROTOCOL_VERSION};
use serde_json::json;

pub(super) fn describe() -> PluginManifest {
    let actions = [
        ("get_issue", "Get issue", false, false, false),
        ("create_issue_note", "Create issue note", false, true, false),
        ("get_discussion", "Get discussion", true, false, false),
        ("reply_discussion", "Reply to discussion", true, true, false),
        ("add_discussion_reaction", "React to discussion note", true, false, true),
    ].into_iter().map(|(id, name, discussion, body, reaction)| {
        let mut properties = json!({
            "projectId":{"type":"integer","minimum":1},
            "issueIid":{"type":"integer","minimum":1}
        });
        let mut required = vec!["projectId", "issueIid"];
        if discussion {
            properties["discussionId"] = json!({"type":"string","minLength":1,"maxLength":200});
            required.push("discussionId");
        }
        if body {
            properties["body"] = json!({"type":"string","minLength":1,"maxLength":32000});
            required.push("body");
        }
        if reaction {
            properties["name"] = json!({"type":"string","minLength":1,"maxLength":100});
            required.push("name");
        }
        ActionDef { id: format!("gitlab.{id}"), name: name.into(), schema: json!({
            "type":"object","additionalProperties":false,"properties":properties,"required":required
        }) }
    }).collect();
    PluginManifest {
        id: "gitlab".into(),
        protocol_version: PROTOCOL_VERSION,
        host_version: "^0.1".into(),
        r#type: None,
        name: "GitLab".into(),
        config_schema: json!({"type":"object","additionalProperties":false,"properties":{
            "baseUrl":{"type":"string","title":"GitLab origin / relative installation root","default":"https://gitlab.com"},
            "token":{"type":"string","title":"Personal access token","minLength":1,"x-widget":"secret"},
            "pollIntervalSeconds":{"type":"integer","minimum":10,"maximum":3600,"default":60}
        },"required":["baseUrl","token"]}),
        triggers: [
            ("mentioned", "Mentioned on an issue"),
            ("assigned", "Assigned an issue"),
        ]
        .into_iter()
        .map(|(id, name)| TriggerDef {
            id: format!("gitlab.{id}"),
            name: name.into(),
        })
        .collect(),
        actions,
        quick_actions: vec![],
    }
}
