pub mod ui;
use crate::config::{AppState, LlmConfig, TaskConfig, persist, reload_if_changed};
use crate::transform::rhai_engine;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    middleware,
    routing::{get, post},
};
pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/api/v1/tasks", get(tasks))
        .route("/api/v1/tasks/test-transform", post(test_transform))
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
async fn authorize(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: middleware::Next,
) -> Result<axum::response::Response, StatusCode> {
    let supplied = headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok());
    match &state.private_api_key {
        Some(key) if supplied == Some(key.as_str()) => Ok(next.run(request).await),
        Some(_) => Err(StatusCode::UNAUTHORIZED),
        None if state.public_api_key.is_some() => Err(StatusCode::UNAUTHORIZED),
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
