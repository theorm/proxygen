use crate::{
    config::{AppState, LlmConfig},
    transform::rhai_engine,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::IntoResponse,
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use utoipa::ToSchema;
#[derive(Deserialize, ToSchema)]
pub struct Inputs(pub Vec<Value>);
#[utoipa::path(post, path = "/textgen/{task}", request_body = Vec<serde_json::Value>, params(("task" = String, Path)), responses((status = 200, description = "LLM response"), (status = 401, description = "Missing or invalid API key"), (status = 404, description = "Unknown task"), (status = 502, description = "All providers failed")), security(("ApiKey" = [])))]
pub async fn textgen(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Json(Inputs(raw_inputs)): Json<Inputs>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let config = state.config.load();
    let task = config
        .tasks
        .get(&task_id)
        .cloned()
        .ok_or((StatusCode::NOT_FOUND, "unknown task".into()))?;
    let request = Value::Array(raw_inputs.clone());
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
    let mut ids = vec![task.llm_id];
    ids.extend(task.fallback_llm_ids);
    let mut errors = Vec::new();
    for id in ids {
        if let Some(llm) = config.llms.get(&id) {
            let key = cache_key(&id, llm, &task.system_prompt, &inputs).map_err(internal)?;
            if task.cache_ttl_seconds > 0
                && let Some(value) = state.cache.get(&key).await
            {
                return Ok(response(value, "HIT"));
            }
            match state
                .client
                .complete(llm, &task.system_prompt, &inputs)
                .await
            {
                Ok(value) => {
                    if task.cache_ttl_seconds > 0 {
                        state
                            .cache
                            .set(&key, value.clone(), task.cache_ttl_seconds)
                            .await;
                        record_history(&state, &task_id, &request, &value, task.cache_ttl_seconds)
                            .await;
                    }
                    return Ok(response(value, "MISS"));
                }
                Err(e) => errors.push(format!("{id}: {e}")),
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

async fn record_history(
    state: &AppState,
    task_id: &str,
    request: &Value,
    response: &Value,
    ttl_seconds: u64,
) {
    let key = task_history_key(task_id);
    let mut history = state
        .cache
        .get(&key)
        .await
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    history.insert(
        0,
        serde_json::json!({
            "request": request,
            "response": response,
        }),
    );
    history.truncate(MAX_TASK_HISTORY_ENTRIES);
    state
        .cache
        .set(&key, Value::Array(history), ttl_seconds)
        .await;
}
fn response(value: Value, cache: &'static str) -> (HeaderMap, Json<Value>) {
    let mut headers = HeaderMap::new();
    headers.insert("x-cache", HeaderValue::from_static(cache));
    (headers, Json(value))
}
fn internal<E: std::fmt::Display>(e: E) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// Hashes the exact request content and provider identity that can affect an LLM response.
fn cache_key(
    llm_id: &str,
    llm: &LlmConfig,
    system_prompt: &str,
    inputs: &Value,
) -> Result<String, serde_json::Error> {
    let request = serde_json::json!({
        "llm_type": llm_id,
        "base_url": llm.base_url,
        "model": llm.model,
        "system_prompt": system_prompt,
        "inputs": inputs,
    });
    let mut hasher = Sha256::new();
    hasher.update(serde_json::to_vec(&request)?);
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::cache_key;
    use crate::config::LlmConfig;
    use serde_json::json;

    fn llm(model: &str) -> LlmConfig {
        LlmConfig {
            base_url: "https://api.example.test/v1".to_owned(),
            api_key_env: "LLM_API_KEY".to_owned(),
            model: model.to_owned(),
            timeout_seconds: 20,
        }
    }

    #[test]
    fn cache_key_includes_llm_request_and_identity() {
        let request = json!(["transformed input"]);
        let key = cache_key("primary", &llm("model-a"), "system prompt", &request).unwrap();

        assert_ne!(
            key,
            cache_key(
                "primary",
                &llm("model-a"),
                "system prompt",
                &json!(["raw input"])
            )
            .unwrap()
        );
        assert_ne!(
            key,
            cache_key("secondary", &llm("model-a"), "system prompt", &request).unwrap()
        );
        assert_ne!(
            key,
            cache_key("primary", &llm("model-b"), "system prompt", &request).unwrap()
        );
    }
}
