//! The probe result of one target ( the "port map" of the switch ): the
//! link state of every port, the port names and the expectations of the
//! config file, and the VLAN configuration. This is the common data
//! model of every output ( the CLI map, the web page, the Prometheus
//! metrics ), and the probe that fills it in ( through the NSDP queries
//! of `core::switch` ).

use crate::config::{Target, Uplink};
use crate::core::stats::{Duplex, Link, VlanStats};
use crate::core::switch::{ProSafeSwitch, ProbeContext};
use log::warn;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------------------------------------------------
// Data
// ---------------------------------------------------------------------------------------------------------------------

/// The link state of one port of one switch.
#[derive(Debug, Clone)]
pub struct PortMap {
    /// The port number ( 1-based ).
    pub port: u8,
    /// The link state ( None: unknown, e.g. the switch is down or did not
    /// report this port ).
    pub link: Option<Link>,
    /// The duplex mode ( only when the link is up ).
    pub duplex: Option<Duplex>,
    /// The name of the port from the config file ( if any ).
    pub name: Option<String>,
    /// The expected link speed in Mbps ( from the config file ).
    pub expected_speed_mbps: Option<f64>,
    /// The expected duplex mode ( from the config file ).
    pub expected_duplex: Option<Duplex>,
    /// The expected port VLAN ID ( PVID ) of the port ( from the config
    /// file ).
    pub expected_pvid: Option<u16>,
    /// The VLANs the port is expected to be an untagged member of ( from
    /// the config file ).
    pub expected_untagged_vlans: Vec<u16>,
    /// The VLANs the port is expected to be a tagged member of ( from the
    /// config file ).
    pub expected_tagged_vlans: Vec<u16>,
    /// The uplink annotation of the port from the config file ( if any ),
    /// used for the link topology and the VLAN topology sections of the
    /// map.
    pub uplink: Option<Uplink>,
    /// True when the port is marked allow_down in the config file ( a
    /// down link is not unexpected, e.g. a device that is powered off
    /// at night; the expectation still applies when the link is up ).
    pub allow_down: bool,
    /// True when the port is marked unused in the config file ( a free
    /// port: a down link is the expected state, an up link is
    /// unexpected ).
    pub unused: bool,
}

impl PortMap {
    /// True when the observed link state differs from the expectation of
    /// the config file: a known up speed that does not match the expected
    /// speed, a known duplex that does not match the expected duplex, a
    /// known up port on a port marked unused ( a free port is expected to
    /// be down ), or a known down port on a reachable switch that has any
    /// expectation ( except for ports marked allow_down, where a down
    /// link is allowed ). Unknown states ( switch down, unreported port )
    /// are not marked.
    pub fn is_mismatch(&self, switch_up: bool) -> bool {
        match self.link {
            Some(Link::None) => {
                switch_up
                    && !self.allow_down
                    && (self.expected_speed_mbps.is_some() || self.expected_duplex.is_some())
            }
            Some(_) => {
                let speed_mismatch = match (self.expected_speed_mbps, link_mbps(self.link)) {
                    (Some(expected), Some(actual)) => (actual - expected).abs() > 1e-6,
                    _ => false,
                };
                let duplex_mismatch = match (self.expected_duplex, self.duplex) {
                    (Some(expected), Some(actual)) => expected != actual,
                    _ => false,
                };
                // An up link on a port marked unused is unexpected ( a
                // free port should have no link at all ).
                self.unused || speed_mismatch || duplex_mismatch
            }
            None => false,
        }
    }

    /// True when the port carries a VLAN expectation in the config file
    /// ( a PVID and/or an expected untagged / tagged membership ), which
    /// the VLAN table of the map compares against the observed
    /// configuration.
    pub fn has_vlan_expectation(&self) -> bool {
        self.expected_pvid.is_some()
            || !self.expected_untagged_vlans.is_empty()
            || !self.expected_tagged_vlans.is_empty()
    }
}

/// The speed of a link in Mbps ( None for a down or unknown link ).
fn link_mbps(link: Option<Link>) -> Option<f64> {
    match link {
        Some(Link::Speed10Mbps) => Some(10.0),
        Some(Link::Speed100Mbps) => Some(100.0),
        Some(Link::Speed1Gbps) => Some(1000.0),
        Some(Link::Speed10Gbps) => Some(10000.0),
        _ => None,
    }
}

/// The probe result of one target: the link state of every port.
#[derive(Debug, Clone)]
pub struct SwitchMap {
    /// The name of the switch from the config file ( if any ).
    pub name: Option<String>,
    /// The target address.
    pub address: String,
    /// Whether the switch answered the link state query.
    pub up: bool,
    /// The reason the switch could not be probed ( when `up` is false ).
    pub error: Option<String>,
    /// The ports, in port number order.
    pub ports: Vec<PortMap>,
    /// The VLAN configuration of the switch ( the engine mode, the PVID
    /// of every port and the VLAN memberships ); None when the switch is
    /// down, the VLAN probe is disabled ( --probe.vlan ) or it failed.
    pub vlan: Option<VlanStats>,
    /// The reason the VLAN probe failed ( when `vlan` is None although
    /// the switch is up and the VLAN probe was enabled ).
    pub vlan_error: Option<String>,
}

// ---------------------------------------------------------------------------------------------------------------------
// Probing
// ---------------------------------------------------------------------------------------------------------------------

/// Probe the link state ( and, when `probe_vlan`, the VLAN configuration
/// ) of every target and return the per-switch results ( in the order of
/// the targets ). `ctx` is the shared probe state of the process ( the
/// talk back port, the interface caches, the configured default
/// interface; see ProbeContext ).
pub fn probe_targets(
    targets: &[Target],
    ctx: &ProbeContext,
    probe_timeout: Duration,
    probe_vlan: bool,
) -> Vec<SwitchMap> {
    targets
        .iter()
        .map(|t| probe_target(t, ctx, probe_timeout, probe_vlan))
        .collect()
}

/// Probe the link state ( and, when `probe_vlan`, the VLAN configuration
/// ) of a single target.
fn probe_target(
    target: &Target,
    ctx: &ProbeContext,
    probe_timeout: Duration,
    probe_vlan: bool,
) -> SwitchMap {
    // A target is "host" or "host:if_name"; a missing or "*" interface
    // name is auto-detected.
    let (host, if_name) = match target.address.split_once(':') {
        Some((h, i)) if !i.is_empty() => (h, Some(i)),
        Some((h, _)) => (h, None),
        None => (target.address.as_str(), None),
    };

    let auto_detect = matches!(if_name, None | Some("*"));
    let started = Instant::now();
    let deadline = started + probe_timeout * max_map_attempts(auto_detect, probe_vlan);

    let sw = if auto_detect {
        let finder = ProSafeSwitch::new(host, "*", probe_timeout);
        match finder.find_iface(ctx, probe_timeout, Some(deadline)) {
            Ok(iface) => ProSafeSwitch::new(host, &iface, probe_timeout),
            Err(x) => {
                warn!("map: {}: {}", target.address, x);
                return down_switch(target, x.to_string());
            }
        }
    } else {
        ProSafeSwitch::new(host, if_name.unwrap(), probe_timeout)
    };

    match sw.speed_stat(ctx) {
        Ok(stats) => {
            // The VLAN configuration ( engine mode, PVIDs, membership ):
            // a failed probe degrades to missing VLAN data, the link
            // state map is still shown.
            let (vlan, vlan_error) = if probe_vlan {
                match sw.vlan_stat(ctx) {
                    Ok(v) => (Some(v), None),
                    Err(x) => {
                        warn!("map: {}: VLAN probe failed: {}", target.address, x);
                        (None, Some(x.to_string()))
                    }
                }
            } else {
                (None, None)
            };
            let mut ports: Vec<PortMap> = stats
                .stats
                .iter()
                .map(|s| PortMap {
                    port: s.port_no,
                    link: Some(s.link),
                    duplex: s.duplex,
                    name: target.ports.get(&s.port_no).and_then(|p| p.name.clone()),
                    expected_speed_mbps: target
                        .ports
                        .get(&s.port_no)
                        .and_then(|p| p.expected_speed_mbps),
                    expected_duplex: target.ports.get(&s.port_no).and_then(|p| p.expected_duplex),
                    expected_pvid: target.ports.get(&s.port_no).and_then(|p| p.expected_pvid),
                    expected_untagged_vlans: target
                        .ports
                        .get(&s.port_no)
                        .map(|p| p.expected_untagged_vlans.clone())
                        .unwrap_or_default(),
                    expected_tagged_vlans: target
                        .ports
                        .get(&s.port_no)
                        .map(|p| p.expected_tagged_vlans.clone())
                        .unwrap_or_default(),
                    uplink: target.ports.get(&s.port_no).and_then(|p| p.uplink.clone()),
                    allow_down: target
                        .ports
                        .get(&s.port_no)
                        .map(|p| p.allow_down)
                        .unwrap_or(false),
                    unused: target
                        .ports
                        .get(&s.port_no)
                        .map(|p| p.unused)
                        .unwrap_or(false),
                })
                .collect();
            // Configured ports the switch did not report ( e.g. it has
            // fewer ports than the config assumes ) are shown as unknown.
            for (port, pc) in &target.ports {
                if !ports.iter().any(|p| p.port == *port) {
                    ports.push(PortMap {
                        port: *port,
                        link: None,
                        duplex: None,
                        name: pc.name.clone(),
                        expected_speed_mbps: pc.expected_speed_mbps,
                        expected_duplex: pc.expected_duplex,
                        expected_pvid: pc.expected_pvid,
                        expected_untagged_vlans: pc.expected_untagged_vlans.clone(),
                        expected_tagged_vlans: pc.expected_tagged_vlans.clone(),
                        uplink: pc.uplink.clone(),
                        allow_down: pc.allow_down,
                        unused: pc.unused,
                    });
                }
            }
            ports.sort_by_key(|p| p.port);

            SwitchMap {
                name: target.name.clone(),
                address: target.address.clone(),
                up: true,
                error: None,
                ports,
                vlan,
                vlan_error,
            }
        }
        Err(x) => {
            warn!("map: {}: {}", target.address, x);
            down_switch(target, x.to_string())
        }
    }
}

/// The result of a target that could not be probed: only the ports named
/// in the config file are shown ( with an unknown link state ).
fn down_switch(target: &Target, error: String) -> SwitchMap {
    let ports: Vec<PortMap> = target
        .ports
        .iter()
        .map(|(port, pc)| PortMap {
            port: *port,
            link: None,
            duplex: None,
            name: pc.name.clone(),
            expected_speed_mbps: pc.expected_speed_mbps,
            expected_duplex: pc.expected_duplex,
            expected_pvid: pc.expected_pvid,
            expected_untagged_vlans: pc.expected_untagged_vlans.clone(),
            expected_tagged_vlans: pc.expected_tagged_vlans.clone(),
            uplink: pc.uplink.clone(),
            allow_down: pc.allow_down,
            unused: pc.unused,
        })
        .collect();

    SwitchMap {
        name: target.name.clone(),
        address: target.address.clone(),
        up: false,
        error: Some(error),
        ports,
        vlan: None,
        vlan_error: None,
    }
}

/// The number of NSDP request attempts one target can trigger in a map
/// probe: the auto-detection may try every non-loopback interface once
/// ( each with a retransmission ) and then the link state query is sent
/// ( also with a retransmission ), plus the two VLAN queries ( engine
/// mode and PVIDs, then the membership tag ) when the VLAN probe is
/// enabled.
fn max_map_attempts(auto_detect: bool, probe_vlan: bool) -> u32 {
    const REQUEST_ATTEMPTS: u32 = 2;
    let ifaces = if auto_detect {
        interfaces::Interface::get_all()
            .unwrap_or_default()
            .iter()
            .filter(|i| !i.name.starts_with("lo"))
            .count() as u32
    } else {
        0
    };
    let queries = 1 + u32::from(probe_vlan) * 2;
    (ifaces + queries) * REQUEST_ATTEMPTS
}

// ---------------------------------------------------------------------------------------------------------------------
// Display
// ---------------------------------------------------------------------------------------------------------------------

/// The link state as "speed/duplex" ( "down" for a down link, "???" when
/// the state is unknown ): the second line of a port cell.
pub fn state_text(link: Option<Link>, duplex: Option<Duplex>) -> String {
    let (base, duplex) = match link {
        None => return "???".to_string(),
        Some(Link::None) => return "down".to_string(),
        Some(Link::Speed10Mbps) => ("10M", duplex),
        Some(Link::Speed100Mbps) => ("100M", duplex),
        Some(Link::Speed1Gbps) => ("1G", duplex),
        Some(Link::Speed10Gbps) => ("10G", duplex),
        Some(Link::Unknown) => return "???".to_string(),
    };
    match duplex {
        Some(Duplex::Full) => format!("{base}/f"),
        Some(Duplex::Half) => format!("{base}/h"),
        None => base.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// VLAN view
// ---------------------------------------------------------------------------------------------------------------------

/// The VLAN view of one port, derived from the VLAN configuration of
/// the switch: the PVID ( the VLAN of the untagged frames, i.e. the VLAN
/// the port is "in" ) and the member VLANs, split into the ones carried
/// without an 802.1Q tag ( the "untagged" VLANs, the "U" cell state of
/// the Netgear UI ) and the ones carried with an 802.1Q tag ( the
/// "tagged" VLANs, the "T" cell state ).
pub struct PortVlans {
    /// The port VLAN ID ( None: not reported ).
    pub pvid: Option<u16>,
    /// The member VLANs carried without an 802.1Q tag ( the "untagged"
    /// VLANs of the port ), sorted ascending.
    pub untagged: Vec<u16>,
    /// The member VLANs carried with an 802.1Q tag ( the "tagged" VLANs
    /// of the port; empty for the port-based VLAN engines, which have no
    /// tagged ports ), sorted ascending.
    pub tagged: Vec<u16>,
}

/// The VLAN view of one port ( all unknown when the switch has no VLAN
/// data ).
pub fn port_vlans(vlan: &Option<VlanStats>, port: u8) -> PortVlans {
    let Some(v) = vlan else {
        return PortVlans {
            pvid: None,
            untagged: Vec::new(),
            tagged: Vec::new(),
        };
    };
    let pvid = v.pvids.iter().find(|p| p.port_no == port).map(|p| p.pvid);
    let mut untagged = Vec::new();
    let mut tagged = Vec::new();
    for m in &v.memberships {
        if m.member_ports.contains(&port) {
            if m.tagged_ports.contains(&port) {
                tagged.push(m.vlan);
            } else {
                untagged.push(m.vlan);
            }
        }
    }
    untagged.sort();
    tagged.sort();
    PortVlans {
        pvid,
        untagged,
        tagged,
    }
}

/// True when the VLAN configuration carries a VLAN table ( i.e. the VLAN
/// engine is not disabled; a disabled engine has no VLAN data to show in
/// a table and no columns to explain in the footer / legend ).
pub fn has_vlan_table(v: &VlanStats) -> bool {
    v.engine != Some(0)
}

/// Format a list of VLAN IDs as "1, 100, 200" ( "\u{2014}" when empty ).
pub fn vlans_text(vlans: &[u16]) -> String {
    if vlans.is_empty() {
        "\u{2014}".to_string()
    } else {
        vlans
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{VlanMembership, VlanPvid};

    fn port(port: u8, link: Option<Link>, duplex: Option<Duplex>, name: Option<&str>) -> PortMap {
        PortMap {
            port,
            link,
            duplex,
            name: name.map(String::from),
            expected_speed_mbps: None,
            expected_duplex: None,
            expected_pvid: None,
            expected_untagged_vlans: Vec::new(),
            expected_tagged_vlans: Vec::new(),
            uplink: None,
            allow_down: false,
            unused: false,
        }
    }

    /// A port with the given expectations ( in addition to the link state ).
    fn expected(
        port: u8,
        link: Option<Link>,
        duplex: Option<Duplex>,
        expected_speed_mbps: Option<f64>,
        expected_duplex: Option<Duplex>,
    ) -> PortMap {
        PortMap {
            port,
            link,
            duplex,
            name: None,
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

    /// A port marked allow_down ( in addition to the given expectations ).
    fn allowed_down(
        port: u8,
        link: Option<Link>,
        duplex: Option<Duplex>,
        expected_speed_mbps: Option<f64>,
        expected_duplex: Option<Duplex>,
    ) -> PortMap {
        PortMap {
            allow_down: true,
            ..expected(port, link, duplex, expected_speed_mbps, expected_duplex)
        }
    }

    /// A port marked unused ( a free port, in addition to the link state ).
    fn unused_port(no: u8, link: Option<Link>, duplex: Option<Duplex>) -> PortMap {
        PortMap {
            unused: true,
            ..port(no, link, duplex, None)
        }
    }

    fn vlan_fixture() -> VlanStats {
        VlanStats {
            engine: Some(4),
            pvids: vec![
                VlanPvid {
                    port_no: 1,
                    pvid: 1,
                },
                VlanPvid {
                    port_no: 2,
                    pvid: 1,
                },
                VlanPvid {
                    port_no: 3,
                    pvid: 100,
                },
            ],
            memberships: vec![
                VlanMembership {
                    vlan: 1,
                    member_ports: vec![1, 2, 3, 4],
                    tagged_ports: Vec::new(),
                },
                VlanMembership {
                    vlan: 100,
                    member_ports: vec![2, 3],
                    tagged_ports: vec![2],
                },
            ],
        }
    }

    #[test]
    fn test_state_text() {
        assert_eq!(
            state_text(Some(Link::Speed1Gbps), Some(Duplex::Full)),
            "1G/f"
        );
        assert_eq!(
            state_text(Some(Link::Speed100Mbps), Some(Duplex::Half)),
            "100M/h"
        );
        assert_eq!(
            state_text(Some(Link::Speed10Gbps), Some(Duplex::Full)),
            "10G/f"
        );
        assert_eq!(state_text(Some(Link::None), None), "down");
        assert_eq!(state_text(None, None), "???");
        assert_eq!(state_text(Some(Link::Unknown), None), "???");
    }

    #[test]
    fn test_is_mismatch() {
        // No expectations: never a mismatch.
        assert!(!port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None).is_mismatch(true));

        // Speed mismatch ( 100M observed, 1G expected ).
        assert!(
            expected(
                1,
                Some(Link::Speed100Mbps),
                Some(Duplex::Full),
                Some(1000.0),
                None
            )
            .is_mismatch(true)
        );
        // Speed match.
        assert!(
            !expected(
                1,
                Some(Link::Speed1Gbps),
                Some(Duplex::Full),
                Some(1000.0),
                None
            )
            .is_mismatch(true)
        );

        // Duplex mismatch ( full observed, half expected ), speed matches.
        assert!(
            expected(
                1,
                Some(Link::Speed1Gbps),
                Some(Duplex::Full),
                Some(1000.0),
                Some(Duplex::Half)
            )
            .is_mismatch(true)
        );
        // Duplex match.
        assert!(
            !expected(
                1,
                Some(Link::Speed1Gbps),
                Some(Duplex::Full),
                Some(1000.0),
                Some(Duplex::Full)
            )
            .is_mismatch(true)
        );

        // A known down port with an expectation is a mismatch, but only
        // while the switch is reachable; a down switch has no data to
        // compare against.
        let down = expected(1, Some(Link::None), None, Some(1000.0), None);
        assert!(down.is_mismatch(true));
        assert!(!down.is_mismatch(false));
        let unknown = expected(1, None, None, Some(1000.0), None);
        assert!(!unknown.is_mismatch(true));
        assert!(!unknown.is_mismatch(false));

        // A down port marked allow_down is not a mismatch ( the device
        // may be powered off, e.g. at night ), but a link that is up and
        // deviates from the expectation still is.
        let down_ok = allowed_down(1, Some(Link::None), None, Some(1000.0), None);
        assert!(!down_ok.is_mismatch(true));
        assert!(!down_ok.is_mismatch(false));
        let up_slow = allowed_down(
            1,
            Some(Link::Speed100Mbps),
            Some(Duplex::Full),
            Some(1000.0),
            None,
        );
        assert!(up_slow.is_mismatch(true));
        let up_ok = allowed_down(
            1,
            Some(Link::Speed1Gbps),
            Some(Duplex::Full),
            Some(1000.0),
            None,
        );
        assert!(!up_ok.is_mismatch(true));

        // unused: a free port is expected to be down. A down link is not
        // a mismatch ( also on a reachable switch ), an up link is a
        // mismatch, an unknown link state is not marked.
        let unused_down = unused_port(1, Some(Link::None), None);
        assert!(!unused_down.is_mismatch(true));
        assert!(!unused_down.is_mismatch(false));
        let unused_up = unused_port(1, Some(Link::Speed1Gbps), Some(Duplex::Full));
        assert!(unused_up.is_mismatch(true));
        assert!(unused_up.is_mismatch(false));
        let unused_unknown = unused_port(1, None, None);
        assert!(!unused_unknown.is_mismatch(true));
    }

    #[test]
    fn test_port_vlans() {
        let vlan = Some(vlan_fixture());

        // Port 1: PVID 1, member of VLAN 1 only ( untagged ).
        let p = port_vlans(&vlan, 1);
        assert_eq!(p.pvid, Some(1));
        assert_eq!(p.untagged, vec![1]);
        assert!(p.tagged.is_empty());

        // Port 2: PVID 1, member of 1 ( untagged ) and 100 ( tagged ).
        let p = port_vlans(&vlan, 2);
        assert_eq!(p.pvid, Some(1));
        assert_eq!(p.untagged, vec![1]);
        assert_eq!(p.tagged, vec![100]);

        // Port 3: PVID 100, member of 1 and 100, none of them tagged.
        let p = port_vlans(&vlan, 3);
        assert_eq!(p.pvid, Some(100));
        assert_eq!(p.untagged, vec![1, 100]);
        assert!(p.tagged.is_empty());

        // Port 4: no PVID reported, member of VLAN 1 only.
        let p = port_vlans(&vlan, 4);
        assert_eq!(p.pvid, None);
        assert_eq!(p.untagged, vec![1]);
        assert!(p.tagged.is_empty());

        // No VLAN data: everything unknown.
        let none: Option<VlanStats> = None;
        let p = port_vlans(&none, 1);
        assert_eq!(p.pvid, None);
        assert!(p.untagged.is_empty());
        assert!(p.tagged.is_empty());
    }
}
