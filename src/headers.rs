use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};

pub const ORIGIN_CACHE: HeaderName = HeaderName::from_static("x-origin-cache");

const FORWARDED_REQUEST_HEADERS: [HeaderName; 4] = [
    header::RANGE,
    header::IF_RANGE,
    header::IF_NONE_MATCH,
    header::IF_MODIFIED_SINCE,
];

const DROPPED_RESPONSE_HEADERS: [&str; 11] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "set-cookie",
    "server",
    "date",
];

const NOT_STORED_HEADERS: [&str; 3] = ["content-length", "content-range", "accept-ranges"];

pub fn upstream_request_headers(
    incoming: &HeaderMap,
    prefixes: &[String],
    conditional: bool,
) -> HeaderMap {
    let mut out = HeaderMap::new();
    if conditional {
        for name in FORWARDED_REQUEST_HEADERS.iter() {
            for value in incoming.get_all(name) {
                out.append(name.clone(), value.clone());
            }
        }
    }
    for (name, value) in incoming {
        if prefixes
            .iter()
            .any(|p| name.as_str().starts_with(&p.to_ascii_lowercase()))
        {
            out.append(name.clone(), value.clone());
        }
    }
    out.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    out
}

pub fn filter_response_headers(upstream: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::with_capacity(upstream.len() + 3);
    for (name, value) in upstream {
        if !DROPPED_RESPONSE_HEADERS.contains(&name.as_str()) {
            out.append(name.clone(), value.clone());
        }
    }
    out
}

pub fn storable(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(n, _)| !NOT_STORED_HEADERS.contains(&n.as_str()))
        .filter_map(|(n, v)| Some((n.as_str().to_owned(), v.to_str().ok()?.to_owned())))
        .collect()
}

pub fn restore(stored: &[(String, String)]) -> HeaderMap {
    let mut out = HeaderMap::with_capacity(stored.len() + 4);
    for (n, v) in stored {
        if let (Ok(n), Ok(v)) = (
            HeaderName::try_from(n.as_str()),
            HeaderValue::try_from(v.as_str()),
        ) {
            out.append(n, v);
        }
    }
    out
}

pub fn apply_cache_policy(headers: &mut HeaderMap, status: StatusCode, cache_control: &str) {
    if status.is_success() || status == StatusCode::NOT_MODIFIED {
        if !headers.contains_key(header::CACHE_CONTROL)
            && let Ok(v) = HeaderValue::from_str(cache_control)
        {
            headers.insert(header::CACHE_CONTROL, v);
        }
        if !headers.contains_key(header::ACCEPT_RANGES) {
            headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        }
    } else {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
}

pub fn mark(headers: &mut HeaderMap, state: &'static str) {
    headers.insert(ORIGIN_CACHE, HeaderValue::from_static(state));
}

pub fn apply_cors(headers: &mut HeaderMap, allow_origin: &str) {
    if allow_origin.is_empty() {
        return;
    }
    if let Ok(v) = HeaderValue::from_str(allow_origin) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
    }
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, HEAD, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static(
            "x-origin-cache, content-length, content-range, accept-ranges, etag",
        ),
    );
}
