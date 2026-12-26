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
            "projectId":{"type":"integer","minimum":1,"description":"Numeric ID of the GitLab project that contains the issue."},
            "issueIid":{"type":"integer","minimum":1,"description":"Issue number within the project, such as 42 for #42. Do not use the global issue ID."}
        });
        let mut required = vec!["projectId", "issueIid"];
        if discussion {
            properties["discussionId"] = json!({"type":"string","minLength":1,"maxLength":200,"description":"GitLab ID of the discussion on this issue, not the ID of an individual note."});
            required.push("discussionId");
        }
        if body {
            properties["body"] = json!({"type":"string","minLength":1,"maxLength":32000,"description":"Text to post as an issue comment or discussion reply. GitLab Markdown is supported."});
            required.push("body");
        }
        if reaction {
            properties["name"] = json!({"type":"string","minLength":1,"maxLength":100,"description":"GitLab emoji name, such as thumbsup, to add to the first note in the discussion."});
            required.push("name");
        }
        let output_schema = match id {
            "get_issue" => Some(json!({"type":"object","properties":{
                "id":{"type":"integer","title":"Issue ID","description":"Global GitLab issue ID, not the project-local issue number."},
                "iid":{"type":"integer","title":"Issue IID","description":"Issue number within its project. Use this as issueIid in GitLab actions."},
                "project_id":{"type":"integer","title":"Project ID","description":"Numeric ID of the project that contains the issue."},
                "title":{"type":"string","title":"Issue title","description":"Title shown at the top of the GitLab issue."},
                "state":{"type":"string","title":"Issue state","description":"GitLab issue state, such as opened or closed."},
                "web_url":{"type":"string","title":"Issue URL","description":"Browser URL of the issue, not the API endpoint."}
            }})),
            "get_discussion" => Some(json!({"type":"object","properties":{
                "id":{"type":"string","title":"Discussion ID","description":"GitLab ID of the discussion. Use this as discussionId in GitLab actions."},
                "notes":{"type":"array","title":"Notes","description":"Notes returned by GitLab for this discussion. The reaction action targets the first note.","items":{"type":"object","title":"Note","description":"An individual note in the discussion.","properties":{
                    "id":{"type":"integer","title":"Note ID","description":"Numeric ID of the note, distinct from the discussion ID."},
                    "body":{"type":"string","title":"Note body","description":"Source text of the note, including any GitLab Markdown."}
                }}}
            }})),
            "create_issue_note" | "reply_discussion" => Some(json!({"type":"object","properties":{
                "id":{"type":"integer","title":"Note ID","description":"Numeric GitLab ID of the newly created comment or reply."},
                "body":{"type":"string","title":"Note body","description":"Text of the new note as returned by GitLab, including any Markdown."}
            }})),
            "add_discussion_reaction" => Some(json!({"type":"object","properties":{
                "id":{"type":"integer","title":"Reaction ID","description":"Numeric ID of the emoji reaction, not the ID of the note it was added to."},
                "name":{"type":"string","title":"Emoji name","description":"GitLab name of the emoji added to the first note."}
            }})),
            _ => None,
        };
        ActionDef { id: format!("gitlab.{id}"), name: name.into(), schema: json!({
            "type":"object","additionalProperties":false,"properties":properties,"required":required
        }), output_schema }
    }).collect();
    PluginManifest {
        id: "gitlab".into(),
        protocol_version: PROTOCOL_VERSION,
        host_version: "^0.1".into(),
        r#type: None,
        name: "GitLab".into(),
        config_schema: json!({"type":"object","additionalProperties":false,"properties":{
            "baseUrl":{"type":"string","title":"GitLab origin / relative installation root","default":"https://gitlab.com","description":"GitLab site URL, including any installation subpath but not /api/v4. Use HTTPS except on loopback."},
            "token":{"type":"string","title":"Personal access token","minLength":1,"x-widget":"secret","description":"Token for the GitLab account whose To-Dos Relay polls. Use read_api for reads and api for writes."},
            "pollIntervalSeconds":{"type":"integer","minimum":10,"maximum":3600,"default":60,"description":"Normal wait in seconds between checks for new GitLab To-Dos."}
        },"required":["baseUrl","token"]}),
        triggers: [
            ("mentioned", "Mentioned on an issue"),
            ("assigned", "Assigned an issue"),
        ]
        .into_iter()
        .map(|(id, name)| TriggerDef {
            id: format!("gitlab.{id}"),
            name: name.into(),
            output_schema: Some(json!({"type":"object","properties":{
                "todoId":{"type":"integer","title":"To-Do ID","description":"ID of the GitLab To-Do that produced this event."},
                "projectId":{"type":"integer","title":"Project ID","description":"Numeric ID of the project that contains the target issue."},
                "issueIid":{"type":"integer","title":"Issue IID","description":"Target issue number within its project. Use this as issueIid in GitLab actions."},
                "issueId":{"type":"integer","title":"Issue ID","description":"Global ID of the target issue, not its project-local issue number."},
                "authorId":{"type":"integer","title":"Actor ID","description":"ID of the GitLab user who caused the To-Do, not the account that received it."},
                "action":{"type":"string","title":"To-Do action","description":"GitLab To-Do action name: mentioned or directly_addressed for mentions, assigned for assignments."}
            }})),
        })
        .collect(),
        actions,
        quick_actions: vec![],
    }
}
