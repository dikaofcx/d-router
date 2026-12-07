use reqwest::{Client, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::net::lookup_host;
use url::{Host, Url};

const MAX_URL_LENGTH: usize = 2_048;
const MAX_ALERTS: usize = 25;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookTargetInput {
    pub url: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WebhookAlert {
    pub id: String,
    pub category: String,
    pub severity: String,
    pub title: String,
    pub detail: String,
    #[serde(default)]
    pub observed_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlertBatchInput {
    pub alerts: Vec<WebhookAlert>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebhookError {
    InvalidTarget,
    InvalidPayload,
    Unreachable,
    Rejected,
}

pub fn validate_target(raw: &str) -> Result<Url, WebhookError> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_URL_LENGTH {
        return Err(WebhookError::InvalidTarget);
    }
    let url = Url::parse(raw).map_err(|_| WebhookError::InvalidTarget)?;
    let Some(host) = url.host() else {
        return Err(WebhookError::InvalidTarget);
    };
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(WebhookError::InvalidTarget);
    }
    match url.scheme() {
        "https"
            if match host {
                Host::Ipv4(address) => is_public_ip(IpAddr::V4(address)),
                Host::Ipv6(address) => is_public_ip(IpAddr::V6(address)),
                Host::Domain(_) => true,
            } =>
        {
            Ok(url)
        }
        "http" if is_loopback_host(host) => Ok(url),
        _ => Err(WebhookError::InvalidTarget),
    }
}

pub async fn send_test(raw_url: &str) -> Result<u16, WebhookError> {
    let payload = json!({
        "source": "d-router",
        "event": "alert.test",
        "message": "Test delivery from D-router",
    });
    send_payload(raw_url, &payload).await
}

pub async fn send_alerts(raw_url: &str, alerts: Vec<WebhookAlert>) -> Result<u16, WebhookError> {
    let alerts = validate_alerts(alerts)?;
    let payload = json!({
        "source": "d-router",
        "event": "alerts.active",
        "alerts": alerts,
    });
    send_payload(raw_url, &payload).await
}

fn validate_alerts(alerts: Vec<WebhookAlert>) -> Result<Vec<WebhookAlert>, WebhookError> {
    if alerts.is_empty() || alerts.len() > MAX_ALERTS {
        return Err(WebhookError::InvalidPayload);
    }
    for alert in &alerts {
        if !valid_text(&alert.id, 180)
            || !matches!(
                alert.category.as_str(),
                "quota" | "availability" | "budget" | "cost"
            )
            || !matches!(alert.severity.as_str(), "warning" | "critical")
            || !valid_text(&alert.title, 160)
            || !valid_text(&alert.detail, 800)
            || alert
                .observed_at
                .as_ref()
                .is_some_and(|value| value.len() > 64)
        {
            return Err(WebhookError::InvalidPayload);
        }
    }
    Ok(alerts)
}

fn valid_text(value: &str, max_length: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_length && !value.chars().any(char::is_control)
}

async fn send_payload(raw_url: &str, payload: &Value) -> Result<u16, WebhookError> {
    let url = validate_target(raw_url)?;
    let client = target_client(&url).await?;
    let response = client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(payload)
        .send()
        .await
        .map_err(|_| WebhookError::Unreachable)?;
    let status = response.status();
    if !status.is_success() {
        return Err(WebhookError::Rejected);
    }
    Ok(status.as_u16())
}

async fn target_client(url: &Url) -> Result<Client, WebhookError> {
    let host = url.host_str().ok_or(WebhookError::InvalidTarget)?;
    let port = url
        .port_or_known_default()
        .ok_or(WebhookError::InvalidTarget)?;
    let local_host = is_loopback_host(url.host().ok_or(WebhookError::InvalidTarget)?);
    let addresses: Vec<SocketAddr> = lookup_host((host, port))
        .await
        .map_err(|_| WebhookError::Unreachable)?
        .collect();
    if addresses.is_empty() {
        return Err(WebhookError::Unreachable);
    }
    if local_host {
        if addresses.iter().any(|address| !address.ip().is_loopback()) {
            return Err(WebhookError::InvalidTarget);
        }
    } else if addresses.iter().any(|address| !is_public_ip(address.ip())) {
        return Err(WebhookError::InvalidTarget);
    }

    let mut builder = Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(Policy::none())
        .no_proxy();
    if !matches!(url.host(), Some(Host::Ipv4(_) | Host::Ipv6(_))) {
        builder = builder.resolve_to_addrs(host, &addresses);
    }
    builder.build().map_err(|_| WebhookError::Unreachable)
}

fn is_loopback_host(host: Host<&str>) -> bool {
    match host {
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
        Host::Domain(name) => {
            let normalized = name.trim_end_matches('.');
            normalized.eq_ignore_ascii_case("localhost")
                || normalized.to_ascii_lowercase().ends_with(".localhost")
        }
    }
}

fn is_public_ip(address: IpAddr) -> bool {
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
                return is_public_ip(IpAddr::V4(std::net::Ipv4Addr::new(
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

    #[test]
    fn target_validation_requires_https_except_loopback_http() {
        assert!(validate_target("https://hooks.example.test/path/token").is_ok());
        assert!(validate_target("http://127.0.0.1:9000/hook").is_ok());
        assert!(validate_target("http://localhost:9000/hook").is_ok());
        for target in [
            "http://hooks.example.test/hook",
            "ftp://localhost/hook",
            "https://user:pass@hooks.example.test/hook",
            "https://hooks.example.test/hook#fragment",
            "https://127.0.0.1/hook",
            "https://hooks.example.test/this-path-is-ignored",
        ] {
            if target == "https://hooks.example.test/this-path-is-ignored" {
                assert!(validate_target(target).is_ok());
            } else {
                assert!(validate_target(target).is_err(), "accepted {target}");
            }
        }
        assert!(validate_target(&format!("https://{}.test/hook", "a".repeat(2_050))).is_err());
    }

    #[test]
    fn network_filter_blocks_non_public_ranges_and_allows_public_addresses() {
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
            "::1",
            "fc00::1",
            "fe80::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!is_public_ip(address.parse().unwrap()), "allowed {address}");
        }
        assert!(is_public_ip("8.8.8.8".parse().unwrap()));
        assert!(is_public_ip("2606:4700:4700::1111".parse().unwrap()));
    }

    #[test]
    fn alert_payload_is_bounded_to_known_metadata() {
        let valid = WebhookAlert {
            id: "quota:provider-1".to_owned(),
            category: "quota".to_owned(),
            severity: "warning".to_owned(),
            title: "Capacity running low".to_owned(),
            detail: "Provider reported 10 units remaining.".to_owned(),
            observed_at: None,
        };
        assert!(validate_alerts(vec![valid.clone()]).is_ok());
        let mut invalid = valid.clone();
        invalid.category = "request_body".to_owned();
        assert_eq!(
            validate_alerts(vec![invalid]),
            Err(WebhookError::InvalidPayload)
        );
        assert_eq!(
            validate_alerts(Vec::new()),
            Err(WebhookError::InvalidPayload)
        );
        assert_eq!(
            validate_alerts(vec![valid; MAX_ALERTS + 1]),
            Err(WebhookError::InvalidPayload)
        );
    }

    #[tokio::test]
    async fn sends_only_a_test_event_to_a_local_mock_and_rejects_non_2xx() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut chunk = [0_u8; 2_048];
            loop {
                let read = stream.read(&mut chunk).await.unwrap();
                if read == 0 {
                    break;
                }
                bytes.extend_from_slice(&chunk[..read]);
                if let Some(header_end) = bytes.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    let header_text = String::from_utf8_lossy(&bytes[..header_end]);
                    let content_length = header_text
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .or_else(|| line.strip_prefix("Content-Length:"))
                        })
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if bytes.len() >= header_end + 4 + content_length {
                        break;
                    }
                }
            }
            let request = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
            assert!(request.contains("\"event\":\"alert.test\""));
            assert!(!request.contains("api_key"));
            stream
                .write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let url = format!("http://{address}/hook");
        assert_eq!(
            send_test(&url).await.unwrap(),
            reqwest::StatusCode::NO_CONTENT.as_u16()
        );
        server.await.unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = [0_u8; 1_024];
            let _ = stream.read(&mut buffer).await.unwrap();
            stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        });
        assert_eq!(
            send_test(&format!("http://{address}/hook")).await,
            Err(WebhookError::Rejected)
        );
        server.await.unwrap();
    }
}
