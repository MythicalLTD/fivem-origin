mod common;

use std::sync::Arc;

use common::*;

async fn cached_proxy(dir: &std::path::Path) -> (Proxy, Arc<Upstream>) {
    let (upstream, up) = spawn_upstream().await;
    (spawn_proxy(base_config(&upstream, Some(dir))).await, up)
}

#[tokio::test]
async fn miss_then_hit_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let (p, up) = cached_proxy(dir.path()).await;
    let url = format!("{}/files/resources/res/resource.rpf?hash=00000001", p.url);

    let first = get(&url).await;
    assert_eq!(cache_state(&first), "MISS");
    assert_eq!(first.bytes().await.unwrap().to_vec(), payload(1000));

    let second = get(&url).await;
    assert_eq!(cache_state(&second), "HIT");
    assert_eq!(second.headers()["content-length"], "1000");
    assert_eq!(
        second.headers()["cache-control"],
        "public, max-age=31536000"
    );
    assert_eq!(second.headers()["etag"], "\"v1\"");
    assert_eq!(second.bytes().await.unwrap().to_vec(), payload(1000));
    assert_eq!(up.count("res/resource.rpf"), 1);

    let other_query = get(&format!(
        "{}/files/resources/res/resource.rpf?hash=00000002",
        p.url
    ))
    .await;
    assert_eq!(cache_state(&other_query), "REUSED");
    assert_eq!(up.count("res/resource.rpf"), 1);
}

#[tokio::test]
async fn ranges_and_conditionals_on_hit() {
    let dir = tempfile::tempdir().unwrap();
    let (p, up) = cached_proxy(dir.path()).await;
    let url = format!("{}/files/resources/res/resource.rpf", p.url);
    get(&url).await.bytes().await.unwrap();
    let state = p.state.clone();
    wait_until(|| state.cache.as_ref().unwrap().stats().objects == 1).await;

    let r = client()
        .get(&url)
        .header("range", "bytes=100-199")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(cache_state(&r), "HIT");
    assert_eq!(r.headers()["content-range"], "bytes 100-199/1000");
    assert_eq!(
        r.bytes().await.unwrap().to_vec(),
        payload(1000)[100..200].to_vec()
    );

    let r = client()
        .get(&url)
        .header("range", "bytes=-10")
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.bytes().await.unwrap().to_vec(),
        payload(1000)[990..].to_vec()
    );

    let r = client()
        .get(&url)
        .header("range", "bytes=5000-")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 416);
    assert_eq!(r.headers()["content-range"], "bytes */1000");

    let r = client()
        .get(&url)
        .header("if-none-match", "\"v1\"")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 304);

    let r = client()
        .get(&url)
        .header("range", "bytes=0-9")
        .header("if-range", "\"old\"")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    let r = client().head(&url).send().await.unwrap();
    assert_eq!(cache_state(&r), "HIT");
    assert_eq!(r.headers()["content-length"], "1000");
    assert!(r.bytes().await.unwrap().is_empty());

    assert_eq!(up.count("res/resource.rpf"), 1);
}

#[tokio::test]
async fn range_miss_passes_through_and_fills_in_background() {
    let dir = tempfile::tempdir().unwrap();
    let (p, up) = cached_proxy(dir.path()).await;
    let url = format!("{}/files/resources/res/big.rpf", p.url);

    let r = client()
        .get(&url)
        .header("range", "bytes=0-99")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(cache_state(&r), "BYPASS");
    r.bytes().await.unwrap();

    let state = p.state.clone();
    wait_until(|| state.cache.as_ref().unwrap().stats().objects == 1).await;

    let r = get(&url).await;
    assert_eq!(cache_state(&r), "HIT");
    assert!(r.bytes().await.unwrap().to_vec() == payload(BIG_LEN));
    assert_eq!(up.count("res/big.rpf"), 2);
}

#[tokio::test]
async fn concurrent_misses_are_coalesced() {
    let dir = tempfile::tempdir().unwrap();
    let (p, up) = cached_proxy(dir.path()).await;
    let tasks: Vec<_> = (0..10)
        .map(|_| {
            let url = format!("{}/files/resources/res/stream.rpf", p.url);
            tokio::spawn(async move {
                let r = get(&url).await;
                assert_eq!(r.status(), 200);
                r.bytes().await.unwrap().len()
            })
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap(), 20 * 1024);
    }
    assert_eq!(up.count("res/stream.rpf"), 1);
}

#[tokio::test]
async fn errors_and_no_store_are_not_cached() {
    let dir = tempfile::tempdir().unwrap();
    let (p, up) = cached_proxy(dir.path()).await;
    for _ in 0..2 {
        let r = get(&format!("{}/files/resources/res/missing.rpf", p.url)).await;
        assert_eq!(r.status(), 404);
        assert_eq!(r.headers()["cache-control"], "no-store");
        get(&format!("{}/files/resources/res/nostore.rpf", p.url))
            .await
            .bytes()
            .await
            .unwrap();
    }
    assert_eq!(up.count("res/missing.rpf"), 1);
    assert_eq!(up.count("res/nostore.rpf"), 2);
    assert_eq!(p.state.cache.as_ref().unwrap().stats().objects, 0);
}

#[tokio::test]
async fn fill_survives_client_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let (p, up) = cached_proxy(dir.path()).await;
    let url = format!("{}/files/resources/res/stream.rpf", p.url);
    let mut r = get(&url).await;
    r.chunk().await.unwrap();
    drop(r);

    let state = p.state.clone();
    wait_until(|| state.cache.as_ref().unwrap().stats().objects == 1).await;
    let r = get(&url).await;
    assert_eq!(cache_state(&r), "HIT");
    assert_eq!(r.bytes().await.unwrap().len(), 20 * 1024);
    assert_eq!(up.count("res/stream.rpf"), 1);
}

#[tokio::test]
async fn cache_persists_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (upstream, up) = spawn_upstream().await;
    {
        let p = spawn_proxy(base_config(&upstream, Some(dir.path()))).await;
        get(&format!("{}/files/resources/res/resource.rpf", p.url))
            .await
            .bytes()
            .await
            .unwrap();
        let state = p.state.clone();
        wait_until(|| state.cache.as_ref().unwrap().stats().objects == 1).await;
    }
    std::fs::create_dir_all(dir.path().join("tmp")).unwrap();
    std::fs::write(dir.path().join("tmp/junk.part"), b"junk").unwrap();

    let p = spawn_proxy(base_config(&upstream, Some(dir.path()))).await;
    let r = get(&format!("{}/files/resources/res/resource.rpf", p.url)).await;
    assert_eq!(cache_state(&r), "HIT");
    assert_eq!(r.bytes().await.unwrap().to_vec(), payload(1000));
    assert_eq!(up.count("res/resource.rpf"), 1);
    assert!(!dir.path().join("tmp/junk.part").exists());
}

#[tokio::test]
async fn least_recently_used_is_evicted() {
    let dir = tempfile::tempdir().unwrap();
    let (upstream, _) = spawn_upstream().await;
    let mut config = base_config(&upstream, Some(dir.path()));
    config.cache.max_size_mb = 1;
    let p = spawn_proxy(config).await;

    let m1 = format!("{}/files/resources/res/medium1.rpf", p.url);
    let m2 = format!("{}/files/resources/res/medium2.rpf", p.url);
    let stored = |n: u64| {
        let state = p.state.clone();
        move || {
            state
                .metrics
                .objects_stored
                .load(std::sync::atomic::Ordering::Relaxed)
                >= n
        }
    };
    get(&m1).await.bytes().await.unwrap();
    wait_until(stored(1)).await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    get(&m2).await.bytes().await.unwrap();
    wait_until(stored(2)).await;

    let r1 = get(&m1).await;
    assert_eq!(cache_state(&r1), "MISS");
    r1.bytes().await.unwrap();
    wait_until(stored(3)).await;
    let r2 = get(&m2).await;
    assert_eq!(cache_state(&r2), "MISS");
    assert_eq!(p.state.cache.as_ref().unwrap().stats().objects, 1);
}

#[tokio::test]
async fn oversized_objects_are_streamed_not_stored() {
    let dir = tempfile::tempdir().unwrap();
    let (upstream, _) = spawn_upstream().await;
    let mut config = base_config(&upstream, Some(dir.path()));
    config.cache.max_object_mb = 1;
    let p = spawn_proxy(config).await;
    let bytes = get(&format!("{}/files/resources/res/big.rpf", p.url))
        .await
        .bytes()
        .await
        .unwrap();
    assert_eq!(bytes.len(), BIG_LEN);
    assert_eq!(p.state.cache.as_ref().unwrap().stats().objects, 0);
}
