use std::io::SeekFrom;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::mpsc;
use tokio_util::io::ReaderStream;

use crate::AppState;
use crate::cache::Hit;
use crate::fill::{self, FillJob, FillMsg, Join};
use crate::guard::{
    Canonical, canonical_media_path_and_query, canonical_path_and_query, client_ip, is_sha1_hex,
    requested_hash,
};
use crate::headers::{
    apply_cache_policy, apply_cors, filter_response_headers, mark, restore,
    upstream_request_headers,
};
use crate::metrics::Metrics;
use crate::paths::{cache_key, is_safe_path, media_resource_key, resource_of, upstream_path};
use crate::range::{RangeRequest, parse_range};

const CONDITIONAL_HEADERS: [HeaderName; 4] = [
    header::RANGE,
    header::IF_RANGE,
    header::IF_NONE_MATCH,
    header::IF_MODIFIED_SINCE,
];

pub fn plain(status: StatusCode, msg: &'static str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        msg,
    )
        .into_response()
}

fn busy() -> Response {
    let mut resp = plain(StatusCode::SERVICE_UNAVAILABLE, "busy\n");
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    resp
}

pub async fn handle(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let cfg = &state.config;
    let peer_ip = peer.ip().to_canonical();
    Metrics::inc(&state.metrics.requests);

    if !state.allowlist.allows(peer_ip) {
        tracing::warn!(%peer_ip, path = %req.uri().path(), "rejected peer");
        Metrics::inc(&state.metrics.rejected);
        return plain(StatusCode::FORBIDDEN, "forbidden\n");
    }

    let method = req.method().clone();
    let path = req.uri().path();
    let media = &cfg.media;
    let is_media = media.enabled && is_safe_path(path, &media.path_prefix);

    if method == Method::OPTIONS && is_media {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NO_CONTENT;
        apply_cors(resp.headers_mut(), &media.cors_allow_origin);
        resp.headers_mut().insert(
            header::ALLOW,
            HeaderValue::from_static("GET, HEAD, OPTIONS"),
        );
        return resp;
    }

    if method != Method::GET && method != Method::HEAD {
        Metrics::inc(&state.metrics.rejected);
        let mut resp = plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed\n");
        resp.headers_mut().insert(
            header::ALLOW,
            HeaderValue::from_static(if is_media {
                "GET, HEAD, OPTIONS"
            } else {
                "GET, HEAD"
            }),
        );
        return resp;
    }
    let is_head = method == Method::HEAD;

    if !is_media && !is_safe_path(path, &cfg.path_prefix) {
        Metrics::inc(&state.metrics.rejected);
        return plain(StatusCode::NOT_FOUND, "not found\n");
    }
    if media.enabled && path.starts_with(&media.path_prefix) && !is_media {
        Metrics::inc(&state.metrics.rejected);
        return plain(StatusCode::NOT_FOUND, "not found\n");
    }
    let headers = req.headers();
    let client = client_ip(
        peer_ip,
        headers,
        &state.trusted,
        &cfg.guard.client_ip_header,
    );

    if !state.limiter_all.allow(client) {
        return too_many(&state, client, path);
    }

    let path_and_query = if is_media {
        match canonical_media_path_and_query(path, req.uri().query()) {
            Canonical::Ok(pq) => pq,
            Canonical::Rejected => {
                Metrics::inc(&state.metrics.rejected);
                return plain(StatusCode::NOT_FOUND, "not found\n");
            }
        }
    } else {
        match canonical_path_and_query(path, req.uri().query(), cfg.guard.require_hash) {
            Canonical::Ok(pq) => pq,
            Canonical::Rejected => {
                Metrics::inc(&state.metrics.rejected);
                return plain(StatusCode::NOT_FOUND, "not found\n");
            }
        }
    };
    let resource = if is_media {
        media_resource_key(path, &media.path_prefix)
    } else {
        resource_of(path, &cfg.path_prefix)
            .unwrap_or("-")
            .to_owned()
    };

    if cfg.log_request_headers {
        let names: Vec<&str> = headers.keys().map(HeaderName::as_str).collect();
        tracing::info!(%client, %method, uri = %path_and_query, headers = ?names, "request");
    }

    let (upstream_base, strip_prefix, cache_control, cors) = if is_media {
        (
            media.upstream.as_str(),
            media.upstream_strip_prefix,
            media.cache_control.as_str(),
            Some(media.cors_allow_origin.as_str()),
        )
    } else {
        (
            cfg.upstream.as_str(),
            cfg.upstream_strip_prefix,
            cfg.cache_control.as_str(),
            None,
        )
    };
    let prefix_for_upstream = if is_media {
        media.path_prefix.as_str()
    } else {
        cfg.path_prefix.as_str()
    };
    let url = format!(
        "{}{}",
        upstream_base.trim_end_matches('/'),
        upstream_path(&path_and_query, prefix_for_upstream, strip_prefix)
    );
    let key = cache_key(&path_and_query);

    let expected_hash = if is_media {
        None
    } else {
        requested_hash(&path_and_query)
            .filter(|h| cfg.guard.verify_hash && is_sha1_hex(h))
            .map(str::to_owned)
    };

    let cache = state.cache.clone();
    if let Some(cache) = &cache
        && let Some(hit) = cache.lookup(&key)
    {
        if let Some(h) = expected_hash.as_deref() {
            state.known_hashes.record(path, h);
        }
        match serve_hit(&state, &key, hit, headers, is_head).await {
            Some(resp) => {
                Metrics::inc(&state.metrics.hits);
                return resp;
            }
            None => {
                cache.forget(&key);
                if let Some(memory) = &state.memory {
                    memory.remove(&key);
                }
            }
        }
    }

    if let Some(h) = expected_hash.as_deref()
        && state.known_hashes.is_known_wrong(path, h)
    {
        Metrics::inc(&state.metrics.hash_mismatches);
        return plain(StatusCode::NOT_FOUND, "not found\n");
    }

    if state.negative.contains(&key) {
        Metrics::inc(&state.metrics.negative_hits);
        return plain(StatusCode::NOT_FOUND, "not found\n");
    }

    let joins_existing = cache.is_some() && fill::is_inflight(&state, &key);
    if !joins_existing && !state.limiter_miss.allow(client) {
        return too_many(&state, client, path);
    }

    let Some(cache) = cache else {
        return pass_through(
            &state,
            &url,
            &path_and_query,
            &key,
            headers,
            is_head,
            cache_control,
            cors,
        )
        .await;
    };

    let job = FillJob {
        key: key.clone(),
        url: url.clone(),
        path_and_query: path_and_query.clone(),
        generation: cache.generation(&resource),
        resource,
        path: path.to_owned(),
        expected_hash: expected_hash.clone(),
        headers: upstream_request_headers(headers, &cfg.forward_header_prefixes, false),
    };

    if expected_hash.is_some() {
        return verified_fill(
            &state,
            &cache,
            job,
            &key,
            path,
            &url,
            &path_and_query,
            headers,
            is_head,
        )
        .await;
    }

    let conditional = CONDITIONAL_HEADERS.iter().any(|h| headers.contains_key(h));
    if is_head || conditional {
        fill::start_background(&state, job);
        return pass_through(
            &state,
            &url,
            &path_and_query,
            &key,
            headers,
            is_head,
            cache_control,
            cors,
        )
        .await;
    }

    match fill::join(&state, job) {
        Join::Leader(rx) => respond_from_fill(&state, rx, cache_control, cors).await,
        Join::Follower(mut done) => {
            let wait = Duration::from_secs(cfg.coalesce_wait_secs);
            let _ = tokio::time::timeout(wait, done.wait_for(Option::is_some)).await;
            if let Some(hit) = cache.lookup(&key)
                && let Some(resp) = serve_hit(&state, &key, hit, headers, false).await
            {
                Metrics::inc(&state.metrics.coalesced);
                return resp;
            }
            if state.negative.contains(&key) {
                Metrics::inc(&state.metrics.negative_hits);
                return plain(StatusCode::NOT_FOUND, "not found\n");
            }
            pass_through(
                &state,
                &url,
                &path_and_query,
                &key,
                headers,
                false,
                cache_control,
                cors,
            )
            .await
        }
    }
}

fn is_media_resource(resource: &str) -> bool {
    resource == "media" || resource.starts_with("media/")
}

fn policy_for_resource<'a>(state: &'a AppState, resource: &str) -> (&'a str, Option<&'a str>) {
    if is_media_resource(resource) {
        (
            state.config.media.cache_control.as_str(),
            Some(state.config.media.cors_allow_origin.as_str()),
        )
    } else {
        (state.config.cache_control.as_str(), None)
    }
}

#[allow(clippy::too_many_arguments)]
async fn verified_fill(
    state: &Arc<AppState>,
    cache: &crate::cache::DiskCache,
    job: FillJob,
    key: &str,
    path: &str,
    url: &str,
    path_and_query: &str,
    headers: &HeaderMap,
    is_head: bool,
) -> Response {
    let leader = !fill::is_inflight(state, key);
    let mut done = fill::spawn_or_follow(state, job);
    let wait = Duration::from_secs(state.config.coalesce_wait_secs);
    let _ = tokio::time::timeout(wait, done.wait_for(Option::is_some)).await;

    if let Some(hit) = cache.lookup(key) {
        let label = if leader { "MISS" } else { "HIT" };
        if let Some(resp) = serve_cached(state, key, hit, headers, is_head, label).await {
            Metrics::inc(if leader {
                &state.metrics.misses
            } else {
                &state.metrics.coalesced
            });
            return resp;
        }
    }
    if state.negative.contains(key) {
        Metrics::inc(&state.metrics.negative_hits);
        return plain(StatusCode::NOT_FOUND, "not found\n");
    }
    if let Some(h) = requested_hash(path_and_query)
        && state.known_hashes.is_known_wrong(path, h)
    {
        return plain(StatusCode::NOT_FOUND, "not found\n");
    }
    let (cache_control, cors) = policy_for_resource(state, &job_resource_hint(state, path));
    pass_through(
        state,
        url,
        path_and_query,
        key,
        headers,
        is_head,
        cache_control,
        cors,
    )
    .await
}

fn job_resource_hint(state: &AppState, path: &str) -> String {
    let media = &state.config.media;
    if media.enabled && path.starts_with(&media.path_prefix) {
        media_resource_key(path, &media.path_prefix)
    } else {
        resource_of(path, &state.config.path_prefix)
            .unwrap_or("-")
            .to_owned()
    }
}

fn too_many(state: &AppState, client: std::net::IpAddr, path: &str) -> Response {
    Metrics::inc(&state.metrics.rate_limited);
    tracing::debug!(%client, %path, "rate limited");
    let mut resp = plain(StatusCode::TOO_MANY_REQUESTS, "slow down\n");
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
    resp
}

async fn respond_from_fill(
    state: &AppState,
    mut rx: mpsc::Receiver<FillMsg>,
    cache_control: &str,
    cors: Option<&str>,
) -> Response {
    let (status, mut headers) = match rx.recv().await {
        Some(FillMsg::Head { status, headers }) => (status, headers),
        Some(FillMsg::Busy) => {
            Metrics::inc(&state.metrics.errors);
            return busy();
        }
        _ => {
            Metrics::inc(&state.metrics.errors);
            return plain(StatusCode::BAD_GATEWAY, "bad gateway\n");
        }
    };
    Metrics::inc(&state.metrics.misses);
    apply_cache_policy(&mut headers, status, cache_control);
    if let Some(origin) = cors {
        apply_cors(&mut headers, origin);
    }
    mark(&mut headers, "MISS");
    headers.remove(header::CONTENT_LENGTH);

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        match rx.recv().await? {
            FillMsg::Chunk(b) => Some((Ok(b), rx)),
            _ => Some((Err(std::io::Error::other("upstream aborted")), rx)),
        }
    });

    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = status;
    *resp.headers_mut() = headers;
    resp
}

fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    let strip = |s: &str| s.trim().trim_start_matches("W/").to_owned();
    let etag = strip(etag);
    if_none_match.trim() == "*" || if_none_match.split(',').any(|c| strip(c) == etag)
}

enum Source {
    Memory(bytes::Bytes),
    File(tokio::fs::File),
}

async fn open_source(state: &AppState, key: &str, hit: &Hit) -> Option<Source> {
    let size = hit.meta.size;
    if let Some(memory) = &state.memory
        && memory.fits(size)
    {
        if let Some(body) = memory.get(key) {
            Metrics::inc(&state.metrics.memory_hits);
            return Some(Source::Memory(body));
        }
        let body = bytes::Bytes::from(tokio::fs::read(&hit.body).await.ok()?);
        if body.len() as u64 != size {
            return None;
        }
        memory.insert(key, &hit.meta.resource, body.clone());
        return Some(Source::Memory(body));
    }
    tokio::fs::File::open(&hit.body)
        .await
        .ok()
        .map(Source::File)
}

async fn serve_hit(
    state: &AppState,
    key: &str,
    hit: Hit,
    req: &HeaderMap,
    is_head: bool,
) -> Option<Response> {
    serve_cached(state, key, hit, req, is_head, "HIT").await
}

async fn serve_cached(
    state: &AppState,
    key: &str,
    hit: Hit,
    req: &HeaderMap,
    is_head: bool,
    label: &'static str,
) -> Option<Response> {
    let size = hit.meta.size;
    let mut headers = restore(&hit.meta.headers);
    let (cache_control, cors) = policy_for_resource(state, &hit.meta.resource);
    apply_cache_policy(&mut headers, StatusCode::OK, cache_control);
    if let Some(origin) = cors {
        apply_cors(&mut headers, origin);
    }
    mark(&mut headers, label);

    let etag = headers
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let last_modified = headers
        .get(header::LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    if let (Some(inm), Some(tag)) = (
        req.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()),
        etag.as_deref(),
    ) && etag_matches(inm, tag)
    {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NOT_MODIFIED;
        *resp.headers_mut() = headers;
        return Some(resp);
    }

    let range_allowed = match req.get(header::IF_RANGE).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(v) => Some(v) == etag.as_deref() || Some(v) == last_modified.as_deref(),
    };
    let range_header = req.get(header::RANGE).and_then(|v| v.to_str().ok());
    let range = if range_allowed {
        parse_range(range_header, size)
    } else {
        RangeRequest::Full
    };

    let (status, start, len) = match range {
        RangeRequest::Full => (StatusCode::OK, 0, size),
        RangeRequest::Partial { start, end } => {
            let value = format!("bytes {start}-{end}/{size}");
            headers.insert(header::CONTENT_RANGE, HeaderValue::from_str(&value).ok()?);
            (StatusCode::PARTIAL_CONTENT, start, end - start + 1)
        }
        RangeRequest::Unsatisfiable => {
            let mut resp = plain(StatusCode::RANGE_NOT_SATISFIABLE, "");
            resp.headers_mut().insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes */{size}")).ok()?,
            );
            return Some(resp);
        }
    };
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));

    let body = if is_head {
        if !hit.body.exists() {
            return None;
        }
        Body::empty()
    } else {
        let source = open_source(state, key, &hit).await?;
        Metrics::add(&state.metrics.bytes_from_disk, len);
        match source {
            Source::Memory(bytes) => {
                Body::from(bytes.slice(start as usize..(start + len) as usize))
            }
            Source::File(mut file) => {
                if start > 0 {
                    file.seek(SeekFrom::Start(start)).await.ok()?;
                }
                let capacity = (len as usize).clamp(8 * 1024, 256 * 1024);
                Body::from_stream(ReaderStream::with_capacity(file.take(len), capacity))
            }
        }
    };

    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    *resp.headers_mut() = headers;
    Some(resp)
}

#[allow(clippy::too_many_arguments)]
async fn pass_through(
    state: &AppState,
    url: &str,
    path_and_query: &str,
    key: &str,
    incoming: &HeaderMap,
    is_head: bool,
    cache_control: &str,
    cors: Option<&str>,
) -> Response {
    let cfg = &state.config;
    let permit = match state.acquire_upstream().await {
        Some(p) => p,
        None => {
            tracing::warn!(uri = %path_and_query, "upstream queue timeout");
            Metrics::inc(&state.metrics.errors);
            return busy();
        }
    };
    Metrics::inc(&state.metrics.bypass);

    let method = if is_head {
        reqwest::Method::HEAD
    } else {
        reqwest::Method::GET
    };
    let started = std::time::Instant::now();
    let upstream = match state
        .client
        .request(method, url)
        .headers(upstream_request_headers(
            incoming,
            &cfg.forward_header_prefixes,
            true,
        ))
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => {
            tracing::error!(uri = %path_and_query, error = %err, "upstream request failed");
            Metrics::inc(&state.metrics.errors);
            return plain(StatusCode::BAD_GATEWAY, "bad gateway\n");
        }
    };

    let status = upstream.status();
    if status == StatusCode::NOT_FOUND {
        state.negative.insert(key);
    }
    tracing::info!(
        uri = %path_and_query,
        status = status.as_u16(),
        length = ?upstream.content_length(),
        ttfb_ms = started.elapsed().as_millis() as u64,
        "pass through"
    );

    let mut headers = filter_response_headers(upstream.headers());
    apply_cache_policy(&mut headers, status, cache_control);
    if let Some(origin) = cors {
        apply_cors(&mut headers, origin);
    }
    mark(&mut headers, "BYPASS");

    let body = if is_head || status == StatusCode::NOT_MODIFIED {
        drop(permit);
        Body::empty()
    } else {
        let counter = state.metrics.clone();
        let stream = upstream.bytes_stream().map(move |chunk| {
            let _held = &permit;
            if let Ok(b) = &chunk {
                Metrics::add(&counter.bytes_from_upstream, b.len() as u64);
            }
            chunk
        });
        Body::from_stream(stream)
    };

    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    *resp.headers_mut() = headers;
    resp
}
