use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::cache::now_secs;

#[derive(Default)]
pub struct Metrics {
    pub requests: AtomicU64,
    pub hits: AtomicU64,
    pub memory_hits: AtomicU64,
    pub misses: AtomicU64,
    pub coalesced: AtomicU64,
    pub bypass: AtomicU64,
    pub rejected: AtomicU64,
    pub errors: AtomicU64,
    pub bytes_from_disk: AtomicU64,
    pub bytes_from_upstream: AtomicU64,
    pub objects_stored: AtomicU64,
    pub purges: AtomicU64,
    pub rate_limited: AtomicU64,
    pub negative_hits: AtomicU64,
    pub hash_mismatches: AtomicU64,
    started_at: AtomicU64,
    last_purge: Mutex<Option<LastPurge>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LastPurge {
    pub at: u64,
    pub scope: String,
    pub objects: usize,
    pub bytes: u64,
    pub cloudflare_ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrafficSnapshot {
    pub started_at: u64,
    pub uptime_secs: u64,
    pub requests: u64,
    pub hits: u64,
    pub memory_hits: u64,
    pub misses: u64,
    pub coalesced: u64,
    pub bypass: u64,
    pub rejected: u64,
    pub errors: u64,
    pub hit_ratio: f64,
    pub bytes_from_disk: u64,
    pub bytes_from_upstream: u64,
    pub objects_stored: u64,
    pub purges: u64,
    pub rate_limited: u64,
    pub negative_hits: u64,
    pub hash_mismatches: u64,
    pub last_purge: Option<LastPurge>,
}

impl Metrics {
    pub fn new() -> Self {
        let m = Self::default();
        m.started_at.store(now_secs(), Ordering::Relaxed);
        m
    }

    pub fn inc(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add(counter: &AtomicU64, value: u64) {
        counter.fetch_add(value, Ordering::Relaxed);
    }

    pub fn record_purge(&self, purge: LastPurge) {
        Self::inc(&self.purges);
        *self.last_purge.lock().unwrap() = Some(purge);
    }

    pub fn snapshot(&self) -> TrafficSnapshot {
        let load = |c: &AtomicU64| c.load(Ordering::Relaxed);
        let hits = load(&self.hits) + load(&self.coalesced);
        let misses = load(&self.misses);
        let served = hits + misses + load(&self.bypass);
        let started_at = load(&self.started_at);
        TrafficSnapshot {
            started_at,
            uptime_secs: now_secs().saturating_sub(started_at),
            requests: load(&self.requests),
            hits: load(&self.hits),
            memory_hits: load(&self.memory_hits),
            misses,
            coalesced: load(&self.coalesced),
            bypass: load(&self.bypass),
            rejected: load(&self.rejected),
            errors: load(&self.errors),
            hit_ratio: if served == 0 {
                0.0
            } else {
                hits as f64 / served as f64
            },
            bytes_from_disk: load(&self.bytes_from_disk),
            bytes_from_upstream: load(&self.bytes_from_upstream),
            objects_stored: load(&self.objects_stored),
            purges: load(&self.purges),
            rate_limited: load(&self.rate_limited),
            negative_hits: load(&self.negative_hits),
            hash_mismatches: load(&self.hash_mismatches),
            last_purge: self.last_purge.lock().unwrap().clone(),
        }
    }
}
