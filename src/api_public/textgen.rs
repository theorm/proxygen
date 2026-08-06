use crate::{config::AppState, transform::rhai_engine};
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
    Json(Inputs(inputs)): Json<Inputs>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let config = state.config.load();
    let task = config
        .tasks
        .get(&task_id)
        .cloned()
        .ok_or((StatusCode::NOT_FOUND, "unknown task".into()))?;
    let raw = Value::Array(inputs);
    let mut hasher = Sha256::new();
    hasher.update(task_id.as_bytes());
    hasher.update(serde_json::to_vec(&raw).map_err(internal)?);
    let key = format!("{:x}", hasher.finalize());
    if task.cache_ttl_seconds > 0
        && let Some(value) = state.cache.get(&key).await
    {
        return Ok(response(value, "HIT"));
    }
    let inputs = match task.rhai_transform.as_deref() {
        Some(script) => rhai_engine::apply(script, raw).map_err(|e| {
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("transform error: {e}"),
            )
        })?,
        None => raw,
    };
    let mut ids = vec![task.llm_id];
    ids.extend(task.fallback_llm_ids);
    let mut errors = Vec::new();
    for id in ids {
        if let Some(llm) = config.llms.get(&id) {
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
fn response(value: Value, cache: &'static str) -> (HeaderMap, Json<Value>) {
    let mut headers = HeaderMap::new();
    headers.insert("x-cache", HeaderValue::from_static(cache));
    (headers, Json(value))
}
fn internal<E: std::fmt::Display>(e: E) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}
