use relay_sdk::{ActionDef, PluginManifest, TriggerDef, PROTOCOL_VERSION};
use serde_json::json;

pub(super) fn describe() -> PluginManifest {
    PluginManifest {
        id: "mattermost".into(), protocol_version: PROTOCOL_VERSION,
        host_version: "^0.1".into(), name: "Mattermost".into(),
        r#type: None,
        config_schema: json!({"type":"object","additionalProperties":false,
            "properties": {
                "baseUrl":{"type":"string","title":"Mattermost base URL","format":"uri"},
                "authMode":{"type":"string","enum":["pat","password"],"title":"Authentication mode"},
                "token":{"type":"string","minLength":1,"title":"Personal access token","x-widget":"secret"},
                "loginId":{"type":"string","minLength":1,"title":"Login ID"},
                "password":{"type":"string","minLength":1,"title":"Password (SSO/MFA: use PAT)","x-widget":"secret"}
            },"required":["baseUrl","authMode"],
            "oneOf":[
                {"properties":{"authMode":{"const":"pat"}},"required":["token"],"not":{"anyOf":[{"required":["loginId"]},{"required":["password"]}]}},
                {"properties":{"authMode":{"const":"password"}},"required":["loginId","password"],"not":{"required":["token"]}}
            ]}),
        triggers: [("mattermost.mentioned", "Mentioned"), ("mattermost.reaction_added", "Reaction on own post")]
            .into_iter().map(|(id,name)| TriggerDef {id:id.into(),name:name.into()}).collect(),
        actions: [ ("mattermost.get_channel", "Get channel", "channelId"),
            ("mattermost.list_team_channels", "List own team channels", "teamId"),
            ("mattermost.get_thread", "Get thread", "postId") ]
            .into_iter().map(|(id,name,param)| ActionDef {
                id:id.into(), name:name.into(), schema: json!({"type":"object","additionalProperties":false,
                    "properties":{param:{"type":"string","pattern":"^[a-z0-9]{26}$"}},"required":[param]})
            }).collect(),
        quick_actions: vec![],
    }
}
