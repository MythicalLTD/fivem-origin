#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get as route_get, post};
use fivem_origin::{AppState, Config, admin_router, router};

pub const BIG_LEN: usize = 8 * 1024 * 1024;
pub const MEDIUM_LEN: usize = 600 * 1024;
pub const ADMIN_TOKEN: &str = "test-admin-token-123456";

#[derive(Default)]
pub struct Upstream {
    pub hits: Mutex<HashMap<String, usize>>,
    pub in_flight: AtomicUsize,
    pub max_in_flight: AtomicUsize,
}

impl Upstream {
    pub fn count(&self, path: &str) -> usize {
        self.hits.lock().unwrap().get(path).copied().unwrap_or(0)
    }
}

pub fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

fn serve_bytes(data: Vec<u8>, headers: &HeaderMap) -> Response {
    let total = data.len();
    if let Some(range) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        let spec = range.trim_start_matches("bytes=");
        let (a, b) = spec.split_once('-').unwrap();
        let start: usize = a.parse().unwrap();
        let end: usize = b.parse::<usize>().unwrap_or(total - 1).min(total - 1);
        return (
            StatusCode::PARTIAL_CONTENT,
            [(
                header::CONTENT_RANGE,
                format!("bytes {start}-{end}/{total}"),
            )],
            Body::from(data[start..=end].to_vec()),
        )
            .into_response();
    }
    (StatusCode::OK, [(header::ETAG, "\"v1\"")], Body::from(data)).into_response()
}

fn slow_stream(chunks: usize, delay: Duration) -> Body {
    let stream = futures_util::stream::unfold(0usize, move |i| async move {
        if i >= chunks {
            return None;
        }
        tokio::time::sleep(delay).await;
        Some((
            Ok::<Bytes, std::io::Error>(Bytes::from(vec![b'x'; 1024])),
            i + 1,
        ))
    });
    Body::from_stream(stream)
}

async fn upstream_file(
    State(up): State<Arc<Upstream>>,
    UrlPath(rest): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    *up.hits.lock().unwrap().entry(rest.clone()).or_insert(0) += 1;
    let name = rest.split('/').nth(1).unwrap_or("");
    match name {
        "resource.rpf" => serve_bytes(payload(1000), &headers),
        "big.rpf" => serve_bytes(payload(BIG_LEN), &headers),
        "medium1.rpf" | "medium2.rpf" | "medium3.rpf" => serve_bytes(payload(MEDIUM_LEN), &headers),
        "nostore.rpf" => ([(header::CACHE_CONTROL, "no-store")], "x").into_response(),
        "cached.rpf" => (
            [
                (header::CACHE_CONTROL, "public, max-age=60"),
                (header::SET_COOKIE, "a=b"),
            ],
            "x",
        )
            .into_response(),
        "slow.rpf" => {
            let now = up.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            up.max_in_flight.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(200)).await;
            up.in_flight.fetch_sub(1, Ordering::SeqCst);
            "slow".into_response()
        }
        "stream.rpf" => (
            [(header::CONTENT_LENGTH, (20 * 1024).to_string())],
            slow_stream(20, Duration::from_millis(25)),
        )
            .into_response(),
        "echo" => {
            let mut names: Vec<String> = headers
                .iter()
                .map(|(k, v)| format!("{}={}", k, v.to_str().unwrap_or("")))
                .collect();
            names.sort();
            ([(header::CACHE_CONTROL, "no-store")], names.join("\n")).into_response()
        }
        _ => (StatusCode::NOT_FOUND, "nf").into_response(),
    }
}

pub async fn spawn_upstream() -> (String, Arc<Upstream>) {
    let up = Arc::new(Upstream::default());
    let app = Router::new()
        .route("/resources/{*rest}", route_get(upstream_file))
        .with_state(up.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), up)
}

#[derive(Default)]
pub struct CloudflareMock {
    pub bodies: Mutex<Vec<serde_json::Value>>,
    pub auth: Mutex<Vec<String>>,
    pub fail: std::sync::atomic::AtomicBool,
}

async fn cf_purge(
    State(cf): State<Arc<CloudflareMock>>,
    UrlPath(zone): UrlPath<String>,
    headers: HeaderMap,
    body: axum::Json<serde_json::Value>,
) -> Response {
    assert_eq!(zone, "zone123");
    cf.auth.lock().unwrap().push(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned(),
    );
    cf.bodies.lock().unwrap().push(body.0);
    if cf.fail.load(Ordering::SeqCst) {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(
                serde_json::json!({"success": false, "errors": [{"code": 1, "message": "nope"}]}),
            ),
        )
            .into_response();
    }
    axum::Json(serde_json::json!({"success": true, "errors": [], "result": {"id": "x"}}))
        .into_response()
}

pub async fn spawn_cloudflare() -> (String, Arc<CloudflareMock>) {
    let cf = Arc::new(CloudflareMock::default());
    let app = Router::new()
        .route("/zones/{zone}/purge_cache", post(cf_purge))
        .with_state(cf.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), cf)
}

pub struct Proxy {
    pub url: String,
    pub admin: String,
    pub state: Arc<AppState>,
}

pub fn base_config(upstream: &str, cache_dir: Option<&Path>) -> Config {
    let mut config = Config {
        upstream: upstream.to_owned(),
        admin_token: ADMIN_TOKEN.to_owned(),
        ..Config::default()
    };
    config.guard.require_hash = false;
    match cache_dir {
        Some(dir) => config.cache.dir = dir.to_path_buf(),
        None => config.cache.enabled = false,
    }
    config
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    format!("http://{addr}")
}

pub async fn spawn_proxy(config: Config) -> Proxy {
    config.validate().unwrap();
    let state = Arc::new(AppState::new(config).unwrap());
    let url = serve(router(state.clone())).await;
    let admin = serve(admin_router(state.clone())).await;
    Proxy { url, admin, state }
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

pub async fn get(url: &str) -> reqwest::Response {
    client().get(url).send().await.unwrap()
}

pub fn cache_state(r: &reqwest::Response) -> String {
    r.headers()
        .get("x-origin-cache")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

pub async fn wait_until(mut check: impl FnMut() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("condition not reached");
}
