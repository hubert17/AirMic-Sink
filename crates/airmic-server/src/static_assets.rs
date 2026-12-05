use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../dist"]
struct WebAssets;

pub async fn serve_static_asset(uri: Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    let path = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if let Some(file) = WebAssets::get(path) {
        return build_asset_response(path, file.data.into_owned(), false);
    }

    // SPA fallback to index.html for non-asset routes
    if !path.contains('.')
        && let Some(index) = WebAssets::get("index.html")
    {
        return build_asset_response("index.html", index.data.into_owned(), true);
    }

    (StatusCode::NOT_FOUND, "Not Found").into_response()
}

fn build_asset_response(path: &str, bytes: Vec<u8>, is_fallback: bool) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache_ctrl = if !is_fallback && path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    let mut resp = (StatusCode::OK, bytes).into_response();
    let headers = resp.headers_mut();
    if let Ok(ct) = HeaderValue::from_str(mime.as_ref()) {
        headers.insert(header::CONTENT_TYPE, ct);
    }
    if let Ok(cc) = HeaderValue::from_str(cache_ctrl) {
        headers.insert(header::CACHE_CONTROL, cc);
    }
    resp
}
