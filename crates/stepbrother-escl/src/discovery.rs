use std::collections::HashSet;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use stepbrother_core::{Result, ScannerError};

/// mDNS service types advertised by eSCL/AirScan scanners.
///
/// `_uscan`/`_uscans` are the standard AirPrint scan types; `_escl` is
/// advertised by some vendors.
pub const ESCL_SERVICE_TYPES: [&str; 3] = [
    "_uscan._tcp.local.",
    "_uscans._tcp.local.",
    "_escl._tcp.local.",
];

/// A scanner found through passive mDNS browsing.
///
/// Discovery only listens to service announcements; creating this value
/// never opens a connection to the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredScanner {
    /// Service instance name, for example `Brother DCP-T820DW`.
    pub name: String,
    /// Announced hostname, without a trailing dot.
    pub hostname: String,
    /// Announced IP addresses, sorted with IPv4 first in practice.
    pub addresses: Vec<IpAddr>,
    /// Announced port (usually 80).
    pub port: u16,
    /// Whether the service is the TLS variant (`_uscans`).
    pub secure: bool,
}

impl DiscoveredScanner {
    /// Returns the scanner base URL for display or manual connection.
    pub fn base_url(&self) -> String {
        base_url(&self.hostname, self.port, &self.addresses, self.secure)
    }
}

/// Browses for eSCL scanners until `timeout` elapses.
///
/// This is passive: it only collects mDNS announcements and does not
/// connect to any discovered device.
pub fn discover(timeout: Duration) -> Result<Vec<DiscoveredScanner>> {
    let daemon = ServiceDaemon::new().map_err(map_error)?;
    let mut receivers = Vec::with_capacity(ESCL_SERVICE_TYPES.len());
    for service_type in ESCL_SERVICE_TYPES {
        receivers.push(daemon.browse(service_type).map_err(map_error)?);
    }

    let deadline = Instant::now() + timeout;
    let mut found = Vec::new();
    while Instant::now() < deadline {
        let mut received_any = false;
        for receiver in &receivers {
            while let Ok(event) = receiver.try_recv() {
                received_any = true;
                if let ServiceEvent::ServiceResolved(info) = event {
                    found.push(from_service_info(&info));
                }
            }
        }
        if !received_any {
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    let _ = daemon.shutdown();
    sort_dedupe(&mut found);
    Ok(found)
}

fn map_error(error: mdns_sd::Error) -> ScannerError {
    ScannerError::ProtocolError(format!("mDNS discovery failed: {error}"))
}

fn from_service_info(info: &ServiceInfo) -> DiscoveredScanner {
    let mut addresses: Vec<IpAddr> = info.get_addresses().iter().copied().collect();
    addresses.sort();
    addresses.dedup();
    DiscoveredScanner {
        name: service_name(info.get_fullname()),
        hostname: info.get_hostname().trim_end_matches('.').to_owned(),
        addresses,
        port: info.get_port(),
        secure: info.get_type().starts_with("_uscans."),
    }
}

fn service_name(fullname: &str) -> String {
    let mut name = fullname;
    for service_type in ESCL_SERVICE_TYPES {
        if let Some(stripped) = name.strip_suffix(service_type) {
            name = stripped;
            break;
        }
    }
    let name = name.trim_end_matches('.');
    if name.is_empty() {
        fullname.trim_end_matches('.').to_owned()
    } else {
        name.to_owned()
    }
}

fn base_url(hostname: &str, port: u16, addresses: &[IpAddr], secure: bool) -> String {
    let scheme = if secure { "https" } else { "http" };
    if let Some(ip) = addresses.iter().find(|addr| addr.is_ipv4()) {
        return format!("{scheme}://{ip}:{port}");
    }
    if let Some(ip) = addresses.first() {
        return format!("{scheme}://[{ip}]:{port}");
    }
    let host = hostname.trim_end_matches('.');
    if host.contains(':') && !host.starts_with('[') {
        format!("{scheme}://[{host}]:{port}")
    } else {
        format!("{scheme}://{host}:{port}")
    }
}

fn sort_dedupe(found: &mut Vec<DiscoveredScanner>) {
    let mut seen = HashSet::new();
    found.retain(|scanner| seen.insert(scanner.name.to_lowercase()));
    found.sort_by_key(|scanner| scanner.name.to_lowercase());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scanner(name: &str) -> DiscoveredScanner {
        DiscoveredScanner {
            name: name.to_owned(),
            hostname: format!("{name}.local"),
            addresses: Vec::new(),
            port: 80,
            secure: false,
        }
    }

    #[test]
    fn base_url_prefers_ipv4_addresses() {
        let v6: IpAddr = "fd00::1".parse().expect("v6");
        let v4: IpAddr = "192.0.2.50".parse().expect("v4");
        assert_eq!(
            base_url("printer.local.", 80, &[v6, v4], false),
            "http://192.0.2.50:80"
        );
        assert_eq!(
            base_url("printer.local.", 443, &[v4], true),
            "https://192.0.2.50:443"
        );
    }

    #[test]
    fn base_url_brackets_ipv6_addresses() {
        let v6: IpAddr = "fd00::1".parse().expect("v6");
        assert_eq!(
            base_url("printer.local.", 8080, &[v6], false),
            "http://[fd00::1]:8080"
        );
        assert_eq!(base_url("fd00::1", 80, &[], false), "http://[fd00::1]:80");
    }

    #[test]
    fn base_url_falls_back_to_hostname_without_trailing_dot() {
        assert_eq!(
            base_url("printer.local.", 80, &[], false),
            "http://printer.local:80"
        );
    }

    #[test]
    fn service_name_strips_the_service_type() {
        assert_eq!(
            service_name("Brother DCP-T820DW._escl._tcp.local."),
            "Brother DCP-T820DW"
        );
        assert_eq!(
            service_name("Brother DCP-T820DW._uscan._tcp.local."),
            "Brother DCP-T820DW"
        );
        assert_eq!(service_name("Plain Name"), "Plain Name");
    }

    #[test]
    fn sort_dedupe_removes_case_insensitive_duplicates_and_sorts() {
        let mut found = vec![scanner("Zebra"), scanner("brother"), scanner("BROTHER")];
        sort_dedupe(&mut found);
        assert_eq!(
            found
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            vec!["brother", "Zebra"]
        );
    }
}
