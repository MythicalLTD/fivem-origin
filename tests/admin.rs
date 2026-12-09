mod common;

use std::sync::atomic::Ordering;

use common::*;
use fivem_origin::config::PurgeMode;
use serde_json::{Value, json};

async fn setup(mode: PurgeMode, dir: &std::path::Path) -> (Proxy, std::sync::Arc<CloudflareMock>) {
    let (upstream, _) = spawn_upstream().await;
    let (cf_url, cf) = spawn_cloudflare().await;
    let mut config = base_config(&upstream, Some(dir));
    config.cloudflare.mode = mode;
    config.cloudflare.zone_id = "zone123".into();
    config.cloudflare.api_token = "cf-token".into();
    config.cloudflare.public_host = "cdn.example.com".into();
    config.cloudflare.api_base = cf_url;
    (spawn_proxy(config).await, cf)
}

async fn purge(p: &Proxy, body: Value) -> reqwest::Response {
    client()
        .post(format!("{}/purge", p.admin))
        .bearer_auth(ADMIN_TOKEN)
        .json(&body)
        .send()
        .await
        .unwrap()
}

async fn warm(p: &Proxy, paths: &[&str]) {
    for path in paths {
        get(&format!("{}{path}", p.url))
            .await
            .bytes()
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn requires_token() {
    let dir = tempfile::tempdir().unwrap();
    let (p, cf) = setup(PurgeMode::Prefix, dir.path()).await;
    let r = client()
        .post(format!("{}/purge", p.admin))
        .json(&json!({"all": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = client()
        .post(format!("{}/purge", p.admin))
        .bearer_auth("wrong-token-wrong-token")
        .json(&json!({"all": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(
        client()
            .get(format!("{}/stats", p.admin))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert!(cf.bodies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rejects_bad_requests() {
    let dir = tempfile::tempdir().unwrap();
    let (p, _) = setup(PurgeMode::Prefix, dir.path()).await;
    assert_eq!(purge(&p, json!({})).await.status(), 400);
    assert_eq!(
        purge(&p, json!({"resources": ["../x"]})).await.status(),
        400
    );
    assert_eq!(purge(&p, json!({"resources": ["a/b"]})).await.status(), 400);
    assert_eq!(purge(&p, json!({"bogus": 1})).await.status(), 400);
}

#[tokio::test]
async fn purge_resource_by_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let (p, cf) = setup(PurgeMode::Prefix, dir.path()).await;
    warm(
        &p,
        &[
            "/files/resources/res/resource.rpf",
            "/files/resources/other/resource.rpf",
        ],
    )
    .await;

    let r = purge(&p, json!({"resources": ["res"]})).await;
    assert_eq!(r.status(), 200);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["local_objects"], 1);
    assert_eq!(body["local_bytes"], 1000);
    assert_eq!(body["cloudflare_requests"], 1);

    assert_eq!(
        cf.bodies.lock().unwrap().clone(),
        vec![json!({"prefixes": ["cdn.example.com/files/resources/res/"]})]
    );
    assert_eq!(cf.auth.lock().unwrap()[0], "Bearer cf-token");

    assert_eq!(
        cache_state(&get(&format!("{}/files/resources/res/resource.rpf", p.url)).await),
        "MISS"
    );
    assert_eq!(
        cache_state(&get(&format!("{}/files/resources/other/resource.rpf", p.url)).await),
        "HIT"
    );
}

#[tokio::test]
async fn purge_all_by_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let (p, cf) = setup(PurgeMode::Prefix, dir.path()).await;
    warm(
        &p,
        &[
            "/files/resources/a/resource.rpf",
            "/files/resources/b/resource.rpf",
        ],
    )
    .await;
    let body: Value = purge(&p, json!({"all": true})).await.json().await.unwrap();
    assert_eq!(body["local_objects"], 2);
    assert_eq!(
        cf.bodies.lock().unwrap().clone(),
        vec![json!({"prefixes": ["cdn.example.com/files/", "cdn.example.com/media/"]})]
    );
}

#[tokio::test]
async fn purge_by_urls_uses_cached_urls() {
    let dir = tempfile::tempdir().unwrap();
    let (p, cf) = setup(PurgeMode::Urls, dir.path()).await;
    warm(
        &p,
        &[
            "/files/resources/res/resource.rpf?hash=00000001",
            "/files/resources/res/medium1.rpf",
        ],
    )
    .await;
    purge(&p, json!({"resources": ["res"]})).await;
    let bodies = cf.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1);
    let mut files: Vec<String> = bodies[0]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    files.sort();
    assert_eq!(
        files,
        vec![
            "https://cdn.example.com/files/resources/res/medium1.rpf",
            "https://cdn.example.com/files/resources/res/resource.rpf?hash=00000001",
        ]
    );
}

#[tokio::test]
async fn purge_everything_mode() {
    let dir = tempfile::tempdir().unwrap();
    let (p, cf) = setup(PurgeMode::Everything, dir.path()).await;
    purge(&p, json!({"resources": ["res"]})).await;
    assert_eq!(
        cf.bodies.lock().unwrap().clone(),
        vec![json!({"purge_everything": true})]
    );
}

#[tokio::test]
async fn cloudflare_error_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let (p, cf) = setup(PurgeMode::Prefix, dir.path()).await;
    cf.fail.store(true, Ordering::SeqCst);
    let r = purge(&p, json!({"resources": ["res"]})).await;
    assert_eq!(r.status(), 502);
    let body: Value = r.json().await.unwrap();
    assert!(body["cloudflare_error"].as_str().unwrap().contains("nope"));
}

#[tokio::test]
async fn purge_during_fill_discards_stale_object() {
    let dir = tempfile::tempdir().unwrap();
    let (p, _) = setup(PurgeMode::None, dir.path()).await;
    let url = format!("{}/files/resources/res/stream.rpf", p.url);
    let mut r = get(&url).await;
    r.chunk().await.unwrap();
    purge(&p, json!({"resources": ["res"]})).await;
    while r.chunk().await.unwrap().is_some() {}
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(p.state.cache.as_ref().unwrap().stats().objects, 0);
    assert_eq!(cache_state(&get(&url).await), "MISS");
}

#[tokio::test]
async fn stats_reports_cache() {
    let dir = tempfile::tempdir().unwrap();
    let (p, _) = setup(PurgeMode::None, dir.path()).await;
    warm(&p, &["/files/resources/res/resource.rpf"]).await;
    let body: Value = client()
        .get(format!("{}/stats", p.admin))
        .bearer_auth(ADMIN_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["cache"]["objects"], 1);
    assert_eq!(body["cache"]["bytes"], 1000);
}
