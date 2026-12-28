//! The web of the panel, inside of the program.

use crate::connect::{Code, Error};
use axum::{
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use flate2::read::GzDecoder;
use rust_embed::RustEmbed;
use std::io::Read;

/// Made by `npm run build`, which also compresses each file: what is big is only
/// kept that way. Programs built without it, such as the tests, only have the API.
#[derive(RustEmbed)]
#[folder = "web/panel/build/"]
#[exclude = "*.br"]
#[exclude = "*.js"]
#[exclude = "*.css"]
#[allow_missing = true]
struct Files;

const FIRST: &str = "index.html";
/// What another page could do with this one. What scripts may run is said in
/// the page, which knows its own.
const POLICY: &str = "frame-ancestors 'self'; object-src 'none'; base-uri 'self'; form-action 'self'";

fn kind(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ttf" => "font/ttf",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn answer(path: &str, headers: &HeaderMap) -> Option<Response> {
    let zipped = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(',').any(|one| one.trim().split(';').next() == Some("gzip")));
    let (plain, small) = (Files::get(path), Files::get(&format!("{path}.gz")));
    let hash = plain.as_ref().or(small.as_ref())?.metadata.sha256_hash();
    let tag = format!("\"{}\"", hex::encode(&hash[..16]));
    // The names of the others change with what they have.
    let cache = if path.starts_with("_app/immutable/") { "public, max-age=31536000, immutable" } else { "no-cache" };
    let common = [
        (header::CONTENT_TYPE, kind(path)),
        (header::CACHE_CONTROL, cache),
        (header::VARY, "accept-encoding"),
        (header::CONTENT_SECURITY_POLICY, POLICY),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "same-origin"),
    ];
    if headers.get(header::IF_NONE_MATCH).is_some_and(|value| value.as_bytes() == tag.as_bytes()) {
        return Some((StatusCode::NOT_MODIFIED, common, [(header::ETAG, tag)]).into_response());
    }
    let tag = [(header::ETAG, tag)];
    Some(match (plain, small) {
        (_, Some(small)) if zipped => (common, tag, [(header::CONTENT_ENCODING, "gzip")], small.data).into_response(),
        (Some(plain), _) => (common, tag, plain.data).into_response(),
        (None, small) => {
            let mut raw = Vec::new();
            GzDecoder::new(small?.data.as_ref()).read_to_end(&mut raw).ok()?;
            (common, tag, raw).into_response()
        }
    })
}

/// Whatever is not of the API. The web itself knows which pages there are.
pub async fn page(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    let api = ["api/", "cubel.v1.", "ws"].iter().any(|start| path.starts_with(start));
    if api || !matches!(method, Method::GET | Method::HEAD) {
        return Error::new(Code::Unimplemented, "this panel does not have that method").into_response();
    }
    // Those compressed are not files of their own.
    let found = if path.ends_with(".gz") { None } else { answer(path, &headers) };
    if let Some(found) = found {
        return found;
    }
    // An old page that asks for a file of the version before must know it is gone.
    if path.starts_with("_app/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let none = || (StatusCode::NOT_FOUND, "this program was built without its web").into_response();
    answer(FIRST, &headers).unwrap_or_else(none)
}
