//! Suggest sharing origins without opening ports or contacting another host.
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

pub(super) const DEFAULT_BIND: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);

/// Legacy HTTP sharing may advertise the API even without browser assets.
pub(super) fn suggest_remote(
    explicit: Option<&str>,
    listener: SocketAddr,
    web_port: Option<u16>,
    routed_ip: Option<Ipv4Addr>,
) -> Result<AddressSuggestion, String> {
    suggest(explicit, listener, true, web_port, routed_ip)
}

pub(super) fn mobile_https_origin(value: &str) -> Result<(String, String), String> {
    let origin = work_node_service::public_address(value)?;
    if !origin.0.starts_with("https://") {
        return Err("App 授权地址必须使用 HTTPS".into());
    }
    if origin.1.ends_with(":0") {
        return Err("App 授权地址必须使用非零端口".into());
    }
    Ok(origin)
}

pub(super) fn suggest_mobile_tls(
    explicit: Option<&str>,
    listener: SocketAddr,
    routed_ip: Option<Ipv4Addr>,
) -> Result<Option<(String, String)>, String> {
    if let Some(value) = explicit {
        return mobile_https_origin(value)
            .map(Some)
            .map_err(|error| format!("RPI_WORK_APP_TLS_PUBLIC_URL 无效：{error}"));
    }
    let ip = match listener.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            routed_ip.filter(Ipv4Addr::is_private).map(IpAddr::V4)
        }
        ip if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
        _ => None,
    };
    ip.map(|ip| {
        let address = SocketAddr::new(ip, listener.port());
        mobile_https_origin(&format!("https://{address}"))
    })
    .transpose()
}

#[derive(Default)]
pub(super) struct AddressSuggestion {
    pub url: String,
    /// Only the exact automatic direct-Web authority, never a wildcard.
    pub direct_host: Option<String>,
}

/// UDP connect selects a local route; no packet is sent (there is no send call).
/// This deliberately does not promise reachability or enumerate all adapters.
pub(super) fn routed_lan_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if ip.is_private() => Some(ip),
        _ => None,
    }
}

pub(super) fn suggest(
    explicit: Option<&str>,
    listener: SocketAddr,
    assets: bool,
    web_port: Option<u16>,
    routed_ip: Option<Ipv4Addr>,
) -> Result<AddressSuggestion, String> {
    if let Some(value) = explicit {
        let (url, _) = work_node_service::public_address(value)?;
        return Ok(AddressSuggestion {
            url,
            direct_host: None,
        });
    }
    let direct = web_port.is_none();
    let port = if let Some(port) = web_port {
        port
    } else if !listener.ip().is_loopback() && assets {
        listener.port()
    } else {
        return Ok(AddressSuggestion::default());
    };
    // A proxy has its own listener; never derive its host from the API bind.
    let ip = if direct {
        match listener.ip() {
            IpAddr::V4(ip) if ip.is_private() => Some(ip),
            IpAddr::V4(ip) if ip.is_unspecified() => routed_ip.filter(Ipv4Addr::is_private),
            _ => None,
        }
    } else {
        routed_ip.filter(Ipv4Addr::is_private)
    };
    let Some(ip) = ip.filter(|_| port != 0) else {
        return Ok(AddressSuggestion::default());
    };
    let (url, authority) = work_node_service::public_address(&format!("http://{ip}:{port}"))?;
    Ok(AddressSuggestion {
        url,
        direct_host: direct.then_some(authority),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn listener(value: &str) -> SocketAddr {
        value.parse().unwrap()
    }
    // Match the optional route observation supplied to both suggestion helpers.
    #[allow(clippy::unnecessary_wraps)]
    fn lan() -> Option<Ipv4Addr> {
        Some(Ipv4Addr::new(192, 168, 1, 8))
    }

    #[test]
    fn explicit_origin_wins_without_network_detection() {
        let result = suggest(
            Some("https://work.example"),
            listener("127.0.0.1:3031"),
            false,
            Some(4180),
            None,
        )
        .unwrap();
        assert_eq!(result.url, "https://work.example/");
        assert!(result.direct_host.is_none());
        assert!(
            suggest(
                Some("https://user:secret@work.example"),
                listener("0.0.0.0:3031"),
                true,
                None,
                lan()
            )
            .is_err()
        );
    }

    #[test]
    fn proxy_uses_its_own_port_and_does_not_open_the_api() {
        let result = suggest(None, listener("127.0.0.1:3031"), false, Some(4180), lan()).unwrap();
        assert_eq!(result.url, "http://192.168.1.8:4180/");
        assert!(result.direct_host.is_none());
    }

    #[test]
    fn direct_web_requires_assets_and_non_loopback_listener() {
        for (bind, assets) in [
            ("127.0.0.1:3031", true),
            ("0.0.0.0:3031", false),
            ("127.0.0.1:3031", false),
        ] {
            let result = suggest(None, listener(bind), assets, None, lan()).unwrap();
            assert_eq!(result.url, "");
        }
        let result = suggest(None, listener("0.0.0.0:3031"), true, None, lan()).unwrap();
        assert_eq!(result.url, "http://192.168.1.8:3031/");
        assert_eq!(result.direct_host.as_deref(), Some("192.168.1.8:3031"));
    }

    #[test]
    fn specific_listener_wins_over_the_default_route_only_for_direct_web() {
        let direct = suggest(None, listener("10.2.3.4:3031"), true, None, lan()).unwrap();
        assert_eq!(direct.url, "http://10.2.3.4:3031/");
        let proxy = suggest(None, listener("10.2.3.4:3031"), true, Some(4180), lan()).unwrap();
        assert_eq!(proxy.url, "http://192.168.1.8:4180/");
    }

    #[test]
    fn default_listener_suggests_remote_api_without_web_assets() {
        assert_eq!(DEFAULT_BIND, IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let bind = SocketAddr::new(DEFAULT_BIND, 3031);
        let remote = suggest_remote(None, bind, None, lan()).unwrap();
        assert_eq!(remote.url, "http://192.168.1.8:3031/");
        assert_eq!(remote.direct_host.as_deref(), Some("192.168.1.8:3031"));
        assert_eq!(suggest(None, bind, false, None, lan()).unwrap().url, "");
    }

    #[test]
    fn remote_address_respects_explicit_loopback_and_proxy_configuration() {
        assert_eq!(
            suggest_remote(None, listener("127.0.0.1:3031"), None, lan())
                .unwrap()
                .url,
            ""
        );
        let remote = suggest_remote(None, listener("127.0.0.1:3031"), Some(4180), lan()).unwrap();
        assert_eq!(remote.url, "http://192.168.1.8:4180/");
        assert!(remote.direct_host.is_none());
        let explicit = suggest_remote(
            Some("https://node.example"),
            listener("127.0.0.1:3031"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(explicit.url, "https://node.example/");
        assert_eq!(
            suggest_remote(None, listener("0.0.0.0:3031"), None, None)
                .unwrap()
                .url,
            ""
        );
        assert_eq!(
            suggest_remote(None, listener("0.0.0.0:0"), None, lan())
                .unwrap()
                .url,
            ""
        );
    }

    #[test]
    fn app_tls_suggests_the_listener_port_on_the_bound_or_routed_address() {
        for (bind, url, authority) in [
            (
                "0.0.0.0:13033",
                "https://192.168.1.8:13033/",
                "192.168.1.8:13033",
            ),
            (
                "10.2.3.4:23456",
                "https://10.2.3.4:23456/",
                "10.2.3.4:23456",
            ),
            (
                "[fd00::1]:13033",
                "https://[fd00::1]:13033/",
                "[fd00::1]:13033",
            ),
        ] {
            assert_eq!(
                suggest_mobile_tls(None, listener(bind), lan()).unwrap(),
                Some((url.into(), authority.into())),
            );
        }
        assert_eq!(
            suggest_mobile_tls(None, listener("127.0.0.1:13033"), lan()).unwrap(),
            None,
        );
        assert_eq!(
            suggest_mobile_tls(None, listener("0.0.0.0:13033"), None).unwrap(),
            None,
        );
    }

    #[test]
    fn app_tls_public_url_is_a_normalized_https_origin_with_an_exact_authority() {
        let bind = listener("127.0.0.1:13033");
        assert_eq!(
            suggest_mobile_tls(Some(" HTTPS://Node.Example:443 "), bind, None).unwrap(),
            Some(("https://node.example/".into(), "node.example".into())),
        );
        for invalid in [
            "http://node.example",
            "https://node.example/api",
            "https://node.example/?query",
            "https://node.example:0/",
            "https://user@node.example",
        ] {
            assert!(suggest_mobile_tls(Some(invalid), bind, lan()).is_err());
        }
    }

    #[test]
    fn missing_or_unsuitable_network_never_produces_a_fake_qr() {
        for ip in [
            None,
            Some(Ipv4Addr::LOCALHOST),
            Some(Ipv4Addr::UNSPECIFIED),
            Some(Ipv4Addr::new(169, 254, 1, 2)),
            Some(Ipv4Addr::new(8, 8, 8, 8)),
        ] {
            assert_eq!(
                suggest(None, listener("0.0.0.0:3031"), true, None, ip)
                    .unwrap()
                    .url,
                ""
            );
        }
        assert_eq!(
            suggest(None, listener("[::]:3031"), true, None, lan())
                .unwrap()
                .url,
            ""
        );
        assert_eq!(
            suggest(None, listener("0.0.0.0:0"), true, None, lan())
                .unwrap()
                .url,
            ""
        );
    }
}
