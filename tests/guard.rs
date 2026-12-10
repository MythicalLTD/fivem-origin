mod common;

use common::*;
use serde_json::json;

async fn proxy_with(
    f: impl FnOnce(&mut fivem_origin::Config),
) -> (Proxy, std::sync::Arc<Upstream>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (upstream, up) = spawn_upstream().await;
    let mut config = base_config(&upstream, Some(dir.path()));
    f(&mut config);
    (spawn_proxy(config).await, up, dir)
}

async fn get_as(url: &str, ip: &str) -> reqwest::Response {
    client()
        .get(url)
        .header("cf-connecting-ip", ip)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn hash_is_required_and_canonical() {
    let (p, up, _d) = proxy_with(|c| c.guard.require_hash = true).await;
    let base = format!("{}/files/resources/res/resource.rpf", p.url);

    assert_eq!(get(&base).await.status(), 404);
    assert_eq!(get(&format!("{base}?x=1")).await.status(), 404);
    assert_eq!(get(&format!("{base}?hash=nothex")).await.status(), 404);
    assert_eq!(up.count("res/resource.rpf"), 0);

    let a = get(&format!("{base}?hash=ABCDEF0123&junk=1")).await;
    assert_eq!(cache_state(&a), "MISS");
    a.bytes().await.unwrap();
    let b = get(&format!("{base}?junk=2&hash=abcdef0123")).await;
    assert_eq!(cache_state(&b), "HIT");
    assert_eq!(up.count("res/resource.rpf"), 1);
}

#[tokio::test]
async fn not_found_is_remembered_until_purge() {
    let (p, up, _d) = proxy_with(|_| {}).await;
    let url = format!("{}/files/resources/res/missing.rpf", p.url);
    for _ in 0..5 {
        assert_eq!(get(&url).await.status(), 404);
    }
    assert_eq!(up.count("res/missing.rpf"), 1);

    client()
        .post(format!("{}/purge", p.admin))
        .bearer_auth(ADMIN_TOKEN)
        .json(&json!({"all": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(get(&url).await.status(), 404);
    assert_eq!(up.count("res/missing.rpf"), 2);
}

#[tokio::test]
async fn per_client_rate_limit_uses_trusted_header() {
    let (p, _, _d) = proxy_with(|c| {
        c.guard.rate_limit_per_sec = 0.001;
        c.guard.rate_limit_burst = 3.0;
    })
    .await;
    let url = format!("{}/files/resources/res/resource.rpf", p.url);
    for _ in 0..3 {
        assert_ne!(get_as(&url, "1.1.1.1").await.status(), 429);
    }
    let limited = get_as(&url, "1.1.1.1").await;
    assert_eq!(limited.status(), 429);
    assert_eq!(limited.headers()["retry-after"], "2");
    assert_eq!(limited.headers()["cache-control"], "no-store");
    assert_eq!(get_as(&url, "2.2.2.2").await.status(), 200);
}

#[tokio::test]
async fn header_ignored_from_untrusted_peer() {
    let (p, _, _d) = proxy_with(|c| {
        c.guard.trusted_proxies = Vec::new();
        c.guard.rate_limit_per_sec = 0.001;
        c.guard.rate_limit_burst = 2.0;
    })
    .await;
    let url = format!("{}/files/resources/res/resource.rpf", p.url);
    assert_ne!(get_as(&url, "1.1.1.1").await.status(), 429);
    assert_ne!(get_as(&url, "2.2.2.2").await.status(), 429);
    assert_eq!(get_as(&url, "3.3.3.3").await.status(), 429);
}

#[tokio::test]
async fn miss_limit_spares_cache_hits() {
    let (p, up, _d) = proxy_with(|c| {
        c.guard.miss_limit_per_sec = 0.001;
        c.guard.miss_limit_burst = 1.0;
    })
    .await;
    let hot = format!("{}/files/resources/res/resource.rpf", p.url);
    get_as(&hot, "9.9.9.9").await.bytes().await.unwrap();
    for _ in 0..20 {
        assert_eq!(cache_state(&get_as(&hot, "9.9.9.9").await), "HIT");
    }
    let cold = format!("{}/files/resources/res/medium1.rpf", p.url);
    assert_eq!(get_as(&cold, "9.9.9.9").await.status(), 429);
    assert_eq!(up.count("res/medium1.rpf"), 0);
    assert_eq!(get_as(&cold, "8.8.8.8").await.status(), 200);
}

#[tokio::test]
async fn upstream_queue_overflow_fails_fast() {
    let (p, _, _d) = proxy_with(|c| {
        c.max_upstream_concurrency = 1;
        c.guard.max_upstream_queue = 1;
    })
    .await;
    let tasks: Vec<_> = (0..6)
        .map(|i| {
            let url = format!("{}/files/resources/res/slow.rpf?hash={i:08x}", p.url);
            tokio::spawn(async move { get(&url).await.status().as_u16() })
        })
        .collect();
    let mut codes = Vec::new();
    for t in tasks {
        codes.push(t.await.unwrap());
    }
    assert!(codes.contains(&200), "{codes:?}");
    assert!(codes.contains(&503), "{codes:?}");
}

#[tokio::test]
async fn stats_expose_traffic_and_resources() {
    let (p, _, _d) = proxy_with(|_| {}).await;
    let url = format!("{}/files/resources/res/resource.rpf", p.url);
    get(&url).await.bytes().await.unwrap();
    let state = p.state.clone();
    wait_until(|| state.cache.as_ref().unwrap().stats().objects == 1).await;
    get(&url).await.bytes().await.unwrap();
    get(&format!("{}/files/resources/res/missing.rpf", p.url)).await;
    get(&format!("{}/files/resources/res/missing.rpf", p.url)).await;
    let body: serde_json::Value = client()
        .get(format!("{}/stats", p.admin))
        .bearer_auth(ADMIN_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["traffic"]["hits"], 1);
    assert_eq!(body["traffic"]["misses"], 2);
    assert_eq!(body["traffic"]["negative_hits"], 1);
    assert_eq!(body["traffic"]["bytes_from_disk"], 1000);
    assert_eq!(body["resources"][0]["name"], "res");
    assert_eq!(body["resources"][0]["bytes"], 1000);
    assert_eq!(body["upstream_online"], false);
    assert!(body["guard"]["tracked_clients"].as_u64().unwrap() >= 1);
}

#[tokio::test]
async fn packed_files_are_served_when_the_hash_differs_from_the_body() {
    let (p, up, _d) = proxy_with(|c| c.guard.verify_hash = Some(true)).await;
    let base = format!("{}/files/resources/res/resource.rpf", p.url);
    let raw = "a".repeat(40);
    let good = "b".repeat(40);

    let first = get(&format!("{base}?hash={raw}")).await;
    assert_eq!(first.status(), 200);
    assert_eq!(cache_state(&first), "MISS");
    assert_eq!(first.bytes().await.unwrap().to_vec(), payload(1000));
    assert_eq!(
        cache_state(&get(&format!("{base}?hash={raw}")).await),
        "HIT"
    );

    for c in ["1", "2", "3"] {
        let r = get(&format!("{base}?hash={}", c.repeat(40))).await;
        assert_eq!(r.status(), 200);
        assert_eq!(cache_state(&r), "REUSED");
        assert_eq!(r.headers()["cache-control"], "no-store");
        assert_eq!(r.bytes().await.unwrap().to_vec(), payload(1000));
    }
    assert_eq!(up.count("res/resource.rpf"), 1);
    assert_eq!(p.state.cache.as_ref().unwrap().stats().objects, 1);

    client()
        .post(format!("{}/purge", p.admin))
        .bearer_auth(ADMIN_TOKEN)
        .json(&json!({"resources": ["res"]}))
        .send()
        .await
        .unwrap();

    let concurrent: Vec<_> = (0..10)
        .map(|_| {
            let url = format!("{base}?hash={good}");
            tokio::spawn(async move {
                let r = get(&url).await;
                (r.status().as_u16(), r.bytes().await.unwrap().len())
            })
        })
        .collect();
    for t in concurrent {
        assert_eq!(t.await.unwrap(), (200, 1000));
    }
    assert_eq!(up.count("res/resource.rpf"), 2);
}

#[tokio::test]
async fn a_new_hash_is_fetched_once_the_reuse_window_passes() {
    let (p, up, _d) = proxy_with(|c| c.guard.known_hash_ttl_secs = 0).await;
    let base = format!("{}/files/resources/res/resource.rpf", p.url);
    for c in ["a", "b"] {
        let r = get(&format!("{base}?hash={}", c.repeat(40))).await;
        assert_eq!(r.status(), 200);
        assert_eq!(cache_state(&r), "MISS");
    }
    assert_eq!(up.count("res/resource.rpf"), 2);
}
