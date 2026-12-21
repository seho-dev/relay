use anyhow::{ensure, Result};
use minijinja::{Environment, UndefinedBehavior};
use serde_json::Value;

fn environment() -> Environment<'static> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env
}

pub fn resolve(value: &Value, context: &Value) -> Result<Value> {
    Ok(match value {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.starts_with("{{")
                && trimmed.ends_with("}}")
                && !trimmed[2..trimmed.len() - 2].contains("{{")
                && !trimmed[2..trimmed.len() - 2].contains("}}")
            {
                let result = environment()
                    .compile_expression(trimmed[2..trimmed.len() - 2].trim())?
                    .eval(context)?;
                ensure!(!result.is_undefined(), "undefined template expression");
                serde_json::to_value(result)?
            } else {
                Value::String(environment().render_str(text, context)?)
            }
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| resolve(v, context))
                .collect::<Result<_>>()?,
        ),
        Value::Object(items) => Value::Object(
            items
                .iter()
                .map(|(k, v)| Ok((k.clone(), resolve(v, context)?)))
                .collect::<Result<_>>()?,
        ),
        _ => value.clone(),
    })
}

pub fn condition(expression: &str, context: &Value) -> Result<bool> {
    let expr = expression
        .trim()
        .strip_prefix("{{")
        .and_then(|s| s.strip_suffix("}}"))
        .unwrap_or(expression)
        .trim();
    let result = environment().compile_expression(expr)?.eval(context)?;
    ensure!(!result.is_undefined(), "undefined condition expression");
    Ok(result.is_true())
}
