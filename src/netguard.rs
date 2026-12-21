//! 出站网络防护（netGuard.js 对等）：
//! - isPrivateIp：IPv4 + IPv6（嵌套 IPv4 递归检查）私网/保留地址全表判定
//! - resolveOutboundAddr：解析并校验，返回可安全连接的 IP（防 DNS rebinding）
//! - pinnedFetch：固定 IP 出站请求（超时 + 响应大小上限）

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use crate::error::ApiError;
use crate::routes::blacklist::{is_ipv4, parse_ipv6_hextets};

/// normalizeIpForCheck：trim + 剥方括号。
pub fn normalize_ip_for_check(ip: &str) -> String {
    let s = ip.trim();
    let s = s.strip_prefix('[').unwrap_or(s);
    let s = s.strip_suffix(']').unwrap_or(s);
    s.to_string()
}

fn is_private_ipv4_bytes(octets: &[u8; 4]) -> bool {
    let (a, b) = (octets[0] as u32, octets[1] as u32);
    a == 0
        || a == 10
        || a == 127
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (224..=239).contains(&a)
        || (240..=255).contains(&a)
        || (a == 192 && b == 0)
        || (a == 198 && (b == 18 || b == 19))
}

fn is_private_ipv4(ip: &str) -> bool {
    let parts: Vec<&str> = ip.split('.').collect();
    if parts.len() != 4 {
        return true; // JS split 无 4 段时 a/b = NaN，比较全 false → false？见下述说明
    }
    let octets: Vec<u8> = parts.iter().filter_map(|p| p.parse().ok()).collect();
    if octets.len() != 4 {
        return true;
    }
    let mut arr = [0u8; 4];
    arr.copy_from_slice(&octets);
    is_private_ipv4_bytes(&arr)
}

/// isPrivateIp：空/解析失败 → true（fail-closed）。
pub fn is_private_ip(ip: &str) -> bool {
    let raw = normalize_ip_for_check(ip).to_lowercase();
    if raw.is_empty() {
        return true;
    }
    // 含 zone id 的地址视为本地链路
    if raw.contains('%') {
        return true;
    }
    if is_ipv4(&raw) {
        return is_private_ipv4(&raw);
    }
    let h = match parse_ipv6_hextets(&raw) {
        Some(h) => h,
        None => return true,
    };

    let all_zero_prefix5 = h[0] == 0 && h[1] == 0 && h[2] == 0 && h[3] == 0 && h[4] == 0;

    // ::/128 与 ::1/128
    if all_zero_prefix5 && h[5] == 0 && h[6] == 0 && (h[7] == 0 || h[7] == 1) {
        return true;
    }
    // ::/96 IPv4-compatible
    if all_zero_prefix5 && h[5] == 0 {
        return true;
    }
    // ::ffff:0:0/96 IPv4-mapped（递归检查 IPv4）
    if all_zero_prefix5 && h[5] == 0xffff {
        let hi = h[6];
        let lo = h[7];
        let octets = [
            ((hi >> 8) & 255) as u8,
            (hi & 255) as u8,
            ((lo >> 8) & 255) as u8,
            (lo & 255) as u8,
        ];
        return is_private_ipv4_bytes(&octets);
    }
    // ::ffff:0:0:0/96 IPv4-translated
    if h[0] == 0 && h[1] == 0 && h[2] == 0 && h[3] == 0 && h[4] == 0xffff && h[5] == 0 {
        return true;
    }
    // 64:ff9b::/96 与 64:ff9b:1::/48 NAT64
    if h[0] == 0x0064 && h[1] == 0xff9b && h[2] == 0 && h[3] == 0 && h[4] == 0 && h[5] == 0 {
        return true;
    }
    if h[0] == 0x0064 && h[1] == 0xff9b && h[2] == 0x0001 {
        return true;
    }
    // 100::/64
    if h[0] == 0x0100 && h[1] == 0 && h[2] == 0 && h[3] == 0 {
        return true;
    }
    // 2001::/32 Teredo 与 2001:db8::/32
    if h[0] == 0x2001 && h[1] == 0x0000 {
        return true;
    }
    if h[0] == 0x2001 && h[1] == 0x0db8 {
        return true;
    }
    // 2002::/16 6to4
    if h[0] == 0x2002 {
        return true;
    }
    // fc00::/7 ULA
    if (h[0] & 0xfe00) == 0xfc00 {
        return true;
    }
    // fe80::/10
    if (h[0] & 0xffc0) == 0xfe80 {
        return true;
    }
    // fec0::/10
    if (h[0] & 0xffc0) == 0xfec0 {
        return true;
    }
    // ff00::/8
    if (h[0] & 0xff00) == 0xff00 {
        return true;
    }
    false
}

/// 主机名黑名单：/(^localhost|.*\.local(?:host)?|.*\.internal)\.?$/i 等价（JS 语义）。
fn is_forbidden_hostname(hostname: &str) -> bool {
    let h = hostname.to_lowercase();
    // JS: /^(localhost|.*\.local(?:host)?|.*\.internal)\.?$/i
    let trimmed = h.strip_suffix('.').unwrap_or(&h);
    if trimmed == "localhost" {
        return true;
    }
    if trimmed.ends_with(".local")
        || trimmed.ends_with(".localhost")
        || trimmed.ends_with(".internal")
    {
        return true;
    }
    false
}

/// 异步 DNS 解析全部记录（非阻塞，不占用 Tokio 工作线程）。
async fn lookup_all_async(hostname: &str, port: u16) -> Result<Vec<IpAddr>, ApiError> {
    let addrs = tokio::net::lookup_host((hostname, port))
        .await
        .map_err(|_| ApiError::bad_request("无法解析的主机名"))?;
    Ok(addrs.map(|a| a.ip()).collect())
}

/// 异步解析并校验出站目标，返回所有已验证公网 IP（单次解析防 TOCTOU/rebinding）。
pub async fn resolve_pinned_async(host: &str, port: u16) -> Result<Vec<IpAddr>, ApiError> {
    let normalized = normalize_ip_for_check(host).to_lowercase();
    if let Ok(ip) = normalized.parse::<IpAddr>() {
        if is_private_ip(&normalized) {
            return Err(ApiError::bad_request("不允许访问本地或内网地址"));
        }
        return Ok(vec![ip]);
    }
    if is_forbidden_hostname(&normalized) {
        return Err(ApiError::bad_request("不允许访问本地或内网地址"));
    }
    let records = lookup_all_async(&normalized, port)
        .await
        .map_err(|_| ApiError::bad_request("无法解析的主机名"))?;
    if records.is_empty() {
        return Err(ApiError::bad_request("不允许访问本地或内网地址"));
    }
    if records.iter().any(|ip| is_private_ip(&ip.to_string())) {
        return Err(ApiError::bad_request("不允许访问本地或内网地址"));
    }
    Ok(records)
}

/// pinnedFetch：异步解析校验后把连接钉死到已验证 IP；不跟随重定向；超时与大小上限。
pub async fn pinned_fetch(
    raw_url: &str,
    method: &str,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    timeout_ms: u64,
    max_bytes: usize,
) -> Result<PinnedResponse, ApiError> {
    let url = url::Url::parse(raw_url).map_err(|_| ApiError::bad_request("无效的 URL"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(ApiError::bad_request("仅允许 http/https 协议"));
    }
    let host = url.host_str().unwrap_or("").to_string();
    let port = url.port_or_known_default().unwrap_or(80);
    let all_records = resolve_pinned_async(&host, port).await?;
    pinned_fetch_with_addrs(
        url,
        &host,
        port,
        all_records,
        method,
        headers,
        body,
        timeout_ms,
        max_bytes,
    )
    .await
}

/// 使用已校验的 IP 列表发起钉死连接请求（避免调用方二次 DNS 解析）。
#[allow(clippy::too_many_arguments)]
pub async fn pinned_fetch_with_addrs(
    url: url::Url,
    host: &str,
    port: u16,
    all_records: Vec<IpAddr>,
    method: &str,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    timeout_ms: u64,
    max_bytes: usize,
) -> Result<PinnedResponse, ApiError> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(timeout_ms))
        .no_proxy()
        .resolve_to_addrs(
            host,
            &all_records
                .iter()
                .map(|ip| SocketAddr::new(*ip, port))
                .collect::<Vec<_>>(),
        )
        .build()
        .map_err(|e| ApiError::internal(format!("构建出站客户端失败: {}", e)))?;

    let mut req = client.request(method.parse().unwrap_or(reqwest::Method::GET), url);
    for (k, v) in headers {
        req = req.header(k, v);
    }
    if let Some(b) = body {
        req = req.body(b);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let status = resp.status().as_u16();
    let resp_headers = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect::<Vec<_>>();
    // 提前拦截声明超限的 Content-Length，避免先读满内存再报错
    if let Some(cl) = resp.content_length() {
        if cl > max_bytes as u64 {
            return Err(ApiError::bad_request("响应体积超过上限"));
        }
    }
    let mut received: usize = 0;
    let mut chunks: Vec<u8> = Vec::new();
    let mut stream = resp.bytes_stream();
    use futures::StreamExt;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| ApiError::bad_request(e.to_string()))?;
        received += chunk.len();
        if received > max_bytes {
            return Err(ApiError::bad_request("响应体积超过上限"));
        }
        chunks.extend_from_slice(&chunk);
    }
    Ok(PinnedResponse {
        status,
        headers: resp_headers,
        body: chunks,
    })
}

pub struct PinnedResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_private_ipv4_vectors() {
        for v in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.1.1",
            "172.16.0.1",
            "172.31.255.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "0.1.2.3",
            "224.0.0.1",
            "239.255.255.1",
            "240.0.0.1",
            "255.255.255.255",
            "192.0.0.8",
            "192.0.2.1",
            "198.18.0.1",
            "198.19.255.1",
        ] {
            assert!(is_private_ip(v), "应判定私网: {}", v);
        }
        for v in [
            "8.8.8.8",
            "1.1.1.1",
            "216.23.81.239",
            "172.32.0.1",
            "172.15.255.1",
            "100.63.0.1",
            "100.128.0.1",
        ] {
            assert!(!is_private_ip(v), "不应判定私网: {}", v);
        }
    }

    #[test]
    fn test_private_ipv6_vectors() {
        for v in [
            "::",
            "::1",
            "[::1]",
            "[::ffff:127.0.0.1]",
            "::ffff:127.0.0.1",
            "::ffff:7f00:1",
            "::ffff:10.0.0.5",
            "::ffff:a00:5",
            "::127.0.0.1",
            "2002:7f00:1",
            "64:ff9b::7f00:1",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "fe90::1",
            "fea0::1",
            "feb0::1",
            "fec0::1",
            "ff02::1",
            "0:0:0:0:0:0:0:1",
            "0000:0000:0000:0000:0000:0000:0000:0001",
            "::0",
            "0:0:0:0:0:ffff:7f00:1",
            "2001:0000:4136:e378:8000:63bf:3fff:fdd2",
            "fe80::1%eth0",
            "",
            "garbage",
        ] {
            assert!(is_private_ip(v), "应判定私网: {}", v);
        }
        for v in ["2606:4700::1", "2a0e:97c0::1"] {
            assert!(!is_private_ip(v), "不应判定私网: {}", v);
        }
    }

    #[test]
    fn test_normalize_ip_for_check() {
        assert_eq!(normalize_ip_for_check("[::1]"), "::1");
        assert_eq!(normalize_ip_for_check(" ::1 "), "::1");
    }

    #[test]
    fn test_forbidden_hostnames() {
        assert!(is_forbidden_hostname("localhost"));
        assert!(is_forbidden_hostname("LOCALHOST."));
        assert!(is_forbidden_hostname("foo.local"));
        assert!(is_forbidden_hostname("foo.localhost"));
        assert!(is_forbidden_hostname("bar.internal"));
        assert!(!is_forbidden_hostname("example.com"));
    }
}
