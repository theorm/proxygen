use crate::{
    config::{AppState, LlmConfig, TaskConfig},
    transform::rhai_engine,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::IntoResponse,
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, time::Instant};
use utoipa::ToSchema;

pub const LLM_DURATION_HEADER: &str = "x-llm-duration-ms";
#[derive(Deserialize, ToSchema)]
pub struct Inputs(pub Vec<Value>);

#[derive(Deserialize)]
pub struct TextgenQuery {
    pub inputs: String,
}

#[utoipa::path(post, path = "/textgen/{task}", request_body = Vec<serde_json::Value>, params(("task" = String, Path)), responses((status = 200, description = "LLM response"), (status = 401, description = "Missing or invalid API key"), (status = 404, description = "Unknown task"), (status = 502, description = "All providers failed")), security(("ApiKey" = [])))]
pub async fn textgen(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Json(Inputs(raw_inputs)): Json<Inputs>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    generate(state, task_id, raw_inputs).await
}

#[utoipa::path(get, path = "/textgen/{task}", params(("task" = String, Path), ("inputs" = String, Query, description = "JSON-encoded array of input values")), responses((status = 200, description = "LLM response"), (status = 400, description = "Missing or invalid inputs query parameter"), (status = 401, description = "Missing or invalid API key"), (status = 404, description = "Unknown task"), (status = 502, description = "All providers failed")), security(("ApiKey" = [])))]
pub async fn textgen_get(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Query(TextgenQuery { inputs }): Query<TextgenQuery>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let Inputs(raw_inputs) = serde_json::from_str(&inputs).map_err(|error| {
        (
            StatusCode::BAD_REQUEST,
            format!("invalid inputs query parameter: {error}"),
        )
    })?;
    generate(state, task_id, raw_inputs).await
}

async fn generate(
    state: AppState,
    task_id: String,
    raw_inputs: Vec<Value>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let config = state.config.load();
    let task = config
        .tasks
        .get(&task_id)
        .cloned()
        .ok_or((StatusCode::NOT_FOUND, "unknown task".into()))?;
    let request = Value::Array(raw_inputs.clone());
    let task_snapshot = task_snapshot(&task, &config.llms);
    let key = cache_key(&task_id, &task_snapshot, &request).map_err(internal)?;
    // A disabled cache must not trigger a lookup or make an expired entry observable.
    if task.cache_ttl_seconds > 0
        && let Some(value) = state.cache.get(&key).await
        && let Some(response_value) = cache_entry_response(&value)
    {
        return Ok(response(response_value, "HIT", None));
    }
    let inputs = match task.rhai_transform.as_deref() {
        Some(script) => Value::Array(rhai_engine::apply_to_items(script, raw_inputs).map_err(
            |e| {
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("transform error: {e}"),
                )
            },
        )?),
        None => request.clone(),
    };
    let ids = std::iter::once(task.llm_id.as_str())
        .chain(task.fallback_llm_ids.iter().map(String::as_str));
    let mut errors = Vec::new();
    let llm_started = Instant::now();
    // Provider attempts must be ordered: a fallback is used only after its predecessor fails.
    for id in ids {
        if let Some(llm) = config.llms.get(id) {
            if task.structured_output.is_some() && !llm.supports_structured_output {
                errors.push(format!("{id}: llm does not support structured output"));
                continue;
            }
            let attempt_started = Instant::now();
            match state.client.complete(llm, &task_id, &task, &inputs).await {
                Ok(value) => {
                    let attempt_ms = attempt_started.elapsed().as_millis();
                    let total_ms = llm_started.elapsed().as_millis();
                    tracing::info!(
                        task = %task_id,
                        llm = %id,
                        model = %llm.model,
                        llm_duration_ms = attempt_ms,
                        total_llm_duration_ms = total_ms,
                        "LLM round trip completed"
                    );
                    // Keeping the value and its history index at the same TTL prevents dangling data.
                    if task.cache_ttl_seconds > 0 {
                        let entry = serde_json::json!({
                            "request": request,
                            "response": value,
                            "task": task_snapshot,
                        });
                        state.cache.set(&key, entry, task.cache_ttl_seconds).await;
                        record_history(&state, &task_id, &key, task.cache_ttl_seconds).await;
                    }
                    return Ok(response(value, "MISS", Some(total_ms)));
                }
                Err(e) => {
                    let attempt_ms = attempt_started.elapsed().as_millis();
                    tracing::warn!(
                        task = %task_id,
                        llm = %id,
                        model = %llm.model,
                        llm_duration_ms = attempt_ms,
                        error = %e,
                        "LLM round trip failed"
                    );
                    errors.push(format!("{id}: {e}"));
                }
            }
        } else {
            errors.push(format!("unknown llm {id}"));
        }
    }
    Err((StatusCode::BAD_GATEWAY, errors.join("; ")))
}

const MAX_TASK_HISTORY_ENTRIES: usize = 100;

pub fn task_history_key(task_id: &str) -> String {
    format!("task-history:{task_id}")
}

async fn record_history(state: &AppState, task_id: &str, cache_key: &str, ttl_seconds: u64) {
    let key = task_history_key(task_id);
    let history = state
        .cache
        .get(&key)
        .await
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    let history = updated_history(history, cache_key);
    state
        .cache
        .set(&key, Value::Array(history), ttl_seconds)
        .await;
}

/// Prepends a key once while preserving newest-first history order.
fn updated_history(history: Vec<Value>, cache_key: &str) -> Vec<Value> {
    std::iter::once(Value::String(cache_key.to_owned()))
        .chain(
            history
                .into_iter()
                .filter(|value| value.as_str() != Some(cache_key)),
        )
        .take(MAX_TASK_HISTORY_ENTRIES)
        .collect()
}
fn response(
    value: Value,
    cache: &'static str,
    llm_duration_ms: Option<u128>,
) -> (HeaderMap, Json<Value>) {
    let mut headers = HeaderMap::new();
    headers.insert("x-cache", HeaderValue::from_static(cache));
    if let Some(duration_ms) = llm_duration_ms
        && let Ok(header_value) = HeaderValue::from_str(&duration_ms.to_string())
    {
        headers.insert(LLM_DURATION_HEADER, header_value);
    }
    (headers, Json(value))
}
fn internal<E: std::fmt::Display>(e: E) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// Captures every configuration value that can affect a task's generated response.
fn task_snapshot(task: &TaskConfig, llms: &BTreeMap<String, LlmConfig>) -> Value {
    let llms = std::iter::once(task.llm_id.clone())
        .chain(task.fallback_llm_ids.iter().cloned())
        .map(|id| {
            let provider = llms.get(&id).map(|llm| {
                serde_json::json!({
                    "base_url": llm.base_url,
                    "model": llm.model,
                    "supports_structured_output": llm.supports_structured_output,
                })
            });
            (id, provider)
        })
        .collect::<BTreeMap<_, _>>();
    serde_json::json!({
        "system_prompt": task.system_prompt,
        "llm_id": task.llm_id,
        "fallback_llm_ids": task.fallback_llm_ids,
        "rhai_transform": task.rhai_transform,
        "structured_output": task.structured_output,
        "temperature": task.temperature,
        "reasoning_effort": task.reasoning_effort,
        "llms": llms,
    })
}

/// Hashes the task identity, response-affecting configuration, and raw client payload.
fn cache_key(task_id: &str, task: &Value, request: &Value) -> Result<String, serde_json::Error> {
    let cache_input = serde_json::json!({
        "task_id": task_id,
        "task": task,
        "request": request,
    });
    let mut hasher = Sha256::new();
    hasher.update(serde_json::to_vec(&cache_input)?);
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn cache_entry_response(value: &Value) -> Option<Value> {
    let entry = value.as_object()?;
    entry.get("request")?.as_array()?;
    entry.get("task")?.as_object()?;
    entry.get("response").cloned()
}

#[cfg(test)]
mod tests {
    use super::{cache_key, task_snapshot, updated_history};
    use crate::config::{LlmConfig, ReasoningEffort, StructuredOutputConfig, TaskConfig};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn llm(model: &str) -> LlmConfig {
        LlmConfig {
            base_url: "https://api.example.test/v1".to_owned(),
            api_key: None,
            api_key_env: Some("LLM_API_KEY".to_owned()),
            model: model.to_owned(),
            timeout_seconds: 20,
            supports_structured_output: true,
        }
    }

    #[test]
    fn cache_key_includes_task_configuration_and_raw_request() {
        let task = TaskConfig {
            system_prompt: "system prompt".to_owned(),
            llm_id: "primary".to_owned(),
            fallback_llm_ids: vec!["secondary".to_owned()],
            rhai_transform: Some("fn transform(value) { value }".to_owned()),
            sample_input: Some(json!(["not cached"])),
            structured_output: None,
            temperature: Some(0.0),
            reasoning_effort: None,
            cache_ttl_seconds: 20,
        };
        let llms = BTreeMap::from([
            ("primary".to_owned(), llm("model-a")),
            ("secondary".to_owned(), llm("model-b")),
        ]);
        let snapshot = task_snapshot(&task, &llms);
        let request = json!(["raw input"]);
        let key = cache_key("summarize", &snapshot, &request).unwrap();

        assert_ne!(
            key,
            cache_key("summarize", &snapshot, &json!(["different raw input"])).unwrap()
        );
        assert_ne!(key, cache_key("rewrite", &snapshot, &request).unwrap());
        let different_model = task_snapshot(
            &task,
            &BTreeMap::from([
                ("primary".to_owned(), llm("model-c")),
                ("secondary".to_owned(), llm("model-b")),
            ]),
        );
        assert_ne!(
            key,
            cache_key("summarize", &different_model, &request).unwrap()
        );
        let mut with_schema = task.clone();
        with_schema.structured_output = Some(StructuredOutputConfig {
            name: None,
            strict: true,
            schema: json!({"type": "object", "properties": {"ok": {"type": "boolean"}}}),
        });
        let schema_snapshot = task_snapshot(&with_schema, &llms);
        assert_ne!(
            key,
            cache_key("summarize", &schema_snapshot, &request).unwrap()
        );
        let mut with_temp = task.clone();
        with_temp.temperature = Some(0.7);
        assert_ne!(
            key,
            cache_key("summarize", &task_snapshot(&with_temp, &llms), &request).unwrap()
        );
        let mut with_effort = task.clone();
        with_effort.reasoning_effort = Some(ReasoningEffort::High);
        assert_ne!(
            key,
            cache_key("summarize", &task_snapshot(&with_effort, &llms), &request).unwrap()
        );
        assert_eq!(snapshot["llms"]["primary"]["api_key_env"], Value::Null);
        assert_eq!(snapshot["cache_ttl_seconds"], Value::Null);
    }

    #[test]
    fn history_keeps_only_the_newest_copy_of_a_cache_key() {
        let history = updated_history(
            vec![json!("older"), json!("target"), json!("oldest")],
            "target",
        );

        assert_eq!(
            history,
            vec![json!("target"), json!("older"), json!("oldest")]
        );
    }
}
