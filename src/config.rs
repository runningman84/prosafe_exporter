//! Configuration file: named switches and ports, the expected link
//! speed of each port, the uplink annotations ( used for the link
//! topology and the VLAN topology sections of the --map output ) and
//! the human readable names of the VLANs ( shown in the VLAN topology
//! section of the --map output and as the vlan_name label of
//! prosafe_vlan_segments ).
//!
//! The file uses the TOML format:
//!
//! ```toml
//! [switches.core]
//! target = "192.168.0.1:eth0"
//!
//! [switches.core.ports.1]
//! name = "uplink"
//! uplink = "external:router"
//! expected_speed_mbps = 10000
//! expected_duplex = "full"
//!
//! [switches.core.ports.2]
//! name = "rack-1"
//! expected_speed_mbps = 1000
//!
//! [vlans]
//! 100 = "VoIP"
//! ```

use crate::core::Duplex;
use log::warn;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// ---------------------------------------------------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------------------------------------------------

/// The uplink annotation of a port: what the other end of the cable is.
/// Shown in the link topology and the VLAN topology sections of the
/// --map output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Uplink {
    /// A link to a port of another switch of the config file ( the
    /// switch is referenced by its name ).
    Internal {
        /// The name of the peer switch.
        switch: String,
        /// The number of the peer port.
        port: u8,
    },
    /// A link to a device outside the set of switches ( e.g. a router
    /// or a WLAN access point ), named in the config file.
    External {
        /// The name of the external device.
        device: String,
    },
}

/// The human readable form of an uplink annotation ( e.g. "switch-2:8"
/// or "external:router" ), for error messages.
fn uplink_text(uplink: &Uplink) -> String {
    match uplink {
        Uplink::Internal { switch, port } => format!("{}:{}", switch, port),
        Uplink::External { device } => format!("external:{}", device),
    }
}

/// The configuration of a single port of a switch.
#[derive(Debug, Clone, PartialEq)]
pub struct PortConfig {
    /// The human readable name of the port ( e.g. "uplink" ).
    pub name: Option<String>,
    /// The expected link speed of the port in Mbps.
    pub expected_speed_mbps: Option<f64>,
    /// The expected duplex mode of the port ( "full" or "half" ).
    pub expected_duplex: Option<Duplex>,
    /// The expected port VLAN ID ( PVID ) of the port.
    pub expected_pvid: Option<u16>,
    /// The VLANs the port is expected to be a member of, carried without
    /// an 802.1Q tag ( sorted ascending, no duplicates ).
    pub expected_untagged_vlans: Vec<u16>,
    /// The VLANs the port is expected to be a member of, carried with an
    /// 802.1Q tag ( sorted ascending, no duplicates; a VLAN must not
    /// appear in both this list and `expected_untagged_vlans` ).
    pub expected_tagged_vlans: Vec<u16>,
    /// The uplink annotation of the port ( if any ): what the other end
    /// of the cable is ( shown in the link topology and the VLAN
    /// topology sections of --map ).
    pub uplink: Option<Uplink>,
    /// True when the port is allowed to be down ( e.g. a device that is
    /// powered off at night ): a down link is not a mismatch, but the
    /// expected speed / duplex still applies when the link is up.
    pub allow_down: bool,
    /// True when the port is intentionally unused ( a free port ): a down
    /// link is the expected state and an up link is unexpected.
    pub unused: bool,
}

/// A probe target: the target address ( "host", "host:if_name" or "host:*" )
/// plus the optional name and port configuration from the config file.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    /// The target address.
    pub address: String,
    /// The name of the switch, if the target is named in the config file.
    pub name: Option<String>,
    /// The per-port configuration of the target.
    pub ports: BTreeMap<u8, PortConfig>,
}

impl Target {
    /// A target without a name and without a port configuration.
    pub fn from_address(address: impl Into<String>) -> Self {
        Target {
            address: address.into(),
            name: None,
            ports: BTreeMap::new(),
        }
    }

    /// Find the target with the given address.
    pub fn find<'a>(targets: &'a [Target], address: &str) -> Option<&'a Target> {
        targets.iter().find(|t| t.address == address)
    }
}

/// A named switch of the config file.
#[derive(Debug, Clone, PartialEq)]
pub struct Switch {
    /// The name of the switch.
    pub name: String,
    /// The target address of the switch ( "host", "host:if_name" or "host:*" ).
    pub target: String,
    /// The per-port configuration of the switch.
    pub ports: BTreeMap<u8, PortConfig>,
}

/// The parsed config file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    /// The switches of the config file.
    pub switches: Vec<Switch>,
    /// The human readable names of the VLANs ( the [vlans] section of
    /// the config file ): the name of a VLAN, shown in the VLAN
    /// topology section of the --map output ( the list and the graph
    /// formats ) and as the vlan_name label of prosafe_vlan_segments
    /// ( empty when the VLAN is unnamed ).
    pub vlan_names: BTreeMap<u16, String>,
}

// ---------------------------------------------------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    switches: BTreeMap<String, RawSwitch>,
    #[serde(default)]
    vlans: BTreeMap<u64, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSwitch {
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    ports: BTreeMap<String, RawPort>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPort {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    expected_speed_mbps: Option<f64>,
    #[serde(default)]
    expected_duplex: Option<String>,
    #[serde(default)]
    expected_pvid: Option<u64>,
    #[serde(default)]
    expected_untagged_vlans: Vec<u64>,
    #[serde(default)]
    expected_tagged_vlans: Vec<u64>,
    #[serde(default)]
    uplink: Option<String>,
    #[serde(default)]
    allow_down: bool,
    #[serde(default)]
    unused: bool,
}

/// The valid range of a VLAN ID in the config file: the 802.1Q range
/// 1..=4094.
const VLAN_ID_RANGE: std::ops::RangeInclusive<u64> = 1..=4094;

/// Parse the value of an `expected_untagged_vlans` / `expected_tagged_vlans`
/// field of a port: a list of VLAN IDs ( 1..=4094, no duplicates ),
/// returned sorted ascending.
fn parse_vlan_list(
    raw: &[u64],
    field: &str,
    switch_name: &str,
    port: u8,
) -> Result<Vec<u16>, String> {
    let mut seen = BTreeSet::new();
    let mut vlans = Vec::with_capacity(raw.len());
    for &vlan in raw {
        if !VLAN_ID_RANGE.contains(&vlan) {
            return Err(format!(
                "switch '{}' in the config file: port {} has an invalid VLAN ID {} in {} ( must be a number between 1 and 4094 )",
                switch_name, port, vlan, field
            ));
        }
        if !seen.insert(vlan) {
            return Err(format!(
                "switch '{}' in the config file: port {} lists VLAN {} more than once in {}",
                switch_name, port, vlan, field
            ));
        }
        vlans.push(vlan as u16);
    }
    vlans.sort_unstable();
    Ok(vlans)
}

/// Parse the `[vlans]` section of the config file: the human readable
/// names of the VLANs ( the key is the VLAN ID, 1-4094, the value the
/// name ). Duplicate IDs are rejected by the TOML parser.
fn parse_vlan_names(raw: BTreeMap<u64, String>) -> Result<BTreeMap<u16, String>, String> {
    let mut names: BTreeMap<u16, String> = BTreeMap::new();
    for (id, name) in raw {
        if !VLAN_ID_RANGE.contains(&id) {
            return Err(format!(
                "the config file has an invalid VLAN ID {} in the [vlans] section ( must be a number between 1 and 4094 )",
                id
            ));
        }
        let name = name.trim();
        if name.is_empty() {
            return Err(format!(
                "the config file has an empty VLAN name for VLAN {} in the [vlans] section",
                id
            ));
        }
        names.insert(id as u16, name.to_string());
    }
    Ok(names)
}

/// Parse the value of an `uplink` field of a port: `external:<device>`
/// links the port to a device outside the set of switches ( e.g. a
/// router or a WLAN access point ), `<switch>:<port>` links it to a port
/// of another switch of the config file ( the switch is referenced by
/// its name ).
fn parse_uplink(raw: &str, switch_name: &str, port: u8) -> Result<Uplink, String> {
    let raw = raw.trim();
    let invalid = || {
        format!(
            "switch '{}' in the config file: port {} has an invalid uplink '{}' ( use 'external:<device>' or '<switch>:<port>' )",
            switch_name, port, raw
        )
    };
    if raw.is_empty() {
        return Err(invalid());
    }
    if let Some(device) = raw.strip_prefix("external:") {
        let device = device.trim();
        if device.is_empty() {
            return Err(invalid());
        }
        return Ok(Uplink::External {
            device: device.to_string(),
        });
    }
    let (peer, peer_port) = raw.split_once(':').ok_or_else(invalid)?;
    let peer = peer.trim();
    if peer.is_empty() {
        return Err(invalid());
    }
    let peer_port = match peer_port.trim().parse::<u8>() {
        Ok(peer_port) if peer_port != 0 => peer_port,
        _ => return Err(invalid()),
    };
    Ok(Uplink::Internal {
        switch: peer.to_string(),
        port: peer_port,
    })
}

/// Read and parse the config file at `path`.
pub fn load(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read config file '{}': {}", path.display(), e))?;
    parse(&text)
}

/// Parse the content of a config file.
pub fn parse(text: &str) -> Result<Config, String> {
    let raw: RawConfig =
        toml::from_str(text).map_err(|e| format!("failed to parse config file: {}", e))?;

    let vlan_names = parse_vlan_names(raw.vlans)?;

    let mut switches = Vec::with_capacity(raw.switches.len());
    // The target addresses of the switches seen so far ( for duplicate
    // detection ).
    let mut seen_targets: BTreeMap<String, String> = BTreeMap::new();

    for (name, sw) in raw.switches {
        if name.trim().is_empty() {
            return Err("the config file has a switch with an empty name".to_string());
        }
        let target = sw
            .target
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if target.is_empty() {
            return Err(format!(
                "switch '{}' in the config file has no target",
                name
            ));
        }
        if let Some(other) = seen_targets.insert(target.clone(), name.clone()) {
            return Err(format!(
                "switches '{}' and '{}' in the config file both probe target '{}'",
                other, name, target
            ));
        }

        let mut ports: BTreeMap<u8, PortConfig> = BTreeMap::new();
        for (port_key, p) in sw.ports {
            let port = match port_key.parse::<u8>() {
                Ok(port) if port != 0 => port,
                _ => {
                    return Err(format!(
                        "switch '{}' in the config file: port '{}' is not a number between 1 and 255",
                        name, port_key
                    ));
                }
            };
            if p.name.is_none()
                && p.expected_speed_mbps.is_none()
                && p.expected_duplex.is_none()
                && p.expected_pvid.is_none()
                && p.expected_untagged_vlans.is_empty()
                && p.expected_tagged_vlans.is_empty()
                && p.uplink.is_none()
                && !p.allow_down
                && !p.unused
            {
                return Err(format!(
                    "switch '{}' in the config file: port {} has neither a name, an expected_speed_mbps, an expected_duplex, an expected_pvid, an expected_untagged_vlans, an expected_tagged_vlans, an uplink, an allow_down nor an unused",
                    name, port
                ));
            }
            let expected_speed_mbps = match p.expected_speed_mbps {
                Some(speed) if speed.is_finite() && speed > 0.0 => Some(speed),
                Some(_) => {
                    return Err(format!(
                        "switch '{}' in the config file: port {} has an invalid expected_speed_mbps ( must be a positive number )",
                        name, port
                    ));
                }
                None => None,
            };
            let expected_duplex = match p.expected_duplex {
                Some(ref mode) if mode.eq_ignore_ascii_case("full") => Some(Duplex::Full),
                Some(ref mode) if mode.eq_ignore_ascii_case("half") => Some(Duplex::Half),
                Some(_) => {
                    return Err(format!(
                        "switch '{}' in the config file: port {} has an invalid expected_duplex ( must be 'full' or 'half' )",
                        name, port
                    ));
                }
                None => None,
            };
            let expected_pvid = match p.expected_pvid {
                Some(vlan) if VLAN_ID_RANGE.contains(&vlan) => Some(vlan as u16),
                Some(vlan) => {
                    return Err(format!(
                        "switch '{}' in the config file: port {} has an invalid expected_pvid {} ( must be a number between 1 and 4094 )",
                        name, port, vlan
                    ));
                }
                None => None,
            };
            let expected_untagged_vlans = parse_vlan_list(
                &p.expected_untagged_vlans,
                "expected_untagged_vlans",
                &name,
                port,
            )?;
            let expected_tagged_vlans = parse_vlan_list(
                &p.expected_tagged_vlans,
                "expected_tagged_vlans",
                &name,
                port,
            )?;
            if let Some(vlan) = expected_untagged_vlans
                .iter()
                .copied()
                .find(|vlan| expected_tagged_vlans.contains(vlan))
            {
                return Err(format!(
                    "switch '{}' in the config file: port {} lists VLAN {} as both untagged and tagged ( a port is either an untagged or a tagged member of a VLAN )",
                    name, port, vlan
                ));
            }
            if p.unused && (p.expected_speed_mbps.is_some() || p.expected_duplex.is_some()) {
                return Err(format!(
                    "switch '{}' in the config file: port {} is marked unused and must not define an expected_speed_mbps or an expected_duplex ( an unused port is expected to be down )",
                    name, port
                ));
            }
            let uplink = match p.uplink {
                Some(raw) => Some(parse_uplink(&raw, &name, port)?),
                None => None,
            };
            let pc = PortConfig {
                name: p.name,
                expected_speed_mbps,
                expected_duplex,
                expected_pvid,
                expected_untagged_vlans,
                expected_tagged_vlans,
                uplink,
                allow_down: p.allow_down,
                unused: p.unused,
            };
            if ports.insert(port, pc).is_some() {
                // Two keys that denote the same port ( e.g. "1" and "01" ).
                return Err(format!(
                    "switch '{}' in the config file: port {} is defined more than once",
                    name, port
                ));
            }
        }

        switches.push(Switch {
            name,
            target,
            ports,
        });
    }

    // The uplink annotations: an internal uplink must reference a switch
    // of the config file, and the two annotated ends of a link must
    // describe the same link.
    let switch_names: BTreeSet<&str> = switches.iter().map(|s| s.name.as_str()).collect();
    for sw in &switches {
        for (port, pc) in &sw.ports {
            let Some(uplink) = pc.uplink.as_ref() else {
                continue;
            };
            let Uplink::Internal {
                switch: peer,
                port: peer_port,
            } = uplink
            else {
                continue;
            };
            if !switch_names.contains(peer.as_str()) {
                return Err(format!(
                    "switch '{}' in the config file: port {} has an uplink to unknown switch '{}' ( internal uplinks reference a switch by its name )",
                    sw.name, port, peer
                ));
            }
            if let Some(peer_pc) = switches
                .iter()
                .find(|s| s.name == *peer)
                .and_then(|s| s.ports.get(peer_port))
            {
                // The peer port is annotated as well: the annotations
                // must describe the same link.
                match peer_pc.uplink.as_ref() {
                    None => {}
                    Some(Uplink::Internal {
                        switch: back,
                        port: back_port,
                    }) if back == &sw.name && *back_port == *port => {}
                    Some(peer_uplink) => {
                        return Err(format!(
                            "switch '{}' port {} and switch '{}' port {} have conflicting uplink annotations ( '{}' vs '{}' )",
                            sw.name,
                            port,
                            peer,
                            peer_port,
                            uplink_text(uplink),
                            uplink_text(peer_uplink)
                        ));
                    }
                }
            }
        }
    }

    Ok(Config {
        switches,
        vlan_names,
    })
}

// ---------------------------------------------------------------------------------------------------------------------
// Merging
// ---------------------------------------------------------------------------------------------------------------------

/// Drop duplicate targets ( keeping the first occurrence ). Duplicates
/// would probe the same switch twice ( and produce duplicate metric
/// series with the same labels ).
pub fn dedupe_targets(targets: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut deduped = Vec::with_capacity(targets.len());
    for target in targets {
        if seen.insert(target.clone()) {
            deduped.push(target);
        } else {
            warn!("ignoring duplicate target '{}'", target);
        }
    }
    deduped
}

/// Merge the command line targets and the switches of the config file into
/// the list of probe targets.
///
/// The command line targets keep their order and come first; the switches
/// of the config file are appended. A config file switch whose target is
/// already probed adds its name and port configuration to the existing
/// target.
pub fn build_targets(command_line: Vec<String>, config: &Config) -> Vec<Target> {
    let mut targets: Vec<Target> = command_line.into_iter().map(Target::from_address).collect();

    for sw in &config.switches {
        if let Some(target) = targets.iter_mut().find(|t| t.address == sw.target) {
            target.name = Some(sw.name.clone());
            for (port, pc) in &sw.ports {
                target.ports.insert(*port, pc.clone());
            }
        } else {
            targets.push(Target {
                address: sw.target.clone(),
                name: Some(sw.name.clone()),
                ports: sw.ports.clone(),
            });
        }
    }

    targets
}

// ---------------------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn port(
        name: Option<&str>,
        expected_speed_mbps: Option<f64>,
        expected_duplex: Option<Duplex>,
    ) -> PortConfig {
        PortConfig {
            name: name.map(String::from),
            expected_speed_mbps,
            expected_duplex,
            expected_pvid: None,
            expected_untagged_vlans: Vec::new(),
            expected_tagged_vlans: Vec::new(),
            uplink: None,
            allow_down: false,
            unused: false,
        }
    }

    /// A port with an uplink annotation ( in addition to a name ).
    fn uplinked(name: Option<&str>, uplink: Uplink) -> PortConfig {
        PortConfig {
            name: name.map(String::from),
            expected_speed_mbps: None,
            expected_duplex: None,
            expected_pvid: None,
            expected_untagged_vlans: Vec::new(),
            expected_tagged_vlans: Vec::new(),
            uplink: Some(uplink),
            allow_down: false,
            unused: false,
        }
    }

    #[test]
    fn test_parse_vlan_expectations() {
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
            name = "uplink"
            expected_pvid = 1
            expected_untagged_vlans = [ 1 ]
            expected_tagged_vlans = [ 200, 100 ]
            [switches.core.ports.2]
            name = "spare"
            unused = true
        "#;
        let config = parse(text).unwrap();

        let p1 = config.switches[0].ports.get(&1).unwrap();
        assert_eq!(p1.expected_pvid, Some(1));
        // The lists are sorted ascending, whatever the order in the file.
        assert_eq!(p1.expected_untagged_vlans, vec![1]);
        assert_eq!(p1.expected_tagged_vlans, vec![100, 200]);

        let p2 = config.switches[0].ports.get(&2).unwrap();
        assert!(p2.unused);
        // unmarked ports default to false
        assert!(!p1.unused);
    }

    #[test]
    fn test_parse_rejects_bad_vlan_expectations() {
        // Out of range VLAN IDs ( 0 and > 4094 ), in the PVID and in the
        // lists.
        for field in [
            "expected_pvid = 0",
            "expected_pvid = 4095",
            "expected_untagged_vlans = [ 1, 0 ]",
            "expected_tagged_vlans = [ 4095 ]",
        ] {
            let text = format!(
                r#"
                    [switches.core]
                    target = "192.168.0.1"
                    [switches.core.ports.1]
                    name = "p"
                    {field}
                "#,
            );
            let err = parse(&text).unwrap_err();
            assert!(err.contains("between 1 and 4094"), "{field}: {err}");
        }

        // A VLAN listed twice in one list.
        let err = parse(
            r#"
                [switches.core]
                target = "192.168.0.1"
                [switches.core.ports.1]
                expected_untagged_vlans = [ 10, 10 ]
            "#,
        )
        .unwrap_err();
        assert!(err.contains("more than once"), "{err}");

        // A VLAN in both lists of the same port.
        let err = parse(
            r#"
                [switches.core]
                target = "192.168.0.1"
                [switches.core.ports.1]
                expected_untagged_vlans = [ 10 ]
                expected_tagged_vlans = [ 20, 10 ]
            "#,
        )
        .unwrap_err();
        assert!(err.contains("both untagged and tagged"), "{err}");
    }

    #[test]
    fn test_parse_vlan_names() {
        let text = r#"
            [vlans]
            100 = "VoIP"
            200 = "  cameras  "

            [switches.core]
            target = "192.168.0.1"
        "#;
        let config = parse(text).unwrap();
        assert_eq!(config.vlan_names.get(&100), Some(&"VoIP".to_string()));
        // The name is trimmed.
        assert_eq!(config.vlan_names.get(&200), Some(&"cameras".to_string()));

        // Without a [vlans] section the map is empty.
        let config = parse("[switches.core]\ntarget = \"192.168.0.1\"").unwrap();
        assert!(config.vlan_names.is_empty());
    }

    #[test]
    fn test_parse_rejects_bad_vlan_names() {
        // A VLAN ID outside the 802.1Q range.
        for id in ["0", "4095"] {
            let text = format!("[vlans]\n{id} = \"x\"");
            let err = parse(&text).unwrap_err();
            assert!(err.contains("invalid VLAN ID"), "{id}: {err}");
        }

        // A non-numeric key ( the TOML parser rejects it ).
        let err = parse("[vlans]\nabc = \"x\"").unwrap_err();
        assert!(!err.is_empty(), "a non-numeric VLAN ID must be rejected");

        // An empty name.
        for name in ["", "   "] {
            let text = format!("[vlans]\n100 = \"{name}\"");
            let err = parse(&text).unwrap_err();
            assert!(err.contains("empty VLAN name"), "{name:?}: {err}");
        }
    }

    #[test]
    fn test_parse_rejects_unused_with_speed_expectation() {
        for field in ["expected_speed_mbps = 1000", "expected_duplex = \"full\""] {
            let text = format!(
                r#"
                    [switches.core]
                    target = "192.168.0.1"
                    [switches.core.ports.1]
                    unused = true
                    {field}
                "#,
            );
            let err = parse(&text).unwrap_err();
            assert!(err.contains("is marked unused"), "{field}: {err}");
        }

        // unused alone ( or combined with the VLAN expectations and
        // allow_down ) is valid port content.
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
            unused = true
            [switches.core.ports.2]
            unused = true
            expected_pvid = 1
            expected_tagged_vlans = [ 100 ]
            allow_down = true
        "#;
        assert!(parse(text).is_ok());
    }

    #[test]
    fn test_parse_empty() {
        let config = parse("").unwrap();
        assert_eq!(config, Config::default());
    }

    #[test]
    fn test_parse_switches() {
        let text = r#"
            [switches.core]
            target = "192.168.0.1:eth0"

            [switches.core.ports.1]
            name = "uplink"
            expected_speed_mbps = 10000

            [switches.core.ports.2]
            name = "rack-1"
            expected_speed_mbps = 1000

            [switches.core.ports.3]
            name = "spare"

            [switches.edge]
            target = "192.168.0.2"
            ports = { 4 = { name = "server", expected_speed_mbps = 1000 } }
        "#;
        let config = parse(text).unwrap();

        assert_eq!(config.switches.len(), 2);
        assert_eq!(config.switches[0].name, "core");
        assert_eq!(config.switches[0].target, "192.168.0.1:eth0");
        assert_eq!(
            config.switches[0].ports.get(&1),
            Some(&port(Some("uplink"), Some(10000.0), None))
        );
        assert_eq!(
            config.switches[0].ports.get(&2),
            Some(&port(Some("rack-1"), Some(1000.0), None))
        );
        assert_eq!(
            config.switches[0].ports.get(&3),
            Some(&port(Some("spare"), None, None))
        );

        assert_eq!(config.switches[1].name, "edge");
        assert_eq!(config.switches[1].target, "192.168.0.2");
        assert_eq!(
            config.switches[1].ports.get(&4),
            Some(&port(Some("server"), Some(1000.0), None))
        );
    }

    #[test]
    fn test_parse_requires_target() {
        for text in [
            r#"
                [switches.core]
                [switches.core.ports.1]
                name = "uplink"
            "#,
            r#"
                [switches.core]
                target = ""
            "#,
        ] {
            let err = parse(text).unwrap_err();
            assert!(err.contains("switch 'core'"), "{}", err);
            assert!(err.contains("no target"), "{}", err);
        }
    }

    #[test]
    fn test_parse_rejects_unknown_fields() {
        let err = parse("switch = {}").unwrap_err();
        assert!(err.contains("unknown field"), "{}", err);

        let err = parse("[switches.core]\ntarget = \"1.2.3.4\"\ntargets = \"x\"").unwrap_err();
        assert!(err.contains("unknown field"), "{}", err);
    }

    #[test]
    fn test_parse_rejects_bad_port() {
        for text in [
            r#"
                [switches.core]
                target = "192.168.0.1"
                [switches.core.ports.x]
                name = "p"
            "#,
            r#"
                [switches.core]
                target = "192.168.0.1"
                [switches.core.ports.0]
                name = "p"
            "#,
            r#"
                [switches.core]
                target = "192.168.0.1"
                [switches.core.ports.256]
                name = "p"
            "#,
        ] {
            let err = parse(text).unwrap_err();
            assert!(err.contains("not a number between 1 and 255"), "{}", err);
        }
    }

    #[test]
    fn test_parse_expected_duplex() {
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
            name = "uplink"
            expected_duplex = "full"
            [switches.core.ports.2]
            expected_duplex = "HALF"
        "#;
        let config = parse(text).unwrap();
        assert_eq!(
            config.switches[0].ports.get(&1),
            Some(&port(Some("uplink"), None, Some(Duplex::Full)))
        );
        // The value is case insensitive; a port without a name is fine as
        // long as it carries an expected property.
        assert_eq!(
            config.switches[0].ports.get(&2),
            Some(&port(None, None, Some(Duplex::Half)))
        );
    }

    #[test]
    fn test_parse_rejects_port_without_content() {
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
        "#;
        let err = parse(text).unwrap_err();
        assert!(err.contains("neither a name"), "{}", err);
    }

    #[test]
    fn test_parse_allow_down() {
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
            name = "notebook"
            expected_speed_mbps = 1000
            allow_down = true
            [switches.core.ports.2]
            name = "spare"
        "#;
        let config = parse(text).unwrap();
        assert!(config.switches[0].ports.get(&1).unwrap().allow_down);
        // Unmarked ports default to false.
        assert!(!config.switches[0].ports.get(&2).unwrap().allow_down);

        // allow_down alone is valid port content ( it documents that a
        // down link is not unexpected for the port ).
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
            allow_down = true
        "#;
        assert!(parse(text).is_ok());
    }

    #[test]
    fn test_parse_rejects_bad_expected_duplex() {
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
            expected_duplex = "duplex"
        "#;
        let err = parse(text).unwrap_err();
        assert!(err.contains("invalid expected_duplex"), "{}", err);
    }

    #[test]
    fn test_parse_rejects_bad_expected_speed() {
        for speed in ["0", "-100"] {
            let text = format!(
                r#"
                    [switches.core]
                    target = "192.168.0.1"
                    [switches.core.ports.1]
                    expected_speed_mbps = {}
                "#,
                speed
            );
            let err = parse(&text).unwrap_err();
            assert!(err.contains("invalid expected_speed_mbps"), "{}", err);
        }
    }

    #[test]
    fn test_parse_rejects_duplicate_ports() {
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
            name = "a"
            [switches.core.ports.01]
            name = "b"
        "#;
        let err = parse(text).unwrap_err();
        assert!(err.contains("defined more than once"), "{}", err);
    }

    #[test]
    fn test_parse_rejects_duplicate_targets() {
        let text = r#"
            [switches.one]
            target = "192.168.0.1:eth0"
            [switches.one.ports.1]
            name = "a"
            [switches.two]
            target = "192.168.0.1:eth0"
            [switches.two.ports.2]
            name = "b"
        "#;
        let err = parse(text).unwrap_err();
        assert!(err.contains("both probe target"), "{}", err);
    }

    #[test]
    fn test_parse_uplink_internal() {
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
            name = "uplink"
            uplink = "edge:8"
            [switches.edge]
            target = "192.168.0.2"
            [switches.edge.ports.8]
            name = "uplink"
            uplink = "core:1"
        "#;
        let config = parse(text).unwrap();
        assert_eq!(
            config.switches[0].ports.get(&1),
            Some(&uplinked(
                Some("uplink"),
                Uplink::Internal {
                    switch: "edge".to_string(),
                    port: 8,
                }
            ))
        );
        // The reciprocal annotation is accepted ( both ends describe the
        // same link ).
        assert_eq!(
            config.switches[1].ports.get(&8),
            Some(&uplinked(
                Some("uplink"),
                Uplink::Internal {
                    switch: "core".to_string(),
                    port: 1,
                }
            ))
        );
    }

    #[test]
    fn test_parse_uplink_external() {
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
            name = "uplink"
            uplink = "external:router"
            [switches.core.ports.2]
            uplink = "external:WLAN AP"
        "#;
        let config = parse(text).unwrap();
        assert_eq!(
            config.switches[0].ports.get(&1),
            Some(&uplinked(
                Some("uplink"),
                Uplink::External {
                    device: "router".to_string(),
                }
            ))
        );
        // A port that carries only an uplink is fine ( like a port that
        // carries only an expected speed ).
        assert_eq!(
            config.switches[0].ports.get(&2),
            Some(&uplinked(
                None,
                Uplink::External {
                    device: "WLAN AP".to_string(),
                }
            ))
        );
    }

    #[test]
    fn test_parse_uplink_one_sided() {
        // A link annotated only on one end is accepted; the peer port
        // needs no annotation at all ( or is not configured ).
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
            uplink = "edge:8"
            [switches.edge]
            target = "192.168.0.2"
        "#;
        assert!(parse(text).is_ok());
    }

    #[test]
    fn test_parse_rejects_bad_uplink() {
        for uplink in [
            "",
            "external:",
            "edge",
            "edge:",
            ":8",
            "edge:0",
            "edge:abc",
            "edge:999",
            "external router",
        ] {
            let text = format!(
                r#"
                    [switches.core]
                    target = "192.168.0.1"
                    [switches.core.ports.1]
                    uplink = "{uplink}"
                "#
            );
            let err = parse(&text).unwrap_err();
            assert!(err.contains("invalid uplink"), "{uplink:?}: {err}");
        }
    }

    #[test]
    fn test_parse_rejects_uplink_to_unknown_switch() {
        let text = r#"
            [switches.core]
            target = "192.168.0.1"
            [switches.core.ports.1]
            uplink = "nope:1"
        "#;
        let err = parse(text).unwrap_err();
        assert!(err.contains("uplink to unknown switch 'nope'"), "{err}");
    }

    #[test]
    fn test_parse_rejects_conflicting_uplinks() {
        // The two ends of the link point at different peers.
        let text = r#"
            [switches.a]
            target = "192.168.0.1"
            [switches.a.ports.1]
            uplink = "b:2"
            [switches.b]
            target = "192.168.0.2"
            [switches.b.ports.2]
            uplink = "c:1"
            [switches.c]
            target = "192.168.0.3"
            [switches.c.ports.1]
            uplink = "a:1"
        "#;
        let err = parse(text).unwrap_err();
        assert!(err.contains("conflicting uplink annotations"), "{err}");
        assert!(err.contains("'b:2' vs 'c:1'"), "{err}");

        // The two ends of the link disagree on the port.
        let text = r#"
            [switches.a]
            target = "192.168.0.1"
            [switches.a.ports.1]
            uplink = "b:2"
            [switches.a.ports.3]
            uplink = "b:2"
            [switches.b]
            target = "192.168.0.2"
            [switches.b.ports.2]
            uplink = "a:3"
        "#;
        let err = parse(text).unwrap_err();
        assert!(err.contains("conflicting uplink annotations"), "{err}");

        // One end is an internal link, the other end an external link.
        let text = r#"
            [switches.a]
            target = "192.168.0.1"
            [switches.a.ports.1]
            uplink = "b:2"
            [switches.b]
            target = "192.168.0.2"
            [switches.b.ports.2]
            uplink = "external:router"
        "#;
        let err = parse(text).unwrap_err();
        assert!(err.contains("conflicting uplink annotations"), "{err}");
        assert!(err.contains("'b:2' vs 'external:router'"), "{err}");
    }

    #[test]
    fn test_build_targets() {
        let config = parse(
            r#"
                [switches.core]
                target = "192.168.0.1:eth0"
                [switches.core.ports.1]
                name = "uplink"
                expected_speed_mbps = 10000
                [switches.edge]
                target = "192.168.0.2"
                [switches.edge.ports.2]
                name = "server"
            "#,
        )
        .unwrap();

        let targets = build_targets(
            vec!["192.168.0.1:eth0".to_string(), "192.168.0.9".to_string()],
            &config,
        );

        // Command line targets come first; the config switch named "core"
        // enriches the existing target instead of duplicating it.
        assert_eq!(targets.len(), 3);
        assert_eq!(targets[0].address, "192.168.0.1:eth0");
        assert_eq!(targets[0].name, Some("core".to_string()));
        assert_eq!(
            targets[0].ports.get(&1),
            Some(&port(Some("uplink"), Some(10000.0), None))
        );
        assert_eq!(targets[1].address, "192.168.0.9");
        assert_eq!(targets[1].name, None);
        assert_eq!(targets[1].ports.len(), 0);
        assert_eq!(targets[2].address, "192.168.0.2");
        assert_eq!(targets[2].name, Some("edge".to_string()));
        assert_eq!(
            targets[2].ports.get(&2),
            Some(&port(Some("server"), None, None))
        );
    }

    #[test]
    fn test_target_find() {
        let targets = vec![
            Target::from_address("192.168.0.1"),
            Target {
                address: "192.168.0.2".to_string(),
                name: Some("core".to_string()),
                ports: BTreeMap::new(),
            },
        ];
        assert_eq!(
            Target::find(&targets, "192.168.0.2")
                .unwrap()
                .name
                .as_deref(),
            Some("core")
        );
        assert!(Target::find(&targets, "192.168.0.3").is_none());
    }
}
