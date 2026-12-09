use std::time::Duration;

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::{CloudflareConfig, PurgeMode};
use crate::paths::RESOURCES_SEGMENT;

const MAX_ITEMS_PER_REQUEST: usize = 100;

pub enum Scope<'a> {
    All,
    Resources(&'a [String]),
    Prefixes(&'a [String]),
}

pub struct CloudflarePurger {
    client: reqwest::Client,
    config: CloudflareConfig,
    path_prefix: String,
}

#[derive(Deserialize)]
struct ApiResponse {
    success: bool,
    #[serde(default)]
    errors: Vec<Value>,
}

impl CloudflarePurger {
    pub fn new(config: CloudflareConfig, path_prefix: String) -> Result<Option<Self>> {
        if config.mode == PurgeMode::None {
            return Ok(None);
        }
        let client = reqwest::Client::builder()
            .user_agent("fivem-origin")
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Some(Self {
            client,
            config,
            path_prefix,
        }))
    }

    pub fn mode(&self) -> PurgeMode {
        self.config.mode
    }

    pub fn bodies(&self, scope: &Scope<'_>, removed_urls: &[String]) -> Vec<Value> {
        let host = &self.config.public_host;
        let prefix = &self.path_prefix;
        match self.config.mode {
            PurgeMode::None => Vec::new(),
            PurgeMode::Everything => vec![json!({ "purge_everything": true })],
            PurgeMode::Prefix => {
                let prefixes: Vec<String> = match scope {
                    Scope::All => vec![format!("{host}{prefix}/"), format!("{host}/media/")],
                    Scope::Resources(list) => list
                        .iter()
                        .map(|r| {
                            if let Some(rest) = r.strip_prefix("media/") {
                                format!("{host}/media/{rest}/")
                            } else if r == "media" {
                                format!("{host}/media/")
                            } else {
                                format!("{host}{prefix}/{RESOURCES_SEGMENT}/{r}/")
                            }
                        })
                        .collect(),
                    Scope::Prefixes(list) => list
                        .iter()
                        .map(|p| {
                            let clean = p.trim().trim_start_matches('/').trim_end_matches('/');
                            if clean.is_empty() {
                                format!("{host}/")
                            } else {
                                format!("{host}/{clean}/")
                            }
                        })
                        .collect(),
                };
                prefixes
                    .chunks(MAX_ITEMS_PER_REQUEST)
                    .map(|c| json!({ "prefixes": c }))
                    .collect()
            }
            PurgeMode::Urls => {
                let files: Vec<String> = removed_urls
                    .iter()
                    .map(|u| format!("https://{host}{u}"))
                    .collect();
                files
                    .chunks(MAX_ITEMS_PER_REQUEST)
                    .map(|c| json!({ "files": c }))
                    .collect()
            }
        }
    }

    pub async fn purge(&self, scope: &Scope<'_>, removed_urls: &[String]) -> Result<usize> {
        let url = format!(
            "{}/zones/{}/purge_cache",
            self.config.api_base.trim_end_matches('/'),
            self.config.zone_id
        );
        let bodies = self.bodies(scope, removed_urls);
        for body in &bodies {
            let resp = self
                .client
                .post(&url)
                .bearer_auth(&self.config.api_token)
                .json(body)
                .send()
                .await?;
            let status = resp.status();
            let text = resp.text().await?;
            let parsed: Option<ApiResponse> = serde_json::from_str(&text).ok();
            match parsed {
                Some(r) if r.success && status.is_success() => {}
                Some(r) => bail!(
                    "cloudflare purge failed ({status}): {}",
                    Value::from(r.errors)
                ),
                None => bail!(
                    "cloudflare purge failed ({status}): {}",
                    text.chars().take(300).collect::<String>()
                ),
            }
        }
        Ok(bodies.len())
    }
}
