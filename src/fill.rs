use std::sync::Arc;

use axum::http::{HeaderMap, StatusCode, header};
use bytes::Bytes;
use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, watch};

use crate::AppState;
use crate::cache::{Generation, Meta, now_secs};
use crate::headers::{filter_response_headers, storable};
use crate::metrics::Metrics;
use sha1::{Digest, Sha1};

pub enum FillMsg {
    Head {
        status: StatusCode,
        headers: HeaderMap,
    },
    Chunk(Bytes),
    Abort,
    Busy,
    BadGateway,
}

pub struct FillJob {
    pub key: String,
    pub url: String,
    pub path_and_query: String,
    pub resource: String,
    pub headers: HeaderMap,
    pub generation: Generation,
    pub path: String,
    pub expected_hash: Option<String>,
}

pub enum Join {
    Leader(mpsc::Receiver<FillMsg>),
    Follower(watch::Receiver<Option<bool>>),
}

pub fn join(state: &Arc<AppState>, job: FillJob) -> Join {
    let mut inflight = state.inflight.lock().unwrap();
    if let Some(rx) = inflight.get(&job.key) {
        return Join::Follower(rx.clone());
    }
    let (done_tx, done_rx) = watch::channel(None);
    inflight.insert(job.key.clone(), done_rx);
    drop(inflight);
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(run(state.clone(), job, Some(tx), done_tx));
    Join::Leader(rx)
}

pub fn is_inflight(state: &AppState, key: &str) -> bool {
    state.inflight.lock().unwrap().contains_key(key)
}

pub fn start_background(state: &Arc<AppState>, job: FillJob) {
    spawn_or_follow(state, job);
}

pub fn spawn_or_follow(state: &Arc<AppState>, job: FillJob) -> watch::Receiver<Option<bool>> {
    let mut inflight = state.inflight.lock().unwrap();
    if let Some(rx) = inflight.get(&job.key) {
        return rx.clone();
    }
    let (done_tx, done_rx) = watch::channel(None);
    inflight.insert(job.key.clone(), done_rx.clone());
    drop(inflight);
    tokio::spawn(run(state.clone(), job, None, done_tx));
    done_rx
}

struct InflightGuard {
    state: Arc<AppState>,
    key: String,
    done: watch::Sender<Option<bool>>,
    cached: bool,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        self.state.inflight.lock().unwrap().remove(&self.key);
        self.done.send_replace(Some(self.cached));
    }
}

async fn run(
    state: Arc<AppState>,
    job: FillJob,
    tx: Option<mpsc::Sender<FillMsg>>,
    done: watch::Sender<Option<bool>>,
) {
    let mut guard = InflightGuard {
        state: state.clone(),
        key: job.key.clone(),
        done,
        cached: false,
    };
    guard.cached = fill(&state, &job, tx).await;
}

async fn send(tx: &mut Option<mpsc::Sender<FillMsg>>, msg: FillMsg) {
    if let Some(t) = tx
        && t.send(msg).await.is_err()
    {
        *tx = None;
    }
}

fn upstream_allows_store(headers: &HeaderMap) -> bool {
    let Some(cc) = headers
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
    else {
        return true;
    };
    let cc = cc.to_ascii_lowercase();
    !(cc.contains("no-store") || cc.contains("private"))
}

async fn fill(state: &Arc<AppState>, job: &FillJob, mut tx: Option<mpsc::Sender<FillMsg>>) -> bool {
    let Some(cache) = state.cache.as_ref() else {
        return false;
    };

    let _permit = match state.acquire_upstream().await {
        Some(p) => p,
        None => {
            tracing::warn!(uri = %job.path_and_query, "fill queue timeout");
            send(&mut tx, FillMsg::Busy).await;
            return false;
        }
    };

    let started = std::time::Instant::now();
    let response = match state
        .client
        .get(&job.url)
        .headers(job.headers.clone())
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => {
            tracing::error!(uri = %job.path_and_query, error = %err, "fill upstream request failed");
            send(&mut tx, FillMsg::BadGateway).await;
            return false;
        }
    };

    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        state.negative.insert(&job.key);
    }
    let headers = filter_response_headers(response.headers());
    let length = response.content_length();
    let mut store = status == StatusCode::OK
        && upstream_allows_store(&headers)
        && length.is_none_or(|l| l <= cache.max_object());

    tracing::info!(
        uri = %job.path_and_query,
        status = status.as_u16(),
        length = ?length,
        store,
        ttfb_ms = started.elapsed().as_millis() as u64,
        "fill"
    );

    send(
        &mut tx,
        FillMsg::Head {
            status,
            headers: headers.clone(),
        },
    )
    .await;

    let tmp = cache.tmp_path();
    let mut file = if store {
        match tokio::fs::File::create(&tmp).await {
            Ok(f) => Some(tokio::io::BufWriter::with_capacity(256 * 1024, f)),
            Err(err) => {
                tracing::warn!(error = %err, "cannot create cache temp file");
                store = false;
                None
            }
        }
    } else {
        None
    };

    let mut written: u64 = 0;
    let mut hasher = job.expected_hash.as_ref().map(|_| Sha1::new());
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(c) => c,
            Err(err) => {
                tracing::error!(uri = %job.path_and_query, error = %err, "fill upstream body failed");
                send(&mut tx, FillMsg::Abort).await;
                drop(file);
                tokio::fs::remove_file(&tmp).await.ok();
                return false;
            }
        };
        written += chunk.len() as u64;
        if let Some(h) = hasher.as_mut() {
            h.update(&chunk);
        }
        Metrics::add(&state.metrics.bytes_from_upstream, chunk.len() as u64);
        if let Some(f) = file.as_mut() {
            let too_big = written > cache.max_object();
            if too_big || f.write_all(&chunk).await.is_err() {
                file = None;
                store = false;
                tokio::fs::remove_file(&tmp).await.ok();
            }
        }
        send(&mut tx, FillMsg::Chunk(chunk)).await;
        if tx.is_none() && !store && hasher.is_none() {
            return false;
        }
    }

    if let (Some(h), Some(expected)) = (hasher, job.expected_hash.as_deref())
        && status == StatusCode::OK
    {
        let actual = hex::encode(h.finalize());
        state.known_hashes.record(&job.path, &actual);
        if actual != expected {
            Metrics::inc(&state.metrics.hash_mismatches);
            state.negative.insert(&job.key);
            tracing::warn!(uri = %job.path_and_query, %actual, "hash mismatch, not stored");
            send(&mut tx, FillMsg::Abort).await;
            drop(file);
            tokio::fs::remove_file(&tmp).await.ok();
            return false;
        }
    }

    let Some(mut f) = file else {
        return false;
    };
    let complete = length.is_none_or(|l| l == written);
    if !complete || f.flush().await.is_err() {
        drop(f);
        tokio::fs::remove_file(&tmp).await.ok();
        return false;
    }
    drop(f);

    let meta = Meta {
        url: job.path_and_query.clone(),
        resource: job.resource.clone(),
        status: status.as_u16(),
        headers: storable(&headers),
        size: written,
        stored_at: now_secs(),
    };
    match cache.commit(&job.key, meta, &tmp, job.generation) {
        Ok(true) => {
            Metrics::inc(&state.metrics.objects_stored);
            tracing::info!(uri = %job.path_and_query, size = written, "cached");
            true
        }
        Ok(false) => {
            tracing::info!(uri = %job.path_and_query, "discarded, purged during fill");
            false
        }
        Err(err) => {
            tracing::warn!(uri = %job.path_and_query, error = %err, "cache commit failed");
            std::fs::remove_file(&tmp).ok();
            false
        }
    }
}
