use axum::http::HeaderMap;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

const MAX_FAILED_ATTEMPTS: usize = 10;
const WINDOW_DURATION: Duration = Duration::from_secs(60);

/// Constant-time passcode check (`subtle::ConstantTimeEq`).
pub fn verify_passcode(provided: &str, expected: &str) -> bool {
    let a = provided.trim().as_bytes();
    let b = expected.trim().as_bytes();
    if a.is_empty() || b.is_empty() || a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

/// Extracts real client IP behind OrbStack / Cloudflare Tunnel / reverse proxies.
/// Prefers `CF-Connecting-IP`, then first IP in `X-Forwarded-For`, then socket peer IP.
pub fn extract_client_ip(headers: &HeaderMap, peer: SocketAddr) -> IpAddr {
    if let Some(cf) = headers
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<IpAddr>().ok())
    {
        return cf;
    }
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok())
        && let Some(first) = xff.split(',').next()
        && let Ok(ip) = first.trim().parse::<IpAddr>()
    {
        return ip;
    }
    peer.ip()
}

/// Sliding-window per-IP rate limiter for brute-force protection.
#[derive(Default)]
pub struct IpRateLimiter {
    failures: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl IpRateLimiter {
    pub fn is_blocked(&self, ip: IpAddr) -> bool {
        let mut map = self.failures.lock();
        let now = Instant::now();
        if let Some(q) = map.get_mut(&ip) {
            while let Some(&front) = q.front() {
                if now.duration_since(front) > WINDOW_DURATION {
                    q.pop_front();
                } else {
                    break;
                }
            }
            if q.is_empty() {
                map.remove(&ip);
                return false;
            }
            return q.len() >= MAX_FAILED_ATTEMPTS;
        }
        false
    }

    pub fn record_failure(&self, ip: IpAddr) {
        let mut map = self.failures.lock();
        let now = Instant::now();
        let q = map.entry(ip).or_default();
        while let Some(&front) = q.front() {
            if now.duration_since(front) > WINDOW_DURATION {
                q.pop_front();
            } else {
                break;
            }
        }
        q.push_back(now);
    }

    pub fn clear_ip(&self, ip: IpAddr) {
        self.failures.lock().remove(&ip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use std::net::{Ipv4Addr, SocketAddrV4};

    #[test]
    fn constant_time_passcode_validation() {
        assert!(verify_passcode("ABCD-1234", "ABCD-1234"));
        assert!(verify_passcode("  ABCD-1234 ", "ABCD-1234"));
        assert!(!verify_passcode("ABCD-1235", "ABCD-1234"));
        assert!(!verify_passcode("", "ABCD-1234"));
        assert!(!verify_passcode("short", "ABCD-1234"));
    }

    #[test]
    fn extracts_cf_connecting_ip_and_rate_limits_real_client() {
        let mut headers = HeaderMap::new();
        headers.insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.42"));
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("198.51.100.1, 10.0.0.1"),
        );
        let peer = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 55555));
        let ip = extract_client_ip(&headers, peer);
        assert_eq!(ip, "203.0.113.42".parse::<IpAddr>().unwrap());

        let limiter = IpRateLimiter::default();
        for _ in 0..MAX_FAILED_ATTEMPTS {
            assert!(!limiter.is_blocked(ip));
            limiter.record_failure(ip);
        }
        assert!(limiter.is_blocked(ip));
        assert!(!limiter.is_blocked(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    }
}
