//! Outbound URL checks for bookmark links, cached images, and article fetches.
//! Only ordinary http(s) URLs are accepted. Fetches resolve DNS, reject private
//! and local addresses, re-check after every redirect, and enforce size/time limits.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use url::Url;

pub const FETCH_TIMEOUT: Duration = Duration::from_secs(12);
pub const MAX_REDIRECTS: usize = 5;
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_ARTICLE_BYTES: usize = 2 * 1024 * 1024;

/// True when `raw` is an ordinary web URL the UI may open or load.
pub fn is_ordinary_http_url(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw.trim()) else {
        return false;
    };
    matches!(u.scheme(), "http" | "https")
        && u.host_str().is_some()
        && u.username().is_empty()
        && u.password().is_none()
}

pub fn sanitize_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if is_ordinary_http_url(trimmed) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => is_blocked_v4(v),
        IpAddr::V6(v) => {
            if let Some(mapped) = v.to_ipv4_mapped() {
                return is_blocked_v4(mapped);
            }
            v.is_loopback()
                || v.is_unspecified()
                || v.is_multicast()
                || v.is_unique_local()
                || v.is_unicast_link_local()
                || (v.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn is_blocked_v4(v: Ipv4Addr) -> bool {
    let o = v.octets();
    v.is_loopback()
        || v.is_private()
        || v.is_link_local()
        || v.is_unspecified()
        || v.is_multicast()
        || v.is_broadcast()
        || o[0] == 0
        || o[0] >= 224
        // Carrier-grade NAT
        || (o[0] == 100 && (o[1] & 0xc0) == 64)
        // Benchmark / documentation / reserved
        || (o[0] == 192 && o[1] == 0 && o[2] == 2)
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
}

pub async fn resolve_public(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let host = host.trim_matches(|c| c == '[' || c == ']');
    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
        return Err("blocked host".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err("blocked address".into());
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let lookup = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| format!("dns: {e}"))?;
    let mut out = Vec::new();
    for addr in lookup {
        if is_blocked_ip(addr.ip()) {
            return Err("blocked address".into());
        }
        out.push(addr);
    }
    if out.is_empty() {
        return Err("dns returned no addresses".into());
    }
    Ok(out)
}

fn client_for(host: &str, addrs: &[SocketAddr]) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .user_agent("FolioReader/1.0");
    if let Some(first) = addrs.first() {
        b = b.resolve(host, *first);
    }
    b.build().map_err(|e| format!("http client: {e}"))
}

pub struct Fetched {
    pub url: String,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

/// Fetch a public http(s) URL with DNS checks on every hop.
pub async fn fetch_public(raw: &str, max_bytes: usize) -> Result<Fetched, String> {
    let mut current = Url::parse(raw.trim()).map_err(|_| "invalid url".to_string())?;
    for _ in 0..=MAX_REDIRECTS {
        if !matches!(current.scheme(), "http" | "https") {
            return Err("only http(s) urls are allowed".into());
        }
        if !current.username().is_empty() || current.password().is_some() {
            return Err("url credentials are not allowed".into());
        }
        let host = current
            .host_str()
            .ok_or_else(|| "url has no host".to_string())?
            .to_string();
        let port = current.port_or_known_default().unwrap_or(80);
        let addrs = resolve_public(&host, port).await?;
        let client = client_for(&host, &addrs)?;
        let resp = client
            .get(current.clone())
            .send()
            .await
            .map_err(|e| format!("fetch: {e}"))?;
        let status = resp.status();
        if status.is_redirection() {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "redirect without location".to_string())?;
            current = current
                .join(loc)
                .map_err(|_| "invalid redirect".to_string())?;
            continue;
        }
        if !status.is_success() {
            return Err(format!("upstream status {status}"));
        }
        let ctype = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();
        if let Some(len) = resp.content_length() {
            if len as usize > max_bytes {
                return Err("response too large".into());
            }
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("read body: {e}"))?;
        if bytes.len() > max_bytes {
            return Err("response too large".into());
        }
        return Ok(Fetched {
            url: current.to_string(),
            content_type: ctype,
            bytes: bytes.to_vec(),
        });
    }
    Err("too many redirects".into())
}

pub fn media_cache_key(url: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(url.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_urls_only() {
        assert!(is_ordinary_http_url("https://example.com/a"));
        assert!(is_ordinary_http_url("http://example.com/a"));
        assert!(!is_ordinary_http_url("javascript:alert(1)"));
        assert!(!is_ordinary_http_url("data:text/html,hi"));
        assert!(!is_ordinary_http_url("file:///etc/passwd"));
        assert!(!is_ordinary_http_url("https://user:pass@example.com/"));
    }

    #[test]
    fn blocks_private_ranges() {
        assert!(is_blocked_ip("127.0.0.1".parse().unwrap()));
        assert!(is_blocked_ip("10.0.0.1".parse().unwrap()));
        assert!(is_blocked_ip("192.168.1.1".parse().unwrap()));
        assert!(is_blocked_ip("172.16.0.1".parse().unwrap()));
        assert!(is_blocked_ip("169.254.1.1".parse().unwrap()));
        assert!(is_blocked_ip("100.64.0.1".parse().unwrap()));
        assert!(is_blocked_ip("::1".parse().unwrap()));
        assert!(!is_blocked_ip("1.1.1.1".parse().unwrap()));
    }
}
