use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use serde::Serialize;

struct Entry {
    body: Bytes,
    resource: String,
    last: AtomicU64,
}

#[derive(Default)]
struct Inner {
    map: HashMap<String, Entry>,
    total: u64,
}

pub struct MemoryTier {
    max_total: u64,
    max_object: u64,
    tick: AtomicU64,
    inner: Mutex<Inner>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryStats {
    pub objects: usize,
    pub bytes: u64,
    pub max_bytes: u64,
    pub max_object_bytes: u64,
}

impl MemoryTier {
    pub fn new(max_total: u64, max_object: u64) -> Self {
        Self {
            max_total,
            max_object: max_object.min(max_total),
            tick: AtomicU64::new(0),
            inner: Mutex::new(Inner::default()),
        }
    }

    pub fn fits(&self, size: u64) -> bool {
        size > 0 && size <= self.max_object
    }

    pub fn get(&self, key: &str) -> Option<Bytes> {
        let inner = self.inner.lock().unwrap();
        let entry = inner.map.get(key)?;
        entry
            .last
            .store(self.tick.fetch_add(1, Ordering::Relaxed), Ordering::Relaxed);
        Some(entry.body.clone())
    }

    pub fn insert(&self, key: &str, resource: &str, body: Bytes) {
        let size = body.len() as u64;
        if !self.fits(size) {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if let Some(old) = inner.map.remove(key) {
            inner.total -= old.body.len() as u64;
        }
        inner.total += size;
        inner.map.insert(
            key.to_owned(),
            Entry {
                body,
                resource: resource.to_owned(),
                last: AtomicU64::new(self.tick.fetch_add(1, Ordering::Relaxed)),
            },
        );
        if inner.total > self.max_total {
            let target = self.max_total / 10 * 9;
            let mut order: Vec<(u64, String)> = inner
                .map
                .iter()
                .map(|(k, e)| (e.last.load(Ordering::Relaxed), k.clone()))
                .collect();
            order.sort_unstable();
            for (_, k) in order {
                if inner.total <= target {
                    break;
                }
                if let Some(e) = inner.map.remove(&k) {
                    inner.total -= e.body.len() as u64;
                }
            }
        }
    }

    pub fn remove(&self, key: &str) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(e) = inner.map.remove(key) {
            inner.total -= e.body.len() as u64;
        }
    }

    pub fn purge_resources(&self, resources: &[String]) {
        let mut inner = self.inner.lock().unwrap();
        let mut freed = 0;
        inner.map.retain(|_, e| {
            let keep = !resources.contains(&e.resource);
            if !keep {
                freed += e.body.len() as u64;
            }
            keep
        });
        inner.total -= freed;
    }

    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.map.clear();
        inner.total = 0;
    }

    pub fn stats(&self) -> MemoryStats {
        let inner = self.inner.lock().unwrap();
        MemoryStats {
            objects: inner.map.len(),
            bytes: inner.total,
            max_bytes: self.max_total,
            max_object_bytes: self.max_object,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_least_recent() {
        let m = MemoryTier::new(100, 40);
        m.insert("a", "r", Bytes::from(vec![0; 40]));
        m.insert("b", "r", Bytes::from(vec![0; 40]));
        m.get("a");
        m.insert("c", "s", Bytes::from(vec![0; 40]));
        assert!(m.get("a").is_some());
        assert!(m.get("b").is_none());
        assert!(m.get("c").is_some());
        m.insert("big", "r", Bytes::from(vec![0; 41]));
        assert!(m.get("big").is_none());
        m.purge_resources(&["s".to_owned()]);
        assert!(m.get("c").is_none());
        assert_eq!(m.stats().bytes, 40);
        m.clear();
        assert_eq!(m.stats().objects, 0);
    }
}
