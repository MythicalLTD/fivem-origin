use sha2::{Digest, Sha256};

pub fn is_safe_path(path: &str, prefix: &str) -> bool {
    let Some(rest) = path.strip_prefix(prefix).and_then(|r| r.strip_prefix('/')) else {
        return false;
    };
    if rest.contains('\\') {
        return false;
    }
    let lower = rest.to_ascii_lowercase();
    if ["%2e", "%2f", "%5c", "%00"]
        .iter()
        .any(|bad| lower.contains(bad))
    {
        return false;
    }
    !rest
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

pub const RESOURCES_SEGMENT: &str = "resources";

pub fn resource_of<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(prefix)?.strip_prefix('/')?;
    let rest = rest
        .strip_prefix(RESOURCES_SEGMENT)
        .and_then(|r| r.strip_prefix('/'))
        .unwrap_or(rest);
    let (resource, file) = rest.split_once('/')?;
    (!resource.is_empty() && !file.is_empty()).then_some(resource)
}

pub fn media_resource_key(path: &str, prefix: &str) -> String {
    let rest = path
        .strip_prefix(prefix)
        .and_then(|r| r.strip_prefix('/'))
        .unwrap_or("");
    let first = rest.split('/').next().unwrap_or("");
    if first.is_empty() {
        "media".into()
    } else {
        format!("media/{first}")
    }
}

pub fn is_valid_media_prefix(name: &str) -> bool {
    let name = name.trim().trim_matches('/');
    if name.is_empty() || name.len() > 200 {
        return false;
    }
    if name.contains('\\') || name.contains('\0') {
        return false;
    }
    !name
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

pub fn upstream_path<'a>(path_and_query: &'a str, prefix: &str, strip: bool) -> &'a str {
    if strip {
        path_and_query
            .strip_prefix(prefix)
            .unwrap_or(path_and_query)
    } else {
        path_and_query
    }
}

pub fn is_valid_resource_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
}

pub fn cache_key(path_and_query: &str) -> String {
    hex::encode(Sha256::digest(path_and_query.as_bytes()))
}
