use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tokio::fs::File;
use tokio_util::io::ReaderStream;

pub async fn run(root: PathBuf, listen: SocketAddr) -> Result<()> {
    if !root.is_dir() {
        bail!("media root is not a directory: {}", root.display());
    }
    let root = root
        .canonicalize()
        .with_context(|| format!("canonicalize {}", root.display()))?;
    tracing::info!(%listen, root = %root.display(), "serving media");
    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .fallback(move |req| serve(root.clone(), req));
    let listener = tokio::net::TcpListener::bind(listen).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

async fn serve(root: PathBuf, req: Request) -> Response {
    let method = req.method().clone();
    if method == Method::OPTIONS {
        return cors_empty(StatusCode::NO_CONTENT);
    }
    if method != Method::GET && method != Method::HEAD {
        return cors_plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed\n");
    }

    let path = req.uri().path();
    let rel = match sanitize_rel(path) {
        Some(p) => p,
        None => return cors_plain(StatusCode::NOT_FOUND, "not found\n"),
    };
    let full = root.join(&rel);
    if !full.starts_with(&root) {
        return cors_plain(StatusCode::NOT_FOUND, "not found\n");
    }
    let meta = match tokio::fs::metadata(&full).await {
        Ok(m) if m.is_file() => m,
        _ => return cors_plain(StatusCode::NOT_FOUND, "not found\n"),
    };

    let mut headers = axum::http::HeaderMap::new();
    apply_cors(&mut headers);
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Some(ct) = content_type(&full) {
        headers.insert(header::CONTENT_TYPE, ct);
    }
    if rel == Path::new("version.json") {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    } else {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000"),
        );
    }
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(meta.len()));

    if method == Method::HEAD {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::OK;
        *resp.headers_mut() = headers;
        return resp;
    }

    let file = match File::open(&full).await {
        Ok(f) => f,
        Err(_) => return cors_plain(StatusCode::NOT_FOUND, "not found\n"),
    };
    let mut resp = Response::new(Body::from_stream(ReaderStream::new(file)));
    *resp.status_mut() = StatusCode::OK;
    *resp.headers_mut() = headers;
    resp
}

fn sanitize_rel(path: &str) -> Option<PathBuf> {
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let mut out = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn content_type(path: &Path) -> Option<HeaderValue> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "json" => "application/json; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => return None,
    };
    HeaderValue::from_str(mime).ok()
}

fn apply_cors(headers: &mut axum::http::HeaderMap) {
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, HEAD, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("*"),
    );
}

fn cors_plain(status: StatusCode, body: &'static str) -> Response {
    let mut resp = (status, body).into_response();
    apply_cors(resp.headers_mut());
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn cors_empty(status: StatusCode) -> Response {
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = status;
    apply_cors(resp.headers_mut());
    resp.headers_mut().insert(
        header::ALLOW,
        HeaderValue::from_static("GET, HEAD, OPTIONS"),
    );
    resp
}
