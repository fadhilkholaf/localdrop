use std::net::Ipv4Addr;

use netdev::interface::types::InterfaceType;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AdapterKind {
    Wifi,
    Ethernet,
    /// The laptop's own mobile hotspot.
    Hotspot,
    Other,
    /// VPNs, virtual machines, containers.
    Virtual,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Adapter {
    /// Stays the same when the address changes: a GUID on Windows, the interface name on Linux.
    #[serde(skip)]
    pub id: String,
    pub address: Ipv4Addr,
    pub name: String,
    pub description: Option<String>,
    pub kind: AdapterKind,
    #[serde(skip)]
    has_gateway: bool,
}

/// Lists usable IPv4 addresses. The adapter with the `preferred` id comes first, if present, then
/// the best candidates for reaching a phone.
///
/// This queries the OS and may block briefly; do not call it on an async or UI thread.
pub fn list_adapters(preferred: Option<&str>) -> Vec<Adapter> {
    let mut adapters: Vec<Adapter> = netdev::get_interfaces()
        .into_iter()
        .filter(|i| i.is_up() && !i.is_loopback())
        .flat_map(|interface| {
            let name = interface.friendly_name.clone().unwrap_or_else(|| interface.name.clone());
            let kind = classify(&name, interface.description.as_deref().unwrap_or_default(), interface.if_type);
            let has_gateway = interface.gateway.is_some();
            let description = interface.description.clone();
            let id = interface.name;
            interface.ipv4.into_iter().map(|net| net.addr()).filter(is_usable).map(move |address| Adapter {
                id: id.clone(),
                address,
                name: name.clone(),
                description: description.clone(),
                kind,
                has_gateway,
            })
        })
        .collect();
    sort(&mut adapters, preferred);
    adapters
}

fn sort(adapters: &mut [Adapter], preferred: Option<&str>) {
    adapters.sort_by_key(|a| (preferred != Some(a.id.as_str()), rank(a)));
}

fn is_usable(address: &Ipv4Addr) -> bool {
    // Link-local (169.254.x.x) means the adapter never got a real address.
    !(address.is_loopback() || address.is_link_local() || address.is_unspecified() || address.is_multicast())
}

fn rank(adapter: &Adapter) -> u8 {
    match (adapter.kind, adapter.has_gateway) {
        (AdapterKind::Wifi, true) => 0,
        (AdapterKind::Ethernet, true) => 1,
        (AdapterKind::Hotspot, _) => 2,
        (AdapterKind::Wifi, false) => 3,
        (AdapterKind::Ethernet, false) => 4,
        (AdapterKind::Other, _) => 5,
        (AdapterKind::Virtual, true) => 6,
        (AdapterKind::Virtual, false) => 7,
    }
}

fn classify(name: &str, description: &str, if_type: InterfaceType) -> AdapterKind {
    const VIRTUAL_WORDS: [&str; 18] = [
        "virtual", "vpn", "vmware", "hyper-v", "vethernet", "wireguard", "wintun", "tap-", "tailscale",
        "zerotier", "docker", "anyconnect", "fortinet", "globalprotect", "wan miniport", "npcap", "nordlynx",
        "cloudflare warp",
    ];
    const VIRTUAL_PREFIXES: [&str; 11] =
        ["docker", "br-", "veth", "virbr", "tun", "tap", "wg", "zt", "vmnet", "vboxnet", "ppp"];

    let name = name.to_lowercase();
    let text = format!("{name} {}", description.to_lowercase());

    // Checked first because its description also says "virtual".
    if text.contains("wi-fi direct") {
        return AdapterKind::Hotspot;
    }
    if VIRTUAL_WORDS.iter().any(|w| text.contains(w)) || VIRTUAL_PREFIXES.iter().any(|p| name.starts_with(p)) {
        return AdapterKind::Virtual;
    }
    if text.contains("bluetooth") {
        return AdapterKind::Other;
    }
    match if_type {
        InterfaceType::Wireless80211 => AdapterKind::Wifi,
        _ if name.starts_with("wl") => AdapterKind::Wifi,
        InterfaceType::Ethernet
        | InterfaceType::Ethernet3Megabit
        | InterfaceType::FastEthernetT
        | InterfaceType::FastEthernetFx
        | InterfaceType::GigabitEthernet => AdapterKind::Ethernet,
        InterfaceType::Tunnel | InterfaceType::Ppp | InterfaceType::ProprietaryVirtual => AdapterKind::Virtual,
        _ => AdapterKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use InterfaceType::{Ethernet, Tunnel, Unknown, Wireless80211};

    #[test]
    fn classifies_common_adapters() {
        for (name, description, if_type, expected) in [
            ("Wi-Fi", "Intel(R) Wi-Fi 6 AX201 160MHz", Wireless80211, AdapterKind::Wifi),
            ("Ethernet", "Realtek PCIe GbE Family Controller", Ethernet, AdapterKind::Ethernet),
            ("Local Area Connection* 10", "Microsoft Wi-Fi Direct Virtual Adapter #2", Wireless80211, AdapterKind::Hotspot),
            ("Ethernet 2", "Cisco AnyConnect Virtual Miniport Adapter for Windows x64", Ethernet, AdapterKind::Virtual),
            ("vEthernet (WSL)", "Hyper-V Virtual Ethernet Adapter", Ethernet, AdapterKind::Virtual),
            ("MyVPN", "WireGuard Tunnel", Tunnel, AdapterKind::Virtual),
            ("Bluetooth Network Connection", "Bluetooth Device (PAN)", Ethernet, AdapterKind::Other),
            ("wlp2s0", "", Unknown, AdapterKind::Wifi),
            ("enp3s0", "", Ethernet, AdapterKind::Ethernet),
            ("docker0", "", Ethernet, AdapterKind::Virtual),
        ] {
            assert_eq!(classify(name, description, if_type), expected, "{name}");
        }
    }

    #[test]
    fn prefers_real_networks_over_virtual_ones() {
        let adapter = |kind, has_gateway| Adapter {
            id: format!("{kind:?}-{has_gateway}"),
            address: Ipv4Addr::new(10, 0, 0, 1),
            name: String::new(),
            description: None,
            kind,
            has_gateway,
        };
        let mut list = [
            adapter(AdapterKind::Virtual, true),
            adapter(AdapterKind::Ethernet, false),
            adapter(AdapterKind::Hotspot, false),
            adapter(AdapterKind::Ethernet, true),
            adapter(AdapterKind::Wifi, true),
        ];
        sort(&mut list, Some("not connected"));
        assert_eq!(
            list.clone().map(|a| a.kind),
            [AdapterKind::Wifi, AdapterKind::Ethernet, AdapterKind::Hotspot, AdapterKind::Ethernet, AdapterKind::Virtual]
        );
        sort(&mut list, Some("Virtual-true"));
        assert_eq!(list.map(|a| a.kind)[..2], [AdapterKind::Virtual, AdapterKind::Wifi]);
    }

    #[test]
    fn excludes_unusable_addresses() {
        for address in ["127.0.0.1", "169.254.10.2", "0.0.0.0"] {
            assert!(!is_usable(&address.parse().unwrap()), "{address}");
        }
        assert!(is_usable(&"192.168.1.20".parse().unwrap()));
        assert!(list_adapters(None).iter().all(|a| is_usable(&a.address)));
    }
}
