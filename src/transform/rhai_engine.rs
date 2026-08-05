use rhai::{Dynamic, Engine, Scope};
use serde_json::Value;
pub fn apply(script: &str, payload: Value) -> Result<Value, String> {
    let mut engine = Engine::new();
    engine.set_max_operations(50_000);
    engine.set_max_call_levels(32);
    engine.set_max_expr_depths(32, 32);
    let ast = engine.compile(script).map_err(|e| e.to_string())?;
    let mut scope = Scope::new();
    let input = rhai::serde::to_dynamic(payload).map_err(|e| e.to_string())?;
    let result: Dynamic = engine
        .call_fn(&mut scope, &ast, "transform", (input,))
        .map_err(|e| e.to_string())?;
    rhai::serde::from_dynamic(&result).map_err(|e| e.to_string())
}
