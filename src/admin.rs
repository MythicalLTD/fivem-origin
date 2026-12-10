use std::sync::Arc;

use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::get, routing::post};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::cache::{Meta, now_secs};
use crate::config::PurgeMode;
use crate::metrics::LastPurge;
use crate::paths::{is_valid_media_prefix, is_valid_resource_name};
use crate::purge::Scope;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PurgeRequest {
    pub resources: Vec<String>,
    pub prefixes: Vec<String>,
    pub all: bool,
}

#[derive(Debug, Serialize)]
pub struct PurgeResult {
    pub scope: String,
    pub local_objects: usize,
    pub local_bytes: u64,
    pub cloudflare_mode: PurgeMode,
    pub cloudflare_requests: usize,
    pub cloudflare_error: Option<String>,
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/purge", post(purge))
        .route("/stats", get(stats))
        .route("/healthz", get(|| async { "ok" }))
        .with_state(state)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn authorized(state: &AppState, headers: &HeaderMap) -> bool {
    let token = &state.config.admin_token;
    if token.is_empty() {
        return false;
    }
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|given| constant_time_eq(given.trim().as_bytes(), token.as_bytes()))
}

fn unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, "unauthorized\n").into_response()
}

async fn stats(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let cache = state.cache.as_ref().map(|c| c.stats());
    let resources = state
        .cache
        .as_ref()
        .map(|c| c.resource_usage())
        .unwrap_or_default();
    let inflight = state.inflight.lock().unwrap().len();
    let upstream_online = upstream_online(&state).await;
    Json(serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "cache": cache,
        "resources": resources,
        "memory": state.memory.as_ref().map(|m| m.stats()),
        "traffic": state.metrics.snapshot(),
        "inflight_fills": inflight,
        "upstream_permits_free": state.permits.available_permits(),
        "upstream_permits_total": state.config.max_upstream_concurrency,
        "upstream_online": upstream_online,
        "cloudflare_mode": state.purger.as_ref().map_or(PurgeMode::None, |p| p.mode()),
        "guard": {
            "tracked_clients": state.limiter_all.tracked(),
            "negative_entries": state.negative.len(),
            "known_hashes": state.recent_fills.len(),
            "upstream_waiting": state.upstream_waiting.load(std::sync::atomic::Ordering::Relaxed),
            "rate_limit_per_sec": state.config.guard.rate_limit_per_sec,
            "miss_limit_per_sec": state.config.guard.miss_limit_per_sec,
        },
    }))
    .into_response()
}

async fn upstream_online(state: &AppState) -> bool {
    let url = format!("{}/info.json", state.config.upstream.trim_end_matches('/'));
    state
        .client
        .get(url)
        .timeout(std::time::Duration::from_secs(2))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

pub async fn run_purge(state: &AppState, request: &PurgeRequest) -> PurgeResult {
    state.negative.clear();
    state.recent_fills.clear();
    let media_resources: Vec<String> = request
        .prefixes
        .iter()
        .map(|p| {
            let clean = p.trim().trim_matches('/');
            if clean.is_empty() {
                "media".into()
            } else if let Some(rest) = clean.strip_prefix("media/") {
                if rest.is_empty() {
                    "media".into()
                } else {
                    format!("media/{rest}")
                }
            } else {
                format!("media/{clean}")
            }
        })
        .collect();
    let mut local_targets = request.resources.clone();
    local_targets.extend(media_resources);

    if let Some(memory) = &state.memory {
        if request.all {
            memory.clear();
        } else if !local_targets.is_empty() {
            memory.purge_resources(&local_targets);
        }
    }
    let removed: Vec<Meta> = match &state.cache {
        Some(cache) if request.all => cache.purge_all(),
        Some(cache) if !local_targets.is_empty() => cache.purge_resources(&local_targets),
        _ => Vec::new(),
    };
    let scope = if request.all {
        Scope::All
    } else if !request.prefixes.is_empty() {
        Scope::Prefixes(&request.prefixes)
    } else {
        Scope::Resources(&request.resources)
    };
    let urls: Vec<String> = removed.iter().map(|m| m.url.clone()).collect();

    let mut result = PurgeResult {
        scope: if request.all {
            "all".into()
        } else if !request.prefixes.is_empty() {
            request.prefixes.join(",")
        } else {
            request.resources.join(",")
        },
        local_objects: removed.len(),
        local_bytes: removed.iter().map(|m| m.size).sum(),
        cloudflare_mode: state.purger.as_ref().map_or(PurgeMode::None, |p| p.mode()),
        cloudflare_requests: 0,
        cloudflare_error: None,
    };

    if let Some(purger) = &state.purger {
        match purger.purge(&scope, &urls).await {
            Ok(n) => result.cloudflare_requests = n,
            Err(err) => result.cloudflare_error = Some(err.to_string()),
        }
    }

    state.metrics.record_purge(LastPurge {
        at: now_secs(),
        scope: result.scope.clone(),
        objects: result.local_objects,
        bytes: result.local_bytes,
        cloudflare_ok: result.cloudflare_error.is_none(),
    });

    tracing::info!(
        scope = %result.scope,
        local_objects = result.local_objects,
        local_bytes = result.local_bytes,
        cloudflare_requests = result.cloudflare_requests,
        cloudflare_error = ?result.cloudflare_error,
        "purge"
    );
    result
}

async fn purge(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<PurgeRequest>, JsonRejection>,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let Ok(Json(request)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            "expected JSON {\"resources\":[...]} or {\"all\":true}\n",
        )
            .into_response();
    };
    if !request.all && request.resources.is_empty() && request.prefixes.is_empty() {
        return (StatusCode::BAD_REQUEST, "nothing to purge\n").into_response();
    }
    if let Some(bad) = request
        .resources
        .iter()
        .find(|r| !is_valid_resource_name(r))
    {
        return (
            StatusCode::BAD_REQUEST,
            format!("invalid resource name: {bad}\n"),
        )
            .into_response();
    }
    if let Some(bad) = request.prefixes.iter().find(|p| !is_valid_media_prefix(p)) {
        return (
            StatusCode::BAD_REQUEST,
            format!("invalid media prefix: {bad}\n"),
        )
            .into_response();
    }
    let result = run_purge(&state, &request).await;
    let status = if result.cloudflare_error.is_some() {
        StatusCode::BAD_GATEWAY
    } else {
        StatusCode::OK
    };
    (status, Json(result)).into_response()
}
