use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::net::IpAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use serde::Deserialize;

use crate::allow::Allowlist;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GuardConfig {
    pub require_hash: bool,
    pub trusted_proxies: Vec<String>,
    pub client_ip_header: String,
    pub rate_limit_per_sec: f64,
    pub rate_limit_burst: f64,
    pub miss_limit_per_sec: f64,
    pub miss_limit_burst: f64,
    pub negative_ttl_secs: u64,
    pub negative_max_entries: usize,
    pub max_upstream_queue: usize,
    pub verify_hash: bool,
    pub known_hash_ttl_secs: u64,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            require_hash: true,
            trusted_proxies: vec![
                "127.0.0.0/8".into(),
                "::1/128".into(),
                "10.0.0.0/8".into(),
                "172.16.0.0/12".into(),
                "192.168.0.0/16".into(),
            ],
            client_ip_header: "cf-connecting-ip".into(),
            rate_limit_per_sec: 100.0,
            rate_limit_burst: 400.0,
            miss_limit_per_sec: 20.0,
            miss_limit_burst: 200.0,
            negative_ttl_secs: 30,
            negative_max_entries: 100_000,
            max_upstream_queue: 256,
            verify_hash: true,
            known_hash_ttl_secs: 120,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Canonical {
    Ok(String),
    Rejected,
}

fn is_hex(s: &str) -> bool {
    (8..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn canonical_path_and_query(path: &str, query: Option<&str>, require_hash: bool) -> Canonical {
    let hash = query.and_then(|q| {
        q.split('&')
            .filter_map(|pair| pair.split_once('=').or(Some((pair, ""))))
            .find(|(k, _)| *k == "hash")
            .map(|(_, v)| v)
    });
    match hash {
        Some(h) if is_hex(h) => Canonical::Ok(format!("{path}?hash={}", h.to_ascii_lowercase())),
        Some(_) => Canonical::Rejected,
        None if require_hash => Canonical::Rejected,
        None => Canonical::Ok(path.to_owned()),
    }
}

pub fn canonical_media_path_and_query(path: &str, query: Option<&str>) -> Canonical {
    let version = query.and_then(|q| {
        q.split('&')
            .filter_map(|pair| pair.split_once('=').or(Some((pair, ""))))
            .find(|(k, _)| *k == "v")
            .map(|(_, v)| v)
    });
    match version {
        Some(v)
            if !v.is_empty()
                && v.len() <= 64
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.') =>
        {
            Canonical::Ok(format!("{path}?v={v}"))
        }
        Some(_) => Canonical::Rejected,
        None => Canonical::Ok(path.to_owned()),
    }
}

pub fn requested_hash(path_and_query: &str) -> Option<&str> {
    path_and_query.split_once("?hash=").map(|(_, h)| h)
}

pub fn is_sha1_hex(h: &str) -> bool {
    h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

pub struct KnownHashes {
    ttl: Duration,
    entries: Mutex<HashMap<String, (String, Instant)>>,
}

impl KnownHashes {
    pub fn new(ttl_secs: u64) -> Self {
        Self {
            ttl: Duration::from_secs(ttl_secs),
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn is_known_wrong(&self, path: &str, hash: &str) -> bool {
        let map = self.entries.lock().unwrap();
        match map.get(path) {
            Some((known, at)) => known != hash && at.elapsed() < self.ttl,
            None => false,
        }
    }

    pub fn record(&self, path: &str, hash: &str) {
        let mut map = self.entries.lock().unwrap();
        if map.len() >= 200_000 {
            map.clear();
        }
        map.insert(path.to_owned(), (hash.to_owned(), Instant::now()));
    }

    pub fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }

    pub fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub fn client_ip(peer: IpAddr, headers: &HeaderMap, trusted: &Allowlist, header: &str) -> IpAddr {
    let peer = peer.to_canonical();
    if header.is_empty() || !trusted.allows_strict(peer) {
        return peer;
    }
    headers
        .get(header)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .and_then(|v| v.trim().parse::<IpAddr>().ok())
        .map(|ip| ip.to_canonical())
        .unwrap_or(peer)
}

#[derive(Clone, Copy)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

const SHARDS: usize = 32;
const MAX_TRACKED_PER_SHARD: usize = 8192;
const IDLE_FORGET: Duration = Duration::from_secs(600);

pub struct RateLimiter {
    rate: f64,
    burst: f64,
    shards: Vec<Mutex<HashMap<IpAddr, Bucket>>>,
}

impl RateLimiter {
    pub fn new(rate: f64, burst: f64) -> Self {
        Self {
            rate,
            burst: burst.max(1.0),
            shards: (0..SHARDS).map(|_| Mutex::new(HashMap::new())).collect(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.rate > 0.0
    }

    fn shard(&self, ip: &IpAddr) -> &Mutex<HashMap<IpAddr, Bucket>> {
        let mut h = DefaultHasher::new();
        ip.hash(&mut h);
        &self.shards[(h.finish() as usize) % SHARDS]
    }

    pub fn allow(&self, ip: IpAddr) -> bool {
        self.allow_at(ip, Instant::now())
    }

    pub fn allow_at(&self, ip: IpAddr, now: Instant) -> bool {
        if !self.enabled() {
            return true;
        }
        let mut map = self.shard(&ip).lock().unwrap();
        if map.len() >= MAX_TRACKED_PER_SHARD && !map.contains_key(&ip) {
            map.retain(|_, b| now.duration_since(b.last) < IDLE_FORGET);
            if map.len() >= MAX_TRACKED_PER_SHARD {
                map.clear();
            }
        }
        let bucket = map.entry(ip).or_insert(Bucket {
            tokens: self.burst,
            last: now,
        });
        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.rate).min(self.burst);
        bucket.last = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    pub fn tracked(&self) -> usize {
        self.shards.iter().map(|s| s.lock().unwrap().len()).sum()
    }
}

pub struct NegativeCache {
    ttl: Duration,
    max_entries: usize,
    entries: Mutex<HashMap<String, Instant>>,
}

impl NegativeCache {
    pub fn new(ttl_secs: u64, max_entries: usize) -> Self {
        Self {
            ttl: Duration::from_secs(ttl_secs),
            max_entries,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn enabled(&self) -> bool {
        !self.ttl.is_zero() && self.max_entries > 0
    }

    pub fn contains(&self, key: &str) -> bool {
        if !self.enabled() {
            return false;
        }
        let mut map = self.entries.lock().unwrap();
        match map.get(key) {
            Some(expires) if *expires > Instant::now() => true,
            Some(_) => {
                map.remove(key);
                false
            }
            None => false,
        }
    }

    pub fn insert(&self, key: &str) {
        if !self.enabled() {
            return;
        }
        let now = Instant::now();
        let mut map = self.entries.lock().unwrap();
        if map.len() >= self.max_entries {
            map.retain(|_, e| *e > now);
            if map.len() >= self.max_entries {
                map.clear();
            }
        }
        map.insert(key.to_owned(), now + self.ttl);
    }

    pub fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }

    pub fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub struct QueueSlot<'a> {
    counter: &'a AtomicUsize,
}

impl Drop for QueueSlot<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::Relaxed);
    }
}

pub fn enter_queue(counter: &AtomicUsize, max: usize) -> Option<QueueSlot<'_>> {
    let previous = counter.fetch_add(1, Ordering::Relaxed);
    if max > 0 && previous >= max {
        counter.fetch_sub(1, Ordering::Relaxed);
        return None;
    }
    Some(QueueSlot { counter })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_query() {
        assert_eq!(
            canonical_path_and_query("/f/a", Some("hash=ABCDEF0123&x=1"), true),
            Canonical::Ok("/f/a?hash=abcdef0123".into())
        );
        assert_eq!(
            canonical_path_and_query("/f/a", Some("x=1&hash=abcdef0123"), true),
            Canonical::Ok("/f/a?hash=abcdef0123".into())
        );
        assert_eq!(
            canonical_path_and_query("/f/a", None, true),
            Canonical::Rejected
        );
        assert_eq!(
            canonical_path_and_query("/f/a", Some("x=1"), true),
            Canonical::Rejected
        );
        assert_eq!(
            canonical_path_and_query("/f/a", Some("hash=zz"), false),
            Canonical::Rejected
        );
        assert_eq!(
            canonical_path_and_query("/f/a", Some("x=1"), false),
            Canonical::Ok("/f/a".into())
        );
    }

    #[test]
    fn token_bucket() {
        let rl = RateLimiter::new(1.0, 3.0);
        let ip: IpAddr = "1.2.3.4".parse().unwrap();
        let t0 = Instant::now();
        assert!(rl.allow_at(ip, t0));
        assert!(rl.allow_at(ip, t0));
        assert!(rl.allow_at(ip, t0));
        assert!(!rl.allow_at(ip, t0));
        assert!(rl.allow_at(ip, t0 + Duration::from_millis(1100)));
        assert!(rl.allow_at("5.6.7.8".parse().unwrap(), t0));
    }

    #[test]
    fn negative_cache_expires() {
        let n = NegativeCache::new(30, 2);
        n.insert("a");
        assert!(n.contains("a"));
        assert!(!n.contains("b"));
        n.insert("b");
        n.insert("c");
        assert!(n.len() <= 2);
        n.clear();
        assert!(!n.contains("c"));
    }

    #[test]
    fn queue_cap() {
        let c = AtomicUsize::new(0);
        let a = enter_queue(&c, 2);
        let b = enter_queue(&c, 2);
        assert!(a.is_some() && b.is_some());
        assert!(enter_queue(&c, 2).is_none());
        drop(a);
        assert!(enter_queue(&c, 2).is_some());
    }
}
