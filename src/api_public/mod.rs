pub mod textgen;
use crate::{GIT_HASH, config::AppState};
use axum::{
    Router,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware,
    routing::get,
};
use tower_http::{
    compression::CompressionLayer, cors::CorsLayer, set_header::SetResponseHeaderLayer,
    trace::TraceLayer,
};
use utoipa::openapi::{
    self,
    security::{ApiKey, ApiKeyValue, SecurityScheme},
};
use utoipa::{Modify, OpenApi};
use utoipa_swagger_ui::SwaggerUi;
#[derive(OpenApi)]
#[openapi(
    paths(textgen::textgen, textgen::textgen_get),
    components(schemas(textgen::Inputs))
)]
struct ApiDoc;

struct ApiKeySecurity;

impl Modify for ApiKeySecurity {
    fn modify(&self, openapi: &mut openapi::OpenApi) {
        openapi.components.as_mut().unwrap().add_security_scheme(
            "ApiKey",
            SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::with_description(
                "X-API-Key",
                "Use either the public or private API key.",
            ))),
        );
    }
}

fn openapi() -> openapi::OpenApi {
    let mut openapi = ApiDoc::openapi();
    openapi.info.version = GIT_HASH.to_owned();
    ApiKeySecurity.modify(&mut openapi);
    openapi
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .merge(
            Router::new()
                .route(
                    "/textgen/{task}",
                    get(textgen::textgen_get).post(textgen::textgen),
                )
                .layer(middleware::from_fn_with_state(state.clone(), authorize)),
        )
        .merge(SwaggerUi::new("/swagger-ui").url("/api-doc/openapi.json", openapi()))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .layer(CorsLayer::permissive())
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .route(
            "/health",
            get(|| async {
                axum::Json(serde_json::json!({ "status": "ok", "git_hash": GIT_HASH }))
            }),
        )
        .with_state(state)
}

async fn authorize(
    axum::extract::State(state): axum::extract::State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: middleware::Next,
) -> Result<axum::response::Response, StatusCode> {
    let supplied = headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok());
    let api_keys = &state.config.load().api_keys;
    let configured_keys = [api_keys.public.as_deref(), api_keys.private.as_deref()];
    if configured_keys.iter().all(|key| key.is_none())
        || configured_keys
            .iter()
            .flatten()
            .any(|key| supplied == Some(*key))
    {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}
