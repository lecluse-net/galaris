use super::*;
use rustls::{ClientConfig, ClientConnection, RootCertStore, pki_types::ServerName};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

// A human administrator can test a local Service. As in admin_network.py,
// never send a probe to metadata, multicast or unspecified destinations.
fn allowed(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    if ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    match ip {
        IpAddr::V4(v) => {
            !v.is_link_local()
                && !matches!(
                    v.octets(),
                    [100, 100, 100, 200] | [168, 63, 129, 16] | [255, 255, 255, 255]
                )
        }
        IpAddr::V6(v) => !v.is_unicast_link_local(),
    }
}

async fn tls(mut socket: TcpStream, host: &str) -> Option<()> {
    let config = tokio::task::spawn_blocking(|| {
        let mut trust = RootCertStore::empty();
        trust.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        ClientConfig::builder_with_provider(Arc::new(crate::core::tls::provider()))
            .with_safe_default_protocol_versions()
            .ok()
            .map(|builder| builder.with_root_certificates(trust).with_no_client_auth())
    })
    .await
    .ok()??;
    let mut client = ClientConnection::new(
        Arc::new(config),
        ServerName::try_from(host.to_owned()).ok()?,
    )
    .ok()?;
    let mut buffer = [0; 16384];
    loop {
        while client.wants_write() {
            let mut output = Vec::new();
            client.write_tls(&mut output).ok()?;
            socket.write_all(&output).await.ok()?;
        }
        if !client.is_handshaking() {
            return Some(());
        }
        let len = socket.read(&mut buffer).await.ok()?;
        if len == 0 {
            return None;
        }
        let mut data = &buffer[..len];
        while !data.is_empty() {
            if client.read_tls(&mut data).ok()? == 0 {
                return None;
            }
            client.process_new_packets().ok()?;
        }
    }
}

pub(super) async fn probe(
    url: &reqwest::Url,
    report: &mut Report<'_>,
) -> Result<SocketAddr, &'static str> {
    let host = url
        .host_str()
        .ok_or("configuration")?
        .trim_matches(['[', ']']);
    let port = url
        .port_or_known_default()
        .filter(|p| *p > 0)
        .ok_or("configuration")?;
    let started = Instant::now();
    let mut addresses = Vec::new();
    let resolved = tokio::net::lookup_host((host, port)).await;
    let dns_failure = match resolved {
        Ok(items) => {
            for address in items {
                if !allowed(address.ip()) {
                    report.step("configuration", "error", "url_invalid", &[], None);
                    return Err("configuration");
                }
                if addresses.len() < 8 && !addresses.contains(&address) {
                    addresses.push(address);
                }
            }
            "dns_no_address"
        }
        Err(_) => "dns_failed",
    };
    if addresses.is_empty() {
        report.step(
            "dns",
            "error",
            dns_failure,
            &[("host", host)],
            Some(started),
        );
        return Err("dns");
    }
    let display = addresses
        .iter()
        .map(|a| a.ip().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    report.step(
        "dns",
        "success",
        "dns_success",
        &[("host", host), ("addresses", &display)],
        Some(started),
    );
    let started = Instant::now();
    for address in addresses {
        let Ok(socket) = TcpStream::connect(address).await else {
            continue;
        };
        report.step(
            "tcp",
            "success",
            "tcp_success",
            &[
                ("address", &address.ip().to_string()),
                ("port", &port.to_string()),
            ],
            Some(started),
        );
        if url.scheme() == "https" {
            let started = Instant::now();
            let (status, key) = if tls(socket, host).await.is_some() {
                ("success", "tls_success")
            } else {
                ("error", "tls_failed")
            };
            report.step("tls", status, key, &[("host", host)], Some(started));
            if status == "error" {
                return Err("tls");
            }
        } else {
            report.step("tls", "skipped", "tls_not_used", &[], None);
        }
        return Ok(address);
    }
    report.step(
        "tcp",
        "error",
        "tcp_failed",
        &[("port", &port.to_string())],
        Some(started),
    );
    Err("tcp")
}
