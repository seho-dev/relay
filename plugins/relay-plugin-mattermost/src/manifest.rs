use relay_sdk::{ActionDef, PluginManifest, TriggerDef, PROTOCOL_VERSION};
use serde_json::json;

pub(super) fn describe() -> PluginManifest {
    let mut post = json!({"type":"object","properties":{
        "postId":{"type":"string","title":"Post ID","description":"ID of the post that contains the mention or received the reaction, not necessarily the thread root."},
        "channelId":{"type":"string","title":"Channel ID","description":"ID of the channel where the post appears. Use this as channelId to look up the channel."},
        "userId":{"type":"string","title":"Post author ID","description":"ID of the user who wrote the post."},
        "rootId":{"type":"string","title":"Thread root post ID","description":"ID of the thread's root post if this post is a reply; empty if this post is the root."},
        "post":{"type":"object","title":"Post","description":"Mattermost post that contains the mention or received the reaction.","properties":{
            "message":{"type":"string","title":"Message","description":"Source text of the post, including any Markdown or @mentions."}
        }}
    }});
    let mut reaction = post.clone();
    post["description"] = json!("Fires when another user mentions the connected Mattermost account. Mentioning yourself does not trigger this, including in group DMs.");
    reaction["description"] = json!("Fires when anyone, including the connected Mattermost account, reacts to a post by that account.");
    reaction["properties"]["actorUserId"] = json!({"type":"string","title":"Reacting user ID","description":"ID of the user who added the reaction. May match the post author ID."});
    reaction["properties"]["reaction"] = json!({"type":"object","title":"Reaction","description":"Reaction record from the Mattermost event.","properties":{
        "emoji_name":{"type":"string","title":"Emoji name","description":"Mattermost emoji name used for the reaction, not the displayed emoji character."}
    }});
    let channel = json!({"type":"object","title":"Channel","description":"Channel record returned by Mattermost.","properties":{
        "id":{"type":"string","title":"Channel ID","description":"Mattermost ID of the channel. Use this as channelId to look up the channel."},
        "name":{"type":"string","title":"Channel name","description":"Internal channel name used in URLs, not its display name."},
        "display_name":{"type":"string","title":"Display name","description":"Human-readable channel label shown in Mattermost."},
        "team_id":{"type":"string","title":"Team ID","description":"ID of the team that owns the channel, if it belongs to a team."}
    }});
    PluginManifest {
        id: "mattermost".into(), protocol_version: PROTOCOL_VERSION,
        host_version: "^0.1".into(), name: "Mattermost".into(),
        r#type: None,
        config_schema: json!({"type":"object","additionalProperties":false,
            "properties": {
                "baseUrl":{"type":"string","title":"Mattermost base URL","format":"uri","description":"Mattermost site URL, including any installation subpath but not /api/v4. Use HTTPS except on loopback."},
                "authMode":{"type":"string","enum":["pat","password"],"title":"Authentication mode","description":"Choose pat for a personal access token or password for a direct login. Use pat if your account requires SSO or MFA."},
                "token":{"type":"string","minLength":1,"title":"Personal access token","x-widget":"secret","description":"Mattermost personal access token for pat mode, not a session token or one-time code."},
                "loginId":{"type":"string","minLength":1,"title":"Login ID","description":"Sign-in identifier for the Mattermost account in password mode, not its internal user ID."},
                "password":{"type":"string","minLength":1,"title":"Password (SSO/MFA: use PAT)","x-widget":"secret","description":"Mattermost account password for password mode only."}
            },"required":["baseUrl","authMode"],
            "oneOf":[
                {"properties":{"authMode":{"const":"pat"}},"required":["token"],"not":{"anyOf":[{"required":["loginId"]},{"required":["password"]}]}},
                {"properties":{"authMode":{"const":"password"}},"required":["loginId","password"],"not":{"required":["token"]}}
            ]}),
        triggers: [
            ("mattermost.mentioned", "Mentioned", post),
            ("mattermost.reaction_added", "Reaction on own post", reaction),
        ]
            .into_iter().map(|(id,name,output)| TriggerDef {id:id.into(),name:name.into(),output_schema:Some(output)}).collect(),
        actions: [
            ("mattermost.get_channel", "Get channel", "channelId", "Mattermost channel ID, not the channel name or display name.", Some(channel.clone())),
            ("mattermost.list_team_channels", "List own team channels", "teamId", "Mattermost team ID. Only channels the authenticated account has joined in this team are returned.", Some(json!({"type":"array","title":"Channels","description":"Channels the authenticated account has joined in the requested team.","items":channel}))),
            ("mattermost.get_thread", "Get thread", "postId", "Mattermost post ID used to look up its thread. For a trigger post, use postId rather than rootId, which may be empty.", None),
        ]
            .into_iter().map(|(id,name,param,description,output_schema)| ActionDef {
                id:id.into(), name:name.into(), schema: json!({"type":"object","additionalProperties":false,
                    "properties":{param:{"type":"string","pattern":"^[a-z0-9]{26}$","description":description}},"required":[param]}),
                output_schema,
            }).collect(),
        quick_actions: vec![],
    }
}
