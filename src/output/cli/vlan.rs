//! The VLAN section of the port map ( one block per switch with VLAN
//! data ): the PVID of every port and the VLANs of it ( tagged /
//! untagged ), with the expectations of the config file and the
//! mismatch markers ( the `!` prefixes ).

use crate::core::engine_text;
use crate::core::map::{SwitchMap, port_vlans, vlans_text};
use crate::output::cli::render::{pad_left, pad_right, truncate};

/// The VLAN section of the map output ( one per switch with VLAN data ):
/// the engine mode and a table with, for every port, the PVID ( the VLAN
/// of the untagged frames ), the untagged VLANs ( the member VLANs
/// carried without an 802.1Q tag ) and the tagged ones ( carried with an
/// 802.1Q tag ). The table shows the configured ( static ) VLAN setup of
/// the switch, not the live per-link state. Returns None when the switch
/// has no VLAN data ( and
/// the VLAN probe did not fail either, in which case the failure is
/// reported in one line; the details are in the log at the warn level ).
pub fn vlan_section(sw: &SwitchMap) -> Option<String> {
    match &sw.vlan {
        Some(v) if v.engine == Some(0) => {
            Some("  vlans: engine disabled ( no VLAN data )\n".to_string())
        }
        Some(v) => {
            const NAME_MAX: usize = 28;
            const LIST_MAX: usize = 32;

            let engine = match v.engine {
                Some(mode) => engine_text(mode).to_string(),
                None => "unknown".to_string(),
            };

            // The raw cells of every row ( port, name, PVID, untagged,
            // tagged ), names and lists truncated to a sane width. A
            // leading "!" marks a cell that differs from the VLAN
            // expectation of the config file ( for a port that carries
            // the respective expectation, like the "!" in the port cells ).
            let raw: Vec<(String, String, String, String, String)> = sw
                .ports
                .iter()
                .map(|p| {
                    let v = port_vlans(&sw.vlan, p.port);
                    let mark = |actual: String, matches_expected: bool| {
                        let text = if matches_expected {
                            actual
                        } else {
                            format!("!{actual}")
                        };
                        truncate(&text, LIST_MAX)
                    };
                    let pvid = v
                        .pvid
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "\u{2014}".to_string());
                    // A cell is marked only when the port carries the
                    // respective expectation and it does not match ( an
                    // unset expectation is not compared ).
                    (
                        p.port.to_string(),
                        truncate(p.name.as_deref().unwrap_or(""), NAME_MAX),
                        mark(pvid, p.expected_pvid.is_none() || v.pvid == p.expected_pvid),
                        mark(
                            vlans_text(&v.untagged),
                            p.expected_untagged_vlans.is_empty()
                                || v.untagged == p.expected_untagged_vlans,
                        ),
                        mark(
                            vlans_text(&v.tagged),
                            p.expected_tagged_vlans.is_empty()
                                || v.tagged == p.expected_tagged_vlans,
                        ),
                    )
                })
                .collect();

            // The width of every column: at least the width of the header
            // cell ( and 4 for the port and PVID columns, so that single
            // digits do not squeeze the column ).
            let width = |idx: usize, min: usize| {
                raw.iter()
                    .map(|r| {
                        match idx {
                            0 => &r.0,
                            1 => &r.1,
                            2 => &r.2,
                            3 => &r.3,
                            _ => &r.4,
                        }
                        .chars()
                        .count()
                    })
                    .max()
                    .unwrap_or(min)
                    .max(min)
            };
            let w_port = width(0, 4);
            let w_name = width(1, 0);
            let w_pvid = width(2, 4);
            let w_untagged = width(3, "untagged".len());
            let w_tagged = width(4, "tagged".len());

            let mut out = String::new();
            out.push_str(&format!("  vlans ( engine: {engine} ):\n"));

            let mut head: Vec<String> = vec![pad_right("port", w_port)];
            if w_name > 0 {
                head.push(pad_left("name", w_name));
            }
            head.push(pad_right("pvid", w_pvid));
            head.push(pad_left("untagged", w_untagged));
            head.push(pad_left("tagged", w_tagged));
            out.push_str(&format!("  {}\n", head.join("  ").trim_end()));

            let mut rule: Vec<String> = vec!["\u{2500}".repeat(w_port)];
            if w_name > 0 {
                rule.push("\u{2500}".repeat(w_name));
            }
            rule.push("\u{2500}".repeat(w_pvid));
            rule.push("\u{2500}".repeat(w_untagged));
            rule.push("\u{2500}".repeat(w_tagged));
            out.push_str(&format!("  {}\n", rule.join("  ").trim_end()));

            for (port, name, pvid, untagged, tagged) in &raw {
                let mut cells: Vec<String> = vec![pad_right(port, w_port)];
                if w_name > 0 {
                    cells.push(pad_left(name, w_name));
                }
                cells.push(pad_right(pvid, w_pvid));
                cells.push(pad_left(untagged, w_untagged));
                cells.push(pad_left(tagged, w_tagged));
                out.push_str(&format!("  {}\n", cells.join("  ").trim_end()));
            }

            // A membership engine without memberships can only mean that
            // the second ( membership ) query did not answer.
            if matches!(v.engine, Some(1..=4)) && v.memberships.is_empty() {
                out.push_str("  ( membership data missing )\n");
            }
            Some(out)
        }
        None if sw.vlan_error.is_some() => {
            Some("  vlans: probe failed ( see the log )\n".to_string())
        }
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::map::PortMap;
    use crate::core::stats::{Duplex, Link, VlanMembership, VlanPvid, VlanStats};
    use crate::output::cli::{TopoFormat, render_with};
    use std::collections::BTreeMap;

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

    /// A probed switch with the given name / address / up state and the
    /// given ports ( for the topology tests ).
    fn switch_map(name: &str, address: &str, up: bool, ports: Vec<PortMap>) -> SwitchMap {
        SwitchMap {
            name: Some(name.to_string()),
            address: address.to_string(),
            up,
            error: None,
            ports,
            vlan: None,
            vlan_error: None,
        }
    }

    /// The VLAN configuration of the VLAN tests: an 802.1Q advanced
    /// engine, the PVIDs of three ports and two VLANs ( VLAN 1 on ports
    /// 1-4, VLAN 100 on ports 2 and 3 — tagged on port 2 only ).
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
    fn test_vlan_section_render() {
        let mut sw = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![
                port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("PC")),
                port(
                    2,
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                    Some("uplink"),
                ),
                port(4, Some(Link::None), None, None),
            ],
        );
        sw.vlan = Some(vlan_fixture());

        let out = render_with(
            &[sw],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );

        assert!(
            out.contains("vlans ( engine: 802.1Q advanced ):"),
            "{}",
            out
        );
        assert!(out.contains("pvid"), "{}", out);
        // The header line carries the column names of the table.
        let head = out
            .lines()
            .find(|l| l.trim_start().starts_with("port"))
            .unwrap();
        assert!(head.contains("untagged"), "{head}");
        assert!(head.contains("tagged"), "{head}");
        // The row of port 2 ( in the VLAN table ) carries the PVID ( 1 ),
        // the untagged VLAN ( 1 ) and the tagged one ( 100 ).
        let row = out
            .lines()
            .find(|l| l.contains("uplink") && l.contains("100"))
            .unwrap();
        assert!(row.trim_start().starts_with("2"), "{row}");
        // The footer explains the columns of the VLAN table.
        assert!(out.contains("vlans: pvid ="), "{}", out);
    }

    #[test]
    fn test_vlan_section_expectations_and_unused() {
        let mut sw = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![
                port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("PC")),
                port(
                    2,
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                    Some("uplink"),
                ),
                port(3, Some(Link::None), None, Some("free")),
            ],
        );
        sw.vlan = Some(vlan_fixture());

        // Port 1 ( actual: pvid 1, untagged 1 ): the expectation
        // disagrees with both cells, so both are marked with "!".
        let p1 = sw.ports.iter_mut().find(|p| p.port == 1).unwrap();
        p1.expected_pvid = Some(100);
        p1.expected_untagged_vlans = vec![100];
        // Port 2 ( actual: pvid 1, untagged 1, tagged 100 ): the
        // expectation matches, so no cell is marked.
        let p2 = sw.ports.iter_mut().find(|p| p.port == 2).unwrap();
        p2.expected_pvid = Some(1);
        p2.expected_untagged_vlans = vec![1];
        p2.expected_tagged_vlans = vec![100];
        // Port 3 ( actual: pvid 100, untagged 1 and 100 ) carries no
        // expectation: no cell is marked, and the down link of this
        // unused port is the expected state ( no "!" in the port grid ).
        let p3 = sw.ports.iter_mut().find(|p| p.port == 3).unwrap();
        p3.unused = true;

        let out = render_with(
            &[sw],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );

        // The footer explains the "!" marker and the unused ports.
        assert!(
            out.contains("differs from the expected VLAN configuration"),
            "{}",
            out
        );
        assert!(out.contains("unused: the port is marked unused"), "{}", out);
        // The port name legend carries the unused note.
        assert!(out.contains("3  free ( unused )"), "{}", out);

        // The VLAN row of port 1 carries the marked cells.
        let row1 = out
            .lines()
            .filter(|l| l.contains("PC"))
            .find(|l| l.contains("!1"))
            .expect("a VLAN row of port 1 with a marked cell");
        assert!(row1.contains("!1"), "{row1}");
        // The VLAN row of port 2 matches the expectation and is
        // unmarked.
        let row2 = out
            .lines()
            .find(|l| l.contains("uplink") && l.contains("100"))
            .unwrap();
        assert!(!row2.contains('!'), "{row2}");
        // The VLAN row of port 3 ( no expectation ) is unmarked as
        // well, even though its cells are filled.
        let row3 = out
            .lines()
            .find(|l| l.trim_start().starts_with("3  free") && l.contains("100"))
            .expect("a VLAN row of port 3");
        assert!(!row3.contains('!'), "{row3}");
        // The port grid marks no mismatch for the down, unused port.
        let grid = out
            .lines()
            .find(|l| l.contains("down"))
            .expect("a grid line");
        assert!(!grid.contains("!3"), "{grid}");
    }

    #[test]
    fn test_vlan_section_disabled_engine() {
        let mut sw = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None)],
        );
        sw.vlan = Some(VlanStats {
            engine: Some(0),
            pvids: Vec::new(),
            memberships: Vec::new(),
        });

        let out = render_with(
            &[sw],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        assert!(
            out.contains("vlans: engine disabled ( no VLAN data )"),
            "{}",
            out
        );
        // No table and no footer explanation for a disabled engine.
        assert!(!out.contains("untagged"), "{}", out);
        assert!(!out.contains("vlans: pvid ="), "{}", out);
    }

    #[test]
    fn test_vlan_section_probe_failed_and_absent() {
        // A failed VLAN probe is reported in one line, the link state
        // map is still shown.
        let mut failed = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None)],
        );
        failed.vlan_error = Some("no response".to_string());
        let out = render_with(
            &[failed],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        assert!(
            out.contains("vlans: probe failed ( see the log )"),
            "{}",
            out
        );
        assert!(out.contains("1G/f"), "{}", out);

        // No VLAN data and no probe error ( e.g. the probe is disabled or
        // the switch is down ): no VLAN section at all.
        let absent = switch_map(
            "b",
            "10.0.0.2",
            true,
            vec![port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None)],
        );
        let out = render_with(
            &[absent],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        assert!(!out.contains("vlans"), "{}", out);
    }
}
