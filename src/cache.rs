use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Meta {
    pub url: String,
    pub resource: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub size: u64,
    pub stored_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Generation {
    global: u64,
    resource: u64,
}

struct Entry {
    meta: Meta,
    last_access: u64,
}

#[derive(Default)]
struct Index {
    entries: HashMap<String, Entry>,
    total: u64,
    global_generation: u64,
    resource_generations: HashMap<String, u64>,
}

impl Index {
    fn generation(&self, resource: &str) -> Generation {
        Generation {
            global: self.global_generation,
            resource: self
                .resource_generations
                .get(resource)
                .copied()
                .unwrap_or(0),
        }
    }

    fn remove(&mut self, key: &str) -> Option<Meta> {
        let entry = self.entries.remove(key)?;
        self.total = self.total.saturating_sub(entry.meta.size);
        Some(entry.meta)
    }
}

pub struct Hit {
    pub meta: Meta,
    pub body: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResourceUsage {
    pub name: String,
    pub objects: usize,
    pub bytes: u64,
    pub last_access: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub objects: usize,
    pub bytes: u64,
    pub max_bytes: u64,
    pub resources: usize,
}

pub struct DiskCache {
    dir: PathBuf,
    max_total: u64,
    max_object: u64,
    index: Mutex<Index>,
    tmp_counter: AtomicU64,
}

pub fn now_secs() -> u64 {
    now_millis() / 1000
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl DiskCache {
    pub fn open(dir: &Path, max_total: u64, max_object: u64) -> Result<Self> {
        let objects = dir.join("objects");
        let tmp = dir.join("tmp");
        std::fs::create_dir_all(&objects)
            .with_context(|| format!("creating {}", objects.display()))?;
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).ok();
        }
        std::fs::create_dir_all(&tmp)?;

        let cache = Self {
            dir: dir.to_path_buf(),
            max_total,
            max_object,
            index: Mutex::new(Index::default()),
            tmp_counter: AtomicU64::new(0),
        };
        cache.load_index()?;
        let victims = cache.collect_evictions();
        cache.delete_files(&victims);
        Ok(cache)
    }

    pub fn max_object(&self) -> u64 {
        self.max_object
    }

    fn object_dir(&self, key: &str) -> PathBuf {
        self.dir.join("objects").join(&key[..2])
    }

    fn body_path(&self, key: &str) -> PathBuf {
        self.object_dir(key).join(format!("{key}.body"))
    }

    fn meta_path(&self, key: &str) -> PathBuf {
        self.object_dir(key).join(format!("{key}.meta"))
    }

    pub fn tmp_path(&self) -> PathBuf {
        let n = self.tmp_counter.fetch_add(1, Ordering::Relaxed);
        self.dir
            .join("tmp")
            .join(format!("{}-{n}.part", std::process::id()))
    }

    fn load_index(&self) -> Result<()> {
        let mut index = self.index.lock().unwrap();
        for shard in std::fs::read_dir(self.dir.join("objects"))? {
            let shard = shard?.path();
            if !shard.is_dir() {
                continue;
            }
            for file in std::fs::read_dir(&shard)? {
                let path = file?.path();
                if path.extension().and_then(|e| e.to_str()) != Some("meta") {
                    continue;
                }
                let Some(key) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
                    continue;
                };
                let body = self.body_path(&key);
                let meta = std::fs::read(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Meta>(&b).ok());
                let body_len = std::fs::metadata(&body).map(|m| m.len()).ok();
                match (meta, body_len) {
                    (Some(meta), Some(len)) if len == meta.size => {
                        index.total += meta.size;
                        let last_access = meta.stored_at.saturating_mul(1000);
                        index.entries.insert(key, Entry { meta, last_access });
                    }
                    _ => {
                        std::fs::remove_file(&path).ok();
                        std::fs::remove_file(&body).ok();
                    }
                }
            }
            for file in std::fs::read_dir(&shard)? {
                let path = file?.path();
                if path.extension().and_then(|e| e.to_str()) == Some("body")
                    && !path.with_extension("meta").exists()
                {
                    std::fs::remove_file(&path).ok();
                }
            }
        }
        tracing::info!(
            objects = index.entries.len(),
            bytes = index.total,
            "disk cache loaded"
        );
        Ok(())
    }

    pub fn lookup(&self, key: &str) -> Option<Hit> {
        let mut index = self.index.lock().unwrap();
        let entry = index.entries.get_mut(key)?;
        entry.last_access = now_millis();
        Some(Hit {
            meta: entry.meta.clone(),
            body: self.body_path(key),
        })
    }

    pub fn forget(&self, key: &str) {
        let removed = self.index.lock().unwrap().remove(key);
        if removed.is_some() {
            self.delete_files(&[key.to_owned()]);
        }
    }

    pub fn generation(&self, resource: &str) -> Generation {
        self.index.lock().unwrap().generation(resource)
    }

    pub fn commit(
        &self,
        key: &str,
        meta: Meta,
        tmp: &Path,
        generation: Generation,
    ) -> Result<bool> {
        if meta.size > self.max_object {
            std::fs::remove_file(tmp).ok();
            return Ok(false);
        }
        {
            let mut index = self.index.lock().unwrap();
            if index.generation(&meta.resource) != generation {
                drop(index);
                std::fs::remove_file(tmp).ok();
                return Ok(false);
            }
            std::fs::create_dir_all(self.object_dir(key))?;
            let meta_tmp = tmp.with_extension("meta");
            std::fs::write(&meta_tmp, serde_json::to_vec(&meta)?)?;
            std::fs::rename(tmp, self.body_path(key))?;
            std::fs::rename(&meta_tmp, self.meta_path(key))?;
            index.remove(key);
            index.total += meta.size;
            index.entries.insert(
                key.to_owned(),
                Entry {
                    meta,
                    last_access: now_millis(),
                },
            );
        }
        let victims = self.collect_evictions();
        self.delete_files(&victims);
        Ok(true)
    }

    fn collect_evictions(&self) -> Vec<String> {
        let mut index = self.index.lock().unwrap();
        if index.total <= self.max_total {
            return Vec::new();
        }
        let mut order: Vec<(u64, String)> = index
            .entries
            .iter()
            .map(|(k, e)| (e.last_access, k.clone()))
            .collect();
        order.sort_unstable();
        let mut victims = Vec::new();
        for (_, key) in order {
            if index.total <= self.max_total {
                break;
            }
            if let Some(meta) = index.remove(&key) {
                tracing::info!(url = %meta.url, size = meta.size, "evicted");
                victims.push(key);
            }
        }
        victims
    }

    fn delete_files(&self, keys: &[String]) {
        for key in keys {
            std::fs::remove_file(self.meta_path(key)).ok();
            std::fs::remove_file(self.body_path(key)).ok();
        }
    }

    pub fn purge_resources(&self, resources: &[String]) -> Vec<Meta> {
        let (keys, removed) = {
            let mut index = self.index.lock().unwrap();
            for r in resources {
                *index.resource_generations.entry(r.clone()).or_insert(0) += 1;
            }
            let keys: Vec<String> = index
                .entries
                .iter()
                .filter(|(_, e)| resources.contains(&e.meta.resource))
                .map(|(k, _)| k.clone())
                .collect();
            let removed: Vec<Meta> = keys.iter().filter_map(|k| index.remove(k)).collect();
            (keys, removed)
        };
        self.delete_files(&keys);
        removed
    }

    pub fn purge_all(&self) -> Vec<Meta> {
        let (keys, removed) = {
            let mut index = self.index.lock().unwrap();
            index.global_generation += 1;
            let keys: Vec<String> = index.entries.keys().cloned().collect();
            let removed: Vec<Meta> = keys.iter().filter_map(|k| index.remove(k)).collect();
            (keys, removed)
        };
        self.delete_files(&keys);
        removed
    }

    pub fn resource_usage(&self) -> Vec<ResourceUsage> {
        let index = self.index.lock().unwrap();
        let mut map: HashMap<&str, ResourceUsage> = HashMap::new();
        for entry in index.entries.values() {
            let usage = map
                .entry(entry.meta.resource.as_str())
                .or_insert_with(|| ResourceUsage {
                    name: entry.meta.resource.clone(),
                    objects: 0,
                    bytes: 0,
                    last_access: 0,
                });
            usage.objects += 1;
            usage.bytes += entry.meta.size;
            usage.last_access = usage.last_access.max(entry.last_access / 1000);
        }
        let mut list: Vec<ResourceUsage> = map.into_values().collect();
        list.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
        list
    }

    pub fn stats(&self) -> Stats {
        let index = self.index.lock().unwrap();
        let mut resources: Vec<&str> = index
            .entries
            .values()
            .map(|e| e.meta.resource.as_str())
            .collect();
        resources.sort_unstable();
        resources.dedup();
        Stats {
            objects: index.entries.len(),
            bytes: index.total,
            max_bytes: self.max_total,
            resources: resources.len(),
        }
    }
}
