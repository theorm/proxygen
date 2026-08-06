use axum::{
    http::{StatusCode, header},
    response::IntoResponse,
};
use rust_embed::RustEmbed;
#[derive(RustEmbed)]
#[folder = "static_ui/"]
struct Assets;
pub async fn asset(uri: axum::http::Uri) -> impl IntoResponse {
    let path = uri
        .path()
        .strip_prefix("/admin")
        .unwrap_or(uri.path())
        .trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    match Assets::get(path) {
        Some(file) => {
            let mime = if path.ends_with(".js") {
                "application/javascript"
            } else if path.ends_with(".css") {
                "text/css"
            } else {
                "text/html; charset=utf-8"
            };
            (
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                file.data.into_owned(),
            )
                .into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
