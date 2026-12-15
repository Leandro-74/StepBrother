use std::collections::HashSet;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use stepbrother_core::{Result, ScannerError};

/// mDNS service type advertised by eSCL/AirScan scanners.
pub const ESCL_SERVICE_TYPE: &str = "_escl._tcp.local.";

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
}

impl DiscoveredScanner {
    /// Returns the scanner base URL for display or manual connection.
    pub fn base_url(&self) -> String {
        base_url(&self.hostname, self.port, &self.addresses)
    }
}

/// Browses for eSCL scanners until `timeout` elapses.
///
/// This is passive: it only collects mDNS announcements and does not
/// connect to any discovered device.
pub fn discover(timeout: Duration) -> Result<Vec<DiscoveredScanner>> {
    let daemon = ServiceDaemon::new().map_err(map_error)?;
    let receiver = daemon.browse(ESCL_SERVICE_TYPE).map_err(map_error)?;

    let deadline = Instant::now() + timeout;
    let mut found = Vec::new();
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match receiver.recv_timeout(remaining) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                found.push(from_service_info(&info));
            }
            Ok(_) => {}
            Err(_) => break,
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
    }
}

fn service_name(fullname: &str) -> String {
    let name = fullname
        .strip_suffix(ESCL_SERVICE_TYPE)
        .unwrap_or(fullname)
        .trim_end_matches('.');
    if name.is_empty() {
        fullname.trim_end_matches('.').to_owned()
    } else {
        name.to_owned()
    }
}

fn base_url(hostname: &str, port: u16, addresses: &[IpAddr]) -> String {
    if let Some(ip) = addresses.iter().find(|addr| addr.is_ipv4()) {
        return format!("http://{ip}:{port}");
    }
    if let Some(ip) = addresses.first() {
        return format!("http://[{ip}]:{port}");
    }
    let host = hostname.trim_end_matches('.');
    if host.contains(':') && !host.starts_with('[') {
        format!("http://[{host}]:{port}")
    } else {
        format!("http://{host}:{port}")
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
        }
    }

    #[test]
    fn base_url_prefers_ipv4_addresses() {
        let v6: IpAddr = "fd00::1".parse().expect("v6");
        let v4: IpAddr = "192.0.2.50".parse().expect("v4");
        assert_eq!(
            base_url("printer.local.", 80, &[v6, v4]),
            "http://192.0.2.50:80"
        );
    }

    #[test]
    fn base_url_brackets_ipv6_addresses() {
        let v6: IpAddr = "fd00::1".parse().expect("v6");
        assert_eq!(
            base_url("printer.local.", 8080, &[v6]),
            "http://[fd00::1]:8080"
        );
        assert_eq!(base_url("fd00::1", 80, &[]), "http://[fd00::1]:80");
    }

    #[test]
    fn base_url_falls_back_to_hostname_without_trailing_dot() {
        assert_eq!(
            base_url("printer.local.", 80, &[]),
            "http://printer.local:80"
        );
    }

    #[test]
    fn service_name_strips_the_service_type() {
        assert_eq!(
            service_name("Brother DCP-T820DW._escl._tcp.local."),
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
