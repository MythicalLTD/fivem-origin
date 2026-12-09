mod common;

use std::sync::atomic::Ordering;

use common::*;
use fivem_origin::paths::{is_safe_path, resource_of, upstream_path};

async fn plain_proxy() -> (Proxy, std::sync::Arc<Upstream>) {
    let (upstream, up) = spawn_upstream().await;
    (spawn_proxy(base_config(&upstream, None)).await, up)
}

#[tokio::test]
async fn full_get_is_cacheable_by_cloudflare() {
    let (p, _) = plain_proxy().await;
    let r = get(&format!(
        "{}/files/resources/res/resource.rpf?hash=00000abc",
        p.url
    ))
    .await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["cache-control"], "public, max-age=31536000");
    assert_eq!(r.headers()["accept-ranges"], "bytes");
    assert_eq!(cache_state(&r), "BYPASS");
    assert_eq!(r.bytes().await.unwrap().to_vec(), payload(1000));
}

#[tokio::test]
async fn range_is_forwarded_without_cache() {
    let (p, _) = plain_proxy().await;
    let r = client()
        .get(format!("{}/files/resources/res/resource.rpf", p.url))
        .header("range", "bytes=0-99")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(r.headers()["content-range"], "bytes 0-99/1000");
    assert_eq!(
        r.bytes().await.unwrap().to_vec(),
        payload(1000)[..100].to_vec()
    );
}

#[tokio::test]
async fn upstream_404_is_not_cached() {
    let (p, _) = plain_proxy().await;
    let r = get(&format!("{}/files/resources/res/missing", p.url)).await;
    assert_eq!(r.status(), 404);
    assert_eq!(r.headers()["cache-control"], "no-store");
}

#[tokio::test]
async fn upstream_cache_control_kept_and_cookies_dropped() {
    let (p, _) = plain_proxy().await;
    let r = get(&format!("{}/files/resources/res/cached.rpf", p.url)).await;
    assert_eq!(r.headers()["cache-control"], "public, max-age=60");
    assert!(r.headers().get("set-cookie").is_none());
}

#[tokio::test]
async fn head_has_no_body() {
    let (p, _) = plain_proxy().await;
    let r = client()
        .head(format!("{}/files/resources/res/resource.rpf", p.url))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-length"], "1000");
    assert!(r.bytes().await.unwrap().is_empty());
}

#[tokio::test]
async fn post_is_rejected() {
    let (p, _) = plain_proxy().await;
    let r = client()
        .post(format!("{}/files/resources/res/resource.rpf", p.url))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 405);
    assert_eq!(r.headers()["allow"], "GET, HEAD");
}

#[tokio::test]
async fn outside_prefix_and_traversal_are_rejected() {
    let (p, _) = plain_proxy().await;
    for path in [
        "/info.json",
        "/files",
        "/files/",
        "/files2/x",
        "/files/resources/res/%2e%2e/x",
    ] {
        let r = get(&format!("{}{path}", p.url)).await;
        assert_eq!(r.status(), 404, "{path}");
    }
    assert!(!is_safe_path("/files/resources/res/../x", "/files"));
    assert!(!is_safe_path("/files/resources/res/./x", "/files"));
    assert!(!is_safe_path("/files//x", "/files"));
    assert!(!is_safe_path("/files/a\\b", "/files"));
    assert!(is_safe_path("/files/resources/res/resource.rpf", "/files"));
    assert_eq!(
        resource_of("/files/resources/res/a/b.ytd", "/files"),
        Some("res")
    );
    assert_eq!(resource_of("/files/res/a.ytd", "/files"), Some("res"));
    assert_eq!(
        upstream_path(
            "/files/resources/txadmin/files.json?hash=00000abc",
            "/files",
            true
        ),
        "/resources/txadmin/files.json?hash=00000abc"
    );
    assert_eq!(upstream_path("/files/x?y", "/files", false), "/files/x?y");
    assert_eq!(resource_of("/files/res", "/files"), None);
}

#[tokio::test]
async fn non_allowlisted_peer_is_forbidden() {
    let (upstream, _) = spawn_upstream().await;
    let mut config = base_config(&upstream, None);
    config.allow = vec!["10.0.0.0/8".into()];
    let p = spawn_proxy(config).await;
    assert_eq!(
        get(&format!("{}/files/resources/res/resource.rpf", p.url))
            .await
            .status(),
        403
    );
    assert_eq!(get(&format!("{}/healthz", p.url)).await.status(), 200);
}

#[tokio::test]
async fn header_forwarding_is_limited() {
    let (p, _) = plain_proxy().await;
    let body = client()
        .get(format!("{}/files/resources/res/echo", p.url))
        .header("x-citizenfx-token", "tok")
        .header("cookie", "secret=1")
        .header("authorization", "Bearer x")
        .header("accept-encoding", "gzip")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(body.contains("x-citizenfx-token=tok"), "{body}");
    assert!(body.contains("accept-encoding=identity"), "{body}");
    assert!(!body.contains("cookie"), "{body}");
    assert!(!body.contains("authorization"), "{body}");
}

#[tokio::test]
async fn big_file_streams_intact() {
    let (p, _) = plain_proxy().await;
    let bytes = get(&format!("{}/files/resources/res/big.rpf", p.url))
        .await
        .bytes()
        .await
        .unwrap();
    assert_eq!(bytes.len(), BIG_LEN);
    assert!(bytes.to_vec() == payload(BIG_LEN));
}

#[tokio::test]
async fn concurrency_is_capped() {
    let (upstream, up) = spawn_upstream().await;
    let mut config = base_config(&upstream, None);
    config.max_upstream_concurrency = 2;
    let p = spawn_proxy(config).await;
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let url = format!("{}/files/resources/res/slow.rpf", p.url);
            tokio::spawn(async move { get(&url).await.status() })
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap(), 200);
    }
    assert_eq!(up.max_in_flight.load(Ordering::SeqCst), 2);
}
