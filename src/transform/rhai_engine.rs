use rhai::{AST, Dynamic, Engine, Scope};
use serde_json::Value;

pub fn apply(script: &str, payload: Value) -> Result<Value, String> {
    let engine = engine();
    let ast = engine.compile(script).map_err(|e| e.to_string())?;
    apply_compiled(&engine, &ast, payload)
}

pub fn apply_to_items(script: &str, inputs: Vec<Value>) -> Result<Vec<Value>, String> {
    let engine = engine();
    let ast = engine.compile(script).map_err(|e| e.to_string())?;
    inputs
        .into_iter()
        .map(|input| apply_compiled(&engine, &ast, parse_request_item(input)))
        .collect()
}

fn parse_request_item(input: Value) -> Value {
    match input {
        Value::String(value) => serde_json::from_str(&value).unwrap_or(Value::String(value)),
        value => value,
    }
}

fn engine() -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(50_000);
    engine.set_max_call_levels(32);
    engine.set_max_expr_depths(32, 32);
    engine
}

fn apply_compiled(engine: &Engine, ast: &AST, payload: Value) -> Result<Value, String> {
    let mut scope = Scope::new();
    let input = rhai::serde::to_dynamic(payload).map_err(|e| e.to_string())?;
    let result: Dynamic = engine
        .call_fn(&mut scope, &ast, "transform", (input,))
        .map_err(|e| e.to_string())?;
    rhai::serde::from_dynamic(&result).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::parse_request_item;
    use serde_json::json;

    #[test]
    fn parses_json_strings_before_transforming() {
        assert_eq!(
            parse_request_item(r#"{"answer":42}"#.into()),
            json!({"answer": 42})
        );
    }

    #[test]
    fn preserves_non_json_strings_before_transforming() {
        assert_eq!(parse_request_item("plain text".into()), json!("plain text"));
    }
}
