use anyhow::{ensure, Result};
use poem::http::uri::Authority;
use serde::Serialize;
use std::{collections::BTreeMap, net::Ipv6Addr};

#[derive(Clone, Default, Serialize)]
pub(crate) struct ProxySettings {
    pub(crate) url: Option<String>,
    pub(crate) plugins: BTreeMap<String, bool>,
}

impl ProxySettings {
    pub(crate) fn url_for(&self, id: &str) -> Option<&str> {
        self.url
            .as_deref()
            .filter(|_| self.plugins.get(id) == Some(&true))
    }
}

pub(crate) fn validate_proxy_url(url: Option<&str>) -> Result<()> {
    ensure!(
        url.is_none_or(is_http_origin),
        "proxy URL must be an HTTP or HTTPS origin without credentials, path, query, or fragment"
    );
    Ok(())
}

fn is_http_origin(url: &str) -> bool {
    let Some((scheme, origin)) = url.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let origin = origin.strip_suffix('/').unwrap_or(origin);
    if origin.contains('@') {
        return false;
    }
    let Ok(authority) = origin.parse::<Authority>() else {
        return false;
    };
    let host = authority.host();
    let valid_host = match host.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        Some(ip) => ip.parse::<Ipv6Addr>().is_ok(),
        None => {
            let host = host.strip_suffix('.').unwrap_or(host);
            host.len() <= 253
                && host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
                && valid_ipv4_or_dns(host)
        }
    };
    valid_host
        && origin.strip_prefix(host).is_some_and(|port| {
            port.is_empty()
                || port.strip_prefix(':').is_some_and(|port| {
                    port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
                })
        })
}

fn valid_ipv4_or_dns(host: &str) -> bool {
    fn hex(part: &str) -> Option<&str> {
        part.strip_prefix("0x").or_else(|| part.strip_prefix("0X"))
    }
    fn number(part: &str) -> Option<u32> {
        match hex(part) {
            Some("") => Some(0),
            Some(digits) => u32::from_str_radix(digits, 16).ok(),
            None if part.starts_with('0') => u32::from_str_radix(part, 8).ok(),
            None => part.parse().ok(),
        }
    }

    // HTTP URL parsers treat a numeric final label as IPv4, not as DNS.
    let mut labels = host.rsplit('.');
    let last = labels.next().unwrap_or_default();
    if !last.bytes().all(|b| b.is_ascii_digit())
        && !hex(last).is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return true;
    }
    let leading = labels.clone().count();
    leading < 4
        && number(last).is_some_and(|last| last <= u32::MAX >> (8 * leading))
        && labels.all(|label| number(label).is_some_and(|n| n <= 255))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_http_origins() {
        for url in [
            "http://localhost",
            "HTTPS://proxy.example:8080/",
            "http://[::1]:8080",
            "http://127.0.0.1:8080",
            "http://127.1",
            "http://0x7f000001",
            "http://127.0.proxy-v2.example",
        ] {
            assert!(validate_proxy_url(Some(url)).is_ok(), "{url}");
        }
        for url in [
            "http:///proxy.example",
            "http://:8080",
            "http://@proxy.example",
            "http://user@proxy.example",
            "http://proxy.example/path",
            "http://proxy.example?",
            "http://proxy.example#",
            "http://proxy.example//",
            "http://proxy.example\\",
            "http://proxy\t.example",
            "http://proxy\0.example",
            "http://proxy.example:",
            "http://proxy.example:+80",
            "http://proxy.example:65536",
            "http://[invalid]",
            "http://proxy..example",
            "http://127.0.0.256",
            "http://127.0.0.256.",
            "http://127.0.0.08",
            "http://1.2.3.4.5",
            "http://4294967296",
            "http://proxy.123",
            "socks5://proxy.example",
        ] {
            let error = validate_proxy_url(Some(url)).unwrap_err();
            assert!(!error.to_string().contains(url));
        }
    }
}
