pub mod admin;
pub mod allow;
pub mod cache;
pub mod config;
pub mod fill;
pub mod guard;
pub mod headers;
pub mod media_serve;
pub mod memory;
pub mod metrics;
pub mod paths;
pub mod proxy;
pub mod purge;
pub mod range;

use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use axum::Router;
use axum::routing::get;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

use guard::{KnownHashes, NegativeCache, RateLimiter, enter_queue};

pub use allow::Allowlist;
pub use cache::DiskCache;
pub use config::Config;
pub use metrics::Metrics;
pub use purge::CloudflarePurger;

pub struct AppState {
    pub config: Config,
    pub client: reqwest::Client,
    pub allowlist: Allowlist,
    pub permits: Arc<Semaphore>,
    pub cache: Option<Arc<DiskCache>>,
    pub inflight: Mutex<HashMap<String, watch::Receiver<Option<bool>>>>,
    pub purger: Option<CloudflarePurger>,
    pub metrics: Arc<Metrics>,
    pub trusted: Allowlist,
    pub limiter_all: RateLimiter,
    pub limiter_miss: RateLimiter,
    pub negative: NegativeCache,
    pub upstream_waiting: AtomicUsize,
    pub memory: Option<memory::MemoryTier>,
    pub known_hashes: KnownHashes,
}

impl AppState {
    pub fn new(config: Config) -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent("fivem-origin")
            .connect_timeout(Duration::from_secs(config.upstream_connect_timeout_secs))
            .read_timeout(Duration::from_secs(config.upstream_response_timeout_secs))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .pool_max_idle_per_host(config.max_upstream_concurrency)
            .build()?;
        let allowlist = Allowlist::from_entries(&config.allow)?;
        let cache = if config.cache.enabled {
            Some(Arc::new(DiskCache::open(
                &config.cache.dir,
                config.cache.max_size_bytes(),
                config.cache.max_object_bytes(),
            )?))
        } else {
            None
        };
        let purger = CloudflarePurger::new(config.cloudflare.clone(), config.path_prefix.clone())?;
        let permits = Arc::new(Semaphore::new(config.max_upstream_concurrency));
        let g = &config.guard;
        let trusted = Allowlist::from_entries(&g.trusted_proxies)?;
        let limiter_all = RateLimiter::new(g.rate_limit_per_sec, g.rate_limit_burst);
        let limiter_miss = RateLimiter::new(g.miss_limit_per_sec, g.miss_limit_burst);
        let config_known_ttl = g.known_hash_ttl_secs;
        let negative = NegativeCache::new(g.negative_ttl_secs, g.negative_max_entries);
        let memory = (config.cache.enabled && config.cache.memory_mb > 0).then(|| {
            memory::MemoryTier::new(
                config.cache.memory_bytes(),
                config.cache.memory_object_bytes(),
            )
        });
        Ok(Self {
            config,
            client,
            allowlist,
            permits,
            cache,
            inflight: Mutex::new(HashMap::new()),
            purger,
            metrics: Arc::new(Metrics::new()),
            trusted,
            limiter_all,
            limiter_miss,
            negative,
            upstream_waiting: AtomicUsize::new(0),
            memory,
            known_hashes: KnownHashes::new(config_known_ttl),
        })
    }

    pub async fn acquire_upstream(&self) -> Option<OwnedSemaphorePermit> {
        let _slot = enter_queue(&self.upstream_waiting, self.config.guard.max_upstream_queue)?;
        tokio::time::timeout(
            Duration::from_secs(self.config.queue_timeout_secs),
            self.permits.clone().acquire_owned(),
        )
        .await
        .ok()?
        .ok()
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .fallback(proxy::handle)
        .with_state(state)
}

pub fn admin_router(state: Arc<AppState>) -> Router {
    admin::router(state)
}
