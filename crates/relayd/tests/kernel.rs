use serde_json::json;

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
