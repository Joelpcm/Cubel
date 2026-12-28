//! Requests to addresses that somebody writes in the panel, such as webhooks.

use reqwest::{
    Client, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    redirect::Policy,
};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

#[derive(Debug)]
pub struct Blocked;

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("that address belongs to this machine or to the metadata service of a cloud")
    }
}

impl std::error::Error for Blocked {}

/// Whether nothing written by a user may connect there. The local network is
/// allowed: many people run their automations in it.
pub fn is_blocked(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.octets()[0] == 0
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4 == Ipv4Addr::new(100, 100, 100, 200)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
                || v6 == Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)
        }
    }
}

/// An address written as numbers never goes through the resolver.
fn check(url: &Url) -> Result<(), Blocked> {
    let host = url.host_str().unwrap_or_default().trim_start_matches('[').trim_end_matches(']');
    if host.parse().is_ok_and(is_blocked) { Err(Blocked) } else { Ok(()) }
}

struct Guarded;

impl Resolve for Guarded {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let allowed: Vec<SocketAddr> = found.filter(|address| !is_blocked(address.ip())).collect();
            if allowed.is_empty() { Err(Blocked.into()) } else { Ok(Box::new(allowed.into_iter()) as Addrs) }
        })
    }
}

/// Sends requests to addresses of users, checking each one when connecting.
pub struct Outside {
    client: Client,
}

impl Outside {
    pub fn new(timeout: Duration) -> reqwest::Result<Self> {
        let client = Client::builder()
            .user_agent(concat!("Cubel/", env!("CARGO_PKG_VERSION")))
            .timeout(timeout)
            .no_proxy()
            .dns_resolver(Arc::new(Guarded))
            .redirect(Policy::custom(|attempt| {
                if attempt.previous().len() > 5 {
                    attempt.error("too many redirects")
                } else if let Err(blocked) = check(attempt.url()) {
                    attempt.error(blocked)
                } else {
                    attempt.follow()
                }
            }))
            .build()?;
        Ok(Self { client })
    }

    pub fn post(&self, url: &str) -> anyhow::Result<reqwest::RequestBuilder> {
        let url = Url::parse(url)?;
        anyhow::ensure!(matches!(url.scheme(), "http" | "https"), "only http and https addresses can be used");
        check(&url)?;
        Ok(self.client.post(url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_which_addresses_are_dangerous() {
        for address in [
            "127.0.0.1",
            "127.9.9.9",
            "0.0.0.0",
            "169.254.169.254",
            "100.100.100.200",
            "224.0.0.1",
            "::1",
            "::",
            "::ffff:127.0.0.1",
            "fe80::1",
            "fd00:ec2::254",
        ] {
            assert!(is_blocked(address.parse().unwrap()), "{address}");
        }
        for address in ["192.168.1.10", "10.0.0.5", "162.159.128.233", "fd12::1", "2606:4700::1111"] {
            assert!(!is_blocked(address.parse().unwrap()), "{address}");
        }
    }

    #[tokio::test]
    async fn never_reaches_this_machine() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let outside = Outside::new(Duration::from_secs(5)).unwrap();
        // Other ways to write 127.0.0.1 become the same address when parsed.
        for host in ["127.0.0.1", "2130706433", "0x7f.1", "[::1]", "[::ffff:127.0.0.1]"] {
            assert!(outside.post(&format!("http://{host}:{port}/")).is_err(), "{host}");
        }
        let error = outside.post(&format!("http://localhost:{port}/")).unwrap().send().await.unwrap_err();
        assert!(format!("{error:?}").contains("Blocked"), "{error:?}");
        assert!(tokio::time::timeout(Duration::from_millis(50), listener.accept()).await.is_err());
        assert!(outside.post("file:///etc/passwd").is_err());
    }
}
