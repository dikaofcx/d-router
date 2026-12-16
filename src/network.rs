use reqwest::{Client, redirect::Policy};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::net::lookup_host;
use url::{Host, Url};

const MAX_URL_LENGTH: usize = 2_048;
const MAX_RESOLVED_ADDRESSES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndpointError {
    InvalidUrl,
    BlockedAddress,
    Unreachable,
    TooManyAddresses,
    ClientBuild,
}

impl EndpointError {
    pub fn is_policy_rejection(self) -> bool {
        matches!(
            self,
            Self::InvalidUrl | Self::BlockedAddress | Self::TooManyAddresses
        )
    }
}

pub async fn prepare_client(
    raw_url: &str,
    timeout: Duration,
) -> Result<(Client, Url), EndpointError> {
    prepare_client_with_policy(raw_url, timeout, true).await
}

/// Prepare a client for fetching caller-supplied remote resources.
/// Unlike provider endpoints, loopback is never allowed in this mode.
pub async fn prepare_public_client(
    raw_url: &str,
    timeout: Duration,
) -> Result<(Client, Url), EndpointError> {
    prepare_client_with_policy(raw_url, timeout, false).await
}

async fn prepare_client_with_policy(
    raw_url: &str,
    timeout: Duration,
    allow_loopback: bool,
) -> Result<(Client, Url), EndpointError> {
    if raw_url.trim().is_empty() || raw_url.len() > MAX_URL_LENGTH {
        return Err(EndpointError::InvalidUrl);
    }
    let url = Url::parse(raw_url).map_err(|_| EndpointError::InvalidUrl)?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(EndpointError::InvalidUrl);
    }
    let host = url.host().ok_or(EndpointError::InvalidUrl)?;
    let local_host = is_loopback_host(&host);
    if !allow_loopback && local_host {
        return Err(EndpointError::BlockedAddress);
    }
    if !matches!(url.scheme(), "https") && !(url.scheme() == "http" && local_host) {
        return Err(EndpointError::BlockedAddress);
    }
    let host_name = url.host_str().ok_or(EndpointError::InvalidUrl)?;
    let port = url
        .port_or_known_default()
        .ok_or(EndpointError::InvalidUrl)?;
    let addresses = match &host {
        Host::Ipv4(address) => vec![SocketAddr::new(IpAddr::V4(*address), port)],
        Host::Ipv6(address) => vec![SocketAddr::new(IpAddr::V6(*address), port)],
        Host::Domain(domain) => {
            let mut addresses = Vec::with_capacity(4);
            let resolved =
                tokio::time::timeout(Duration::from_secs(5), lookup_host((*domain, port)))
                    .await
                    .map_err(|_| EndpointError::Unreachable)?
                    .map_err(|_| EndpointError::Unreachable)?;
            for address in resolved {
                if addresses.len() == MAX_RESOLVED_ADDRESSES {
                    return Err(EndpointError::TooManyAddresses);
                }
                addresses.push(address);
            }
            addresses
        }
    };
    if addresses.is_empty() {
        return Err(EndpointError::Unreachable);
    }
    let allowed = if allow_loopback {
        addresses_are_allowed(&host, &addresses)
    } else {
        addresses.iter().all(|address| is_public_ip(address.ip()))
    };
    if !allowed {
        return Err(EndpointError::BlockedAddress);
    }

    let mut builder = Client::builder()
        .timeout(timeout)
        .redirect(Policy::none())
        .no_proxy();
    if matches!(&host, Host::Domain(_)) {
        builder = builder.resolve_to_addrs(host_name, &addresses);
    }
    let client = builder.build().map_err(|_| EndpointError::ClientBuild)?;
    Ok((client, url))
}

fn addresses_are_allowed(host: &Host<&str>, addresses: &[SocketAddr]) -> bool {
    if addresses.is_empty() {
        return false;
    }
    let local_host = is_loopback_host(host);
    addresses.iter().all(|address| {
        if local_host {
            is_loopback_ip(address.ip())
        } else {
            is_public_ip(address.ip())
        }
    })
}

pub(crate) fn is_loopback_host(host: &Host<&str>) -> bool {
    match host {
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => is_loopback_ip(IpAddr::V6(*address)),
        Host::Domain(name) => {
            let normalized = name.trim_end_matches('.');
            normalized.eq_ignore_ascii_case("localhost")
                || normalized.to_ascii_lowercase().ends_with(".localhost")
        }
    }
}

fn is_loopback_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => ip.is_loopback(),
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|mapped| mapped.is_loopback())
        }
    }
}

pub(crate) fn is_public_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_multicast()
                || ip.is_unspecified()
                || a == 0
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192
                    && (b == 168 || (b == 0 && (c == 0 || c == 2)) || (b == 88 && c == 99)))
                || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(ip) => {
            let segments = ip.segments();
            let octets = ip.octets();
            let mapped_v4 = segments[..5] == [0, 0, 0, 0, 0] && segments[5] == 0xffff;
            if mapped_v4 {
                return is_public_ip(IpAddr::V4(Ipv4Addr::new(
                    octets[12], octets[13], octets[14], octets[15],
                )));
            }
            let global_unicast = segments[0] & 0xe000 == 0x2000;
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unicast_link_local()
                || (segments[0] & 0xfe00 == 0xfc00)
                || !global_unicast
                || (segments[0] == 0x2001 && (segments[1] == 0x0db8 || segments[1] <= 0x01ff))
                || segments[0] == 0x2002)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    fn socket(address: &str) -> SocketAddr {
        SocketAddr::new(address.parse().unwrap(), 443)
    }

    #[test]
    fn blocks_private_reserved_and_mapped_addresses_but_accepts_public_unicast() {
        for address in [
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.0.1",
            "192.168.1.1",
            "192.0.2.1",
            "198.18.0.1",
            "203.0.113.1",
            "224.0.0.1",
            "::",
            "::1",
            "fc00::1",
            "fe80::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public_ip(address.parse().unwrap()), "allowed {address}");
        }
        assert!(is_public_ip("8.8.8.8".parse().unwrap()));
        assert!(is_public_ip("2606:4700:4700::1111".parse().unwrap()));
    }

    #[test]
    fn rejects_mixed_dns_answers_and_all_non_loopback_localhost_answers() {
        assert!(addresses_are_allowed(
            &Host::Domain("api.example.test"),
            &[socket("8.8.8.8"), socket("2606:4700:4700::1111")],
        ));
        assert!(!addresses_are_allowed(
            &Host::Domain("api.example.test"),
            &[socket("8.8.8.8"), socket("10.0.0.1")],
        ));
        assert!(addresses_are_allowed(
            &Host::Domain("localhost"),
            &[socket("127.0.0.1"), socket("::1")],
        ));
        assert!(!addresses_are_allowed(
            &Host::Domain("localhost"),
            &[socket("127.0.0.1"), socket("192.168.1.10")],
        ));
        assert!(!addresses_are_allowed(
            &Host::Domain("api.example.test"),
            &[socket("127.0.0.1")],
        ));
    }

    #[test]
    fn identifies_loopback_names_without_matching_lookalike_domains() {
        assert!(is_loopback_host(&Host::Domain("LOCALHOST.")));
        assert!(is_loopback_host(&Host::Domain("ollama.localhost")));
        assert!(!is_loopback_host(&Host::Domain("localhost.example.test")));
    }

    #[tokio::test]
    async fn loopback_provider_is_reachable_but_redirects_are_not_followed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            let _ = stream.read(&mut request).await.unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/private\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let raw_url = format!("http://{address}/v1/models");
        let (client, url) = prepare_client(&raw_url, Duration::from_secs(2))
            .await
            .unwrap();
        let response = client.get(url).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::FOUND);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn private_literal_credentials_and_remote_http_are_rejected_before_request() {
        assert_eq!(
            prepare_client("https://10.0.0.5/v1", Duration::from_secs(1))
                .await
                .unwrap_err(),
            EndpointError::BlockedAddress,
        );
        assert_eq!(
            prepare_client("https://user:pass@example.test/v1", Duration::from_secs(1))
                .await
                .unwrap_err(),
            EndpointError::InvalidUrl,
        );
        assert_eq!(
            prepare_client("http://example.test/v1", Duration::from_secs(1))
                .await
                .unwrap_err(),
            EndpointError::BlockedAddress,
        );
    }
}
