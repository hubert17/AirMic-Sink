use axum::http::HeaderMap;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

const MAX_FAILED_ATTEMPTS: usize = 10;
const WINDOW_DURATION: Duration = Duration::from_secs(60);
const MAX_TRACKED_IPS: usize = 4096;

/// Constant-time passcode check (`subtle::ConstantTimeEq`) without leaking expected length.
pub fn verify_passcode(provided: &str, expected: &str) -> bool {
    let a = provided.trim().as_bytes();
    let b = expected.trim().as_bytes();
    if b.is_empty() {
        return false;
    }
    let mut eq = (a.len() as u64).ct_eq(&(b.len() as u64));
    for (i, &eb) in b.iter().enumerate() {
        let ab = a.get(i).copied().unwrap_or(0);
        eq &= ab.ct_eq(&eb);
    }
    bool::from(eq)
}

fn normalize_rate_limit_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        // Aggregate IPv6 clients by /64 prefix to prevent trivial address-rotation bypasses
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (!0_u128 << 64))),
    }
}

fn is_trusted_local_proxy(ip: IpAddr) -> bool {
    if ip.is_loopback() {
        return true;
    }
    // OrbStack / local VM bridge (RFC 2544 198.18.0.0/15) when `Bind 0.0.0.0` is enabled
    matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 198 && matches!(v4.octets()[1], 18 | 19))
}

/// Extracts real client IP behind local Cloudflare Tunnel / reverse proxies.
/// Forwarding headers are ONLY honored when the TCP peer is loopback (`127.0.0.1` / `::1`)
/// or an OrbStack local VM bridge (`198.18.0.0/15`).
pub fn extract_client_ip(headers: &HeaderMap, peer: SocketAddr) -> IpAddr {
    if !is_trusted_local_proxy(peer.ip()) {
        return peer.ip();
    }
    if let Some(cf) = headers
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<IpAddr>().ok())
    {
        return cf;
    }
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        let mut last_valid = None;
        for part in xff.split(',').rev() {
            if let Ok(ip) = part.trim().parse::<IpAddr>() {
                if !ip.is_loopback() {
                    return ip;
                }
                last_valid.get_or_insert(ip);
            }
        }
        if let Some(ip) = last_valid {
            return ip;
        }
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
        let key = normalize_rate_limit_ip(ip);
        let mut map = self.failures.lock();
        let now = Instant::now();
        if let Some(q) = map.get_mut(&key) {
            while let Some(&front) = q.front() {
                if now.duration_since(front) > WINDOW_DURATION {
                    q.pop_front();
                } else {
                    break;
                }
            }
            if q.is_empty() {
                map.remove(&key);
                return false;
            }
            return q.len() >= MAX_FAILED_ATTEMPTS;
        }
        false
    }

    pub fn record_failure(&self, ip: IpAddr) {
        let key = normalize_rate_limit_ip(ip);
        let mut map = self.failures.lock();
        let now = Instant::now();

        if !map.contains_key(&key) && map.len() >= MAX_TRACKED_IPS {
            map.retain(|_, q| {
                while let Some(&front) = q.front() {
                    if now.duration_since(front) > WINDOW_DURATION {
                        q.pop_front();
                    } else {
                        break;
                    }
                }
                !q.is_empty()
            });
            if map.len() >= MAX_TRACKED_IPS
                && let Some(oldest_key) = map
                    .iter()
                    .min_by_key(|(_, q)| q.front().copied().unwrap_or(now))
                    .map(|(k, _)| *k)
            {
                map.remove(&oldest_key);
            }
        }

        let q = map.entry(key).or_default();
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
        let key = normalize_rate_limit_ip(ip);
        self.failures.lock().remove(&key);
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

    #[test]
    fn ignores_spoofed_headers_from_non_loopback_and_aggregates_ipv6_slash_64() {
        let mut headers = HeaderMap::new();
        headers.insert("cf-connecting-ip", HeaderValue::from_static("1.2.3.4"));
        let lan_peer = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 50), 40000));
        assert_eq!(extract_client_ip(&headers, lan_peer), lan_peer.ip());

        let orbstack_peer =
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(198, 19, 249, 3), 40000));
        assert_eq!(
            extract_client_ip(&headers, orbstack_peer),
            "1.2.3.4".parse::<IpAddr>().unwrap()
        );

        let limiter = IpRateLimiter::default();
        let v6_a: IpAddr = "2001:db8:abcd:0001::1".parse().unwrap();
        let v6_b: IpAddr = "2001:db8:abcd:0001::dead:beef".parse().unwrap();
        for _ in 0..MAX_FAILED_ATTEMPTS {
            limiter.record_failure(v6_a);
        }
        assert!(limiter.is_blocked(v6_b));
    }
}
