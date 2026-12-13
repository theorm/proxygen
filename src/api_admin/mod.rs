pub mod ui;
use crate::transform::rhai_engine;
use crate::{
    api_public::textgen::{cache_entry_response, task_history_key},
    cache::CacheProvider,
    config::{AppState, LlmConfig, TaskConfig, persist, reload_if_changed},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    middleware,
    routing::{get, post},
};
use std::sync::Arc;
pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/api/v1/tasks", get(tasks))
        .route("/api/v1/tasks/test-transform", post(test_transform))
        .route("/api/v1/tasks/{id}/history", get(task_history))
        .route(
            "/api/v1/tasks/{id}",
            post(create_task).put(update_task).delete(delete_task),
        )
        .route("/api/v1/llms", get(llms))
        .route(
            "/api/v1/llms/{id}",
            post(create_llm).put(update_llm).delete(delete_llm),
        )
        .route("/api/v1/config/reload", post(reload))
        .layer(middleware::from_fn_with_state(state.clone(), authorize))
        .with_state(state);

    // The UI collects the private key in the browser, so its initial HTML,
    // stylesheet, and script must be available before an API request is made.
    // Only the administrative API itself is protected by this router's auth.
    Router::new().merge(api).fallback(get(ui::asset))
}

/// Builds the standalone admin listener router, including the public API routes
/// so the admin UI can execute test tasks and read `/health` on the same origin.
pub fn standalone_router(state: AppState) -> Router {
    crate::api_public::router(state.clone()).merge(router(state))
}
async fn authorize(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: middleware::Next,
) -> Result<axum::response::Response, StatusCode> {
    let supplied = headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok());
    let api_keys = &state.config.load().api_keys;
    match &api_keys.private {
        Some(key) if supplied == Some(key.as_str()) => Ok(next.run(request).await),
        Some(_) => Err(StatusCode::UNAUTHORIZED),
        None if api_keys.public.is_some() => Err(StatusCode::UNAUTHORIZED),
        None => Ok(next.run(request).await),
    }
}
async fn tasks(State(s): State<AppState>) -> Json<std::collections::BTreeMap<String, TaskConfig>> {
    Json(s.config.load().tasks.clone())
}
async fn llms(State(s): State<AppState>) -> Json<std::collections::BTreeMap<String, LlmConfig>> {
    Json(s.config.load().llms.clone())
}

#[derive(serde::Deserialize)]
struct HistoryQuery {
    limit: Option<usize>,
}

async fn task_history(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Vec<serde_json::Value>>, (StatusCode, String)> {
    if !s.config.load().tasks.contains_key(&id) {
        return Err((StatusCode::NOT_FOUND, "unknown task".into()));
    }
    let limit = query.limit.unwrap_or(10).clamp(1, 100);
    let keys = s
        .cache
        .get(&task_history_key(&id))
        .await
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    let keys = keys
        .into_iter()
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    let entries = resolve_history_entries(s.cache.clone(), keys.into_iter(), limit).await;
    Ok(Json(entries))
}

/// Reads serially to preserve newest-first order and avoid unnecessary backend requests.
async fn resolve_history_entries(
    cache: Arc<dyn CacheProvider>,
    mut keys: std::vec::IntoIter<String>,
    limit: usize,
) -> Vec<serde_json::Value> {
    let mut entries = Vec::with_capacity(limit);
    // A loop is intentional here: each read may be remote and later keys are unnecessary after limit.
    while entries.len() < limit {
        let Some(key) = keys.next() else {
            break;
        };
        let entry = cache
            .get(&key)
            .await
            .filter(|value| cache_entry_response(value).is_some());
        entries.extend(entry);
    }
    entries
}
#[derive(serde::Deserialize)]
struct TransformTest {
    rhai_transform: Option<String>,
    sample_input: Option<serde_json::Value>,
}

async fn test_transform(
    Json(test): Json<TransformTest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let input = test.sample_input.unwrap_or(serde_json::Value::Null);
    let result = match test
        .rhai_transform
        .as_deref()
        .filter(|script| !script.trim().is_empty())
    {
        Some(script) => match input {
            serde_json::Value::Array(inputs) => serde_json::Value::Array(
                rhai_engine::apply_to_items(script, inputs).map_err(|error| {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!("transform error: {error}"),
                    )
                })?,
            ),
            input => rhai_engine::apply(script, input).map_err(|error| {
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("transform error: {error}"),
                )
            })?,
        },
        None => input,
    };
    Ok(Json(result))
}
async fn create_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(v): Json<TaskConfig>,
) -> Result<StatusCode, (StatusCode, String)> {
    mutate(&s, |c| {
        if c.tasks.contains_key(&id) {
            return Err("task exists".into());
        };
        c.tasks.insert(id, v);
        Ok(())
    })
    .await?;
    Ok(StatusCode::CREATED)
}
async fn update_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(v): Json<TaskConfig>,
) -> Result<StatusCode, (StatusCode, String)> {
    mutate(&s, |c| {
        c.tasks.insert(id, v);
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn delete_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    mutate(&s, |c| {
        c.tasks
            .remove(&id)
            .map(|_| ())
            .ok_or("task not found".into())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn create_llm(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(v): Json<LlmConfig>,
) -> Result<StatusCode, (StatusCode, String)> {
    mutate(&s, |c| {
        if c.llms.contains_key(&id) {
            return Err("llm exists".into());
        };
        c.llms.insert(id, v);
        Ok(())
    })
    .await?;
    Ok(StatusCode::CREATED)
}
async fn update_llm(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(v): Json<LlmConfig>,
) -> Result<StatusCode, (StatusCode, String)> {
    mutate(&s, |c| {
        c.llms.insert(id, v);
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn delete_llm(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    mutate(&s, |c| {
        c.llms.remove(&id).map(|_| ()).ok_or("llm not found".into())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn reload(State(s): State<AppState>) -> Result<StatusCode, (StatusCode, String)> {
    reload_if_changed(&s).await.map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}
async fn mutate(
    f: &AppState,
    change: impl FnOnce(&mut crate::config::Config) -> Result<(), String>,
) -> Result<(), (StatusCode, String)> {
    let mut config = (*f.config.load_full()).clone();
    change(&mut config).map_err(bad)?;
    persist(f, config).await.map_err(bad)
}
fn bad(e: String) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, e)
}
