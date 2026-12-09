use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::guard::GuardConfig;

pub const ADMIN_TOKEN_ENV: &str = "FIVEM_ORIGIN_ADMIN_TOKEN";
pub const CLOUDFLARE_TOKEN_ENV: &str = "CLOUDFLARE_API_TOKEN";
pub const CLOUDFLARE_ZONE_ENV: &str = "CLOUDFLARE_ZONE_ID";
pub const UPSTREAM_ENV: &str = "FIVEM_ORIGIN_UPSTREAM";

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub listen: SocketAddr,
    pub admin_listen: Option<SocketAddr>,
    pub admin_token: String,
    pub upstream: String,
    pub path_prefix: String,
    pub upstream_strip_prefix: bool,
    pub cache_control: String,
    pub allow: Vec<String>,
    pub max_upstream_concurrency: usize,
    pub queue_timeout_secs: u64,
    pub coalesce_wait_secs: u64,
    pub upstream_connect_timeout_secs: u64,
    pub upstream_response_timeout_secs: u64,
    pub forward_header_prefixes: Vec<String>,
    pub log_request_headers: bool,
    pub cache: CacheConfig,
    pub cloudflare: CloudflareConfig,
    pub guard: GuardConfig,
    pub media: MediaConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MediaConfig {
    pub enabled: bool,
    pub path_prefix: String,
    pub upstream: String,
    pub upstream_strip_prefix: bool,
    pub cache_control: String,
    pub cors_allow_origin: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheConfig {
    pub enabled: bool,
    pub dir: PathBuf,
    pub max_size_mb: u64,
    pub max_object_mb: u64,
    pub memory_mb: u64,
    pub memory_object_kb: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PurgeMode {
    None,
    Prefix,
    Urls,
    Everything,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CloudflareConfig {
    pub mode: PurgeMode,
    pub zone_id: String,
    pub api_token: String,
    pub public_host: String,
    pub api_base: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: "0.0.0.0:8880".parse().unwrap(),
            admin_listen: None,
            admin_token: String::new(),
            upstream: "http://127.0.0.1:30120".into(),
            path_prefix: "/files".into(),
            upstream_strip_prefix: true,
            cache_control: "public, max-age=31536000".into(),
            allow: Vec::new(),
            max_upstream_concurrency: 32,
            queue_timeout_secs: 30,
            coalesce_wait_secs: 120,
            upstream_connect_timeout_secs: 5,
            upstream_response_timeout_secs: 30,
            forward_header_prefixes: vec!["x-citizenfx".into(), "x-cfx".into()],
            log_request_headers: false,
            cache: CacheConfig::default(),
            cloudflare: CloudflareConfig::default(),
            guard: GuardConfig::default(),
            media: MediaConfig::default(),
        }
    }
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            path_prefix: "/media".into(),
            upstream: "http://10.0.0.70:8882".into(),
            upstream_strip_prefix: true,
            cache_control: "public, max-age=31536000".into(),
            cors_allow_origin: "*".into(),
        }
    }
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            dir: "/var/cache/fivem-origin".into(),
            max_size_mb: 20 * 1024,
            max_object_mb: 4 * 1024,
            memory_mb: 512,
            memory_object_kb: 2048,
        }
    }
}

impl Default for CloudflareConfig {
    fn default() -> Self {
        Self {
            mode: PurgeMode::None,
            zone_id: String::new(),
            api_token: String::new(),
            public_host: String::new(),
            api_base: "https://api.cloudflare.com/client/v4".into(),
        }
    }
}

impl CacheConfig {
    pub fn max_size_bytes(&self) -> u64 {
        self.max_size_mb.saturating_mul(1024 * 1024)
    }

    pub fn max_object_bytes(&self) -> u64 {
        self.max_object_mb.saturating_mul(1024 * 1024)
    }

    pub fn memory_bytes(&self) -> u64 {
        self.memory_mb.saturating_mul(1024 * 1024)
    }

    pub fn memory_object_bytes(&self) -> u64 {
        self.memory_object_kb.saturating_mul(1024)
    }
}

impl Config {
    pub fn load(path: Option<&str>) -> Result<Self> {
        let mut config: Config = match path {
            Some(p) => {
                let text = std::fs::read_to_string(p).with_context(|| format!("reading {p}"))?;
                toml::from_str(&text).with_context(|| format!("parsing {p}"))?
            }
            None => Config::default(),
        };
        config.apply_env(|k| std::env::var(k).ok());
        config.validate()?;
        Ok(config)
    }

    pub fn apply_env(&mut self, get: impl Fn(&str) -> Option<String>) {
        let non_empty = |k: &str| get(k).filter(|v| !v.trim().is_empty());
        if let Some(v) = non_empty(ADMIN_TOKEN_ENV) {
            self.admin_token = v;
        }
        if let Some(v) = non_empty(CLOUDFLARE_TOKEN_ENV) {
            self.cloudflare.api_token = v;
        }
        if let Some(v) = non_empty(CLOUDFLARE_ZONE_ENV) {
            self.cloudflare.zone_id = v;
        }
        if let Some(v) = non_empty(UPSTREAM_ENV) {
            self.upstream = v;
        }
    }

    pub fn validate(&self) -> Result<()> {
        if !self.path_prefix.starts_with('/') || self.path_prefix.ends_with('/') {
            bail!("path_prefix must start with '/' and must not end with '/'");
        }
        if !(self.upstream.starts_with("http://") || self.upstream.starts_with("https://")) {
            bail!("upstream must be an http:// or https:// URL");
        }
        if self.max_upstream_concurrency == 0 {
            bail!("max_upstream_concurrency must be at least 1");
        }
        if self.forward_header_prefixes.iter().any(String::is_empty) {
            bail!("forward_header_prefixes must not contain empty strings");
        }
        if self.admin_listen.is_some() && self.admin_token.len() < 16 {
            bail!(
                "admin_listen requires admin_token (or {ADMIN_TOKEN_ENV}) with at least 16 characters"
            );
        }
        if self.cache.enabled && (self.cache.max_size_mb == 0 || self.cache.max_object_mb == 0) {
            bail!("cache.max_size_mb and cache.max_object_mb must be greater than 0");
        }
        let g = &self.guard;
        if g.rate_limit_per_sec < 0.0 || g.miss_limit_per_sec < 0.0 {
            bail!("guard limits must not be negative");
        }
        let cf = &self.cloudflare;
        if cf.mode != PurgeMode::None {
            if cf.zone_id.is_empty() || cf.api_token.is_empty() {
                bail!(
                    "cloudflare.mode requires zone_id and api_token ({CLOUDFLARE_ZONE_ENV}, {CLOUDFLARE_TOKEN_ENV})"
                );
            }
            if cf.public_host.is_empty() || cf.public_host.contains('/') {
                bail!("cloudflare.public_host must be a bare hostname like cdn.example.com");
            }
        }
        let media = &self.media;
        if media.enabled {
            if !media.path_prefix.starts_with('/') || media.path_prefix.ends_with('/') {
                bail!("media.path_prefix must start with '/' and must not end with '/'");
            }
            if media.path_prefix == self.path_prefix {
                bail!("media.path_prefix must differ from path_prefix");
            }
            if !(media.upstream.starts_with("http://") || media.upstream.starts_with("https://")) {
                bail!("media.upstream must be an http:// or https:// URL");
            }
        }
        Ok(())
    }
}
