//! The VLAN topology section of the port map: every VLAN of the switch
//! set with its member ports ( on every switch ) and the connected
//! segments of the VLAN ( over the uplinks that carry the VLAN ),
//! rendered as the per-VLAN list of the member ports ( the default ) or
//! as the graph descriptions ( the ASCII art map, the Mermaid
//! flowchart, the Graphviz DOT graph; the `--map.vlan-topo` option ).

use crate::core::map::{SwitchMap, has_vlan_table};
use crate::core::vlan_topology::{Vlan, VlanSite, collect, dot_graph, mermaid_graph};
use crate::output::cli::TopoFormat;
use crate::output::cli::render::{pad_left, paint, state_color, truncate};
use log::warn;
use std::collections::BTreeMap;

/// The VLAN topology section of the map output: one block per VLAN ( in
/// VLAN ID order ) with the member ports of the VLAN on every switch —
/// the port with the name of the switch, the link state ( the same
/// format, colors and `!`-free state as the port cells ), the
/// membership state ( U untagged / T tagged, ` ( pvid )` when the VLAN
/// is the PVID of the port ) and the name of the port ( the end device )
/// — and the connected segments of the VLAN ( the `!` marker and the
/// segments below the block when the member ports are not connected into
/// one segment over the uplinks that carry the VLAN ). The format of the
/// section is given by `format` ( see TopoFormat ). Returns None when
/// no switch carries VLAN data.
pub fn vlan_topology(
    maps: &[SwitchMap],
    vlan_names: &BTreeMap<u16, String>,
    colored: bool,
    format: TopoFormat,
) -> Option<String> {
    let vlans = collect(maps, vlan_names);
    if vlans.is_empty() {
        return None;
    }

    let mut out = String::new();
    out.push_str(&format!("vlan topology: {} vlan(s)\n", vlans.len()));

    match format {
        TopoFormat::List => out.push_str(&vlan_list(&vlans, colored)),
        TopoFormat::Ascii => {
            out.push('\n');
            out.push_str(&vlan_ascii(&vlans, colored));
        }
        TopoFormat::Mermaid => {
            out.push('\n');
            out.push_str("```mermaid\n");
            out.push_str(&mermaid_graph(&vlans));
            out.push_str("```\n");
        }
        TopoFormat::Dot => {
            out.push('\n');
            out.push_str(&dot_graph(&vlans));
        }
        TopoFormat::All => {
            out.push_str(&vlan_list(&vlans, colored));
            out.push('\n');
            out.push_str("```mermaid\n");
            out.push_str(&mermaid_graph(&vlans));
            out.push_str("```\n");
            out.push('\n');
            out.push_str(&dot_graph(&vlans));
        }
    }

    // A switch with an ( active ) VLAN engine without membership data
    // ( the membership query did not answer ) and a switch with a failed
    // VLAN probe: the VLAN topology of that switch is incomplete.
    let label = |sw: &SwitchMap| sw.name.clone().unwrap_or_else(|| sw.address.clone());
    let missing: Vec<String> = maps
        .iter()
        .filter(|m| {
            m.vlan
                .as_ref()
                .is_some_and(|v| has_vlan_table(v) && v.memberships.is_empty())
        })
        .map(label)
        .collect();
    if !missing.is_empty() {
        out.push_str(&format!(
            "( membership data missing on: {} )\n",
            missing.join(", ")
        ));
    }
    let failed: Vec<String> = maps
        .iter()
        .filter(|m| m.vlan_error.is_some())
        .map(label)
        .collect();
    if !failed.is_empty() {
        out.push_str(&format!(
            "( vlan probe failed on: {} )\n",
            failed.join(", ")
        ));
    }

    Some(out)
}

/// The membership state of a member port as the text of the list format
/// ( "U" untagged / "T" tagged, with the PVID marker ).
fn mode_text(s: &VlanSite) -> String {
    let mut text = s.mode().to_string();
    if s.pvid {
        text.push_str(" ( pvid )");
    }
    text
}

/// The per-VLAN list of the VLAN topology ( the `list` format ): one
/// block per VLAN ( in VLAN ID order ) with a header line ( the number
/// of member ports and the connected segments of the VLAN, marked "!"
/// when the VLAN is not connected ) and one line per member port ( the
/// port with the name of the switch, the link state ( the same format
/// and colors as the port cells ), the membership state ( U untagged /
/// T tagged, " ( pvid )" when the VLAN is the PVID of the port ) and the
/// name of the port ( the end device ) ).
fn vlan_list(vlans: &[Vlan], colored: bool) -> String {
    const NAME_MAX: usize = 28;
    const W_STATE: usize = 8; // width of one state cell ( as in the port grid )

    // The column widths ( the widest endpoint and membership cell ).
    let w_ep = vlans
        .iter()
        .flat_map(|v| v.sites.iter())
        .map(|s| s.endpoint().chars().count())
        .max()
        .unwrap_or(1);
    let w_mode = vlans
        .iter()
        .flat_map(|v| v.sites.iter())
        .map(|s| mode_text(s).chars().count())
        .max()
        .unwrap_or(1);

    let mut out = String::new();
    for (i, v) in vlans.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let segments = if v.connected() {
            "1 segment".to_string()
        } else {
            format!("! {} segments", v.segments.len())
        };
        out.push_str(&format!(
            "vlan {}{}: {} port(s), {segments}\n",
            v.vlan,
            v.name
                .as_ref()
                .map(|n| format!(" ({n})"))
                .unwrap_or_default(),
            v.sites.len()
        ));
        for s in &v.sites {
            let state = paint(
                if colored { state_color(s.link) } else { None },
                &pad_left(&s.state_text(), W_STATE),
            );
            let mut line = format!(
                "  {}  {}  {}",
                pad_left(&s.endpoint(), w_ep),
                state,
                pad_left(&mode_text(s), w_mode)
            );
            if let Some(name) = s.name.as_deref().filter(|n| !n.is_empty()) {
                line.push_str("  ");
                line.push_str(&truncate(name, NAME_MAX));
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        if !v.connected() {
            let segs: Vec<String> = v
                .segments
                .iter()
                .map(|g| format!("[ {} ]", g.join(", ")))
                .collect();
            out.push_str(&format!("  segments: {}\n", segs.join("  ")));
        }
    }
    out
}

/// The VLAN topology as an ASCII art map: the Mermaid description
/// rendered by selkie ( box-drawing characters for the nodes, braille
/// dots for the edge routing; pipe friendly, works in every terminal ).
/// When the rendering fails, the plain list is returned instead.
fn vlan_ascii(vlans: &[Vlan], colored: bool) -> String {
    let mermaid = mermaid_graph(vlans);
    let ascii = match selkie::render_text_ascii(&mermaid) {
        Ok(ascii) => ascii,
        Err(e) => {
            warn!("map: failed to render the vlan topology map ( {e} ): falling back to the list");
            return vlan_list(vlans, colored);
        }
    };
    ascii
        .lines()
        .map(|l| format!("  {}", l.trim_end()))
        .collect::<Vec<_>>()
        .join("\n")
        .trim_matches('\n')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Uplink;
    use crate::core::map::PortMap;
    use crate::core::stats::{Duplex, Link, VlanMembership, VlanPvid, VlanStats};

    /// A port with the given link state ( the uplink annotation and the
    /// name can be set on the result, for the topology tests ).
    fn port(port: u8, link: Option<Link>, duplex: Option<Duplex>) -> PortMap {
        PortMap {
            port,
            link,
            duplex,
            name: None,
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

    fn switch_map(
        name: &str,
        address: &str,
        up: bool,
        ports: Vec<PortMap>,
        vlan: Option<VlanStats>,
    ) -> SwitchMap {
        SwitchMap {
            name: Some(name.to_string()),
            address: address.to_string(),
            up,
            error: None,
            ports,
            vlan,
            vlan_error: None,
        }
    }

    /// Two switches ( a:2 <-> b:1 ) and the router at a:3: VLAN 1 on
    /// a:1 ( the access port of "PC" ) and a:2 ( the uplink ), VLAN 100
    /// on a:2 ( tagged ), a:3 ( the untagged PVID of the router uplink )
    /// and b:1 ( tagged ) plus the printer on b:2 ( the access port of
    /// VLAN 100, the PVID ).
    fn maps_fixture() -> Vec<SwitchMap> {
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![
                {
                    let mut p = port(1, Some(Link::Speed1Gbps), Some(Duplex::Full));
                    p.name = Some("PC".to_string());
                    p
                },
                {
                    let mut p = port(2, Some(Link::Speed1Gbps), Some(Duplex::Full));
                    p.uplink = Some(Uplink::Internal {
                        switch: "b".to_string(),
                        port: 1,
                    });
                    p
                },
                {
                    let mut p = port(3, Some(Link::Speed100Mbps), Some(Duplex::Full));
                    p.uplink = Some(Uplink::External {
                        device: "router".to_string(),
                    });
                    p
                },
            ],
            Some(VlanStats {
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
                        member_ports: vec![1, 2],
                        tagged_ports: Vec::new(),
                    },
                    VlanMembership {
                        vlan: 100,
                        member_ports: vec![2, 3],
                        tagged_ports: vec![2],
                    },
                ],
            }),
        );
        let b = switch_map(
            "b",
            "10.0.0.2",
            true,
            vec![
                {
                    let mut p = port(1, Some(Link::Speed1Gbps), Some(Duplex::Full));
                    p.uplink = Some(Uplink::Internal {
                        switch: "a".to_string(),
                        port: 2,
                    });
                    p
                },
                {
                    let mut p = port(2, Some(Link::Speed100Mbps), Some(Duplex::Full));
                    p.name = Some("printer".to_string());
                    p
                },
            ],
            Some(VlanStats {
                engine: Some(4),
                pvids: vec![
                    VlanPvid {
                        port_no: 1,
                        pvid: 1,
                    },
                    VlanPvid {
                        port_no: 2,
                        pvid: 100,
                    },
                ],
                memberships: vec![
                    VlanMembership {
                        vlan: 1,
                        member_ports: vec![1],
                        tagged_ports: Vec::new(),
                    },
                    VlanMembership {
                        vlan: 100,
                        member_ports: vec![1, 2],
                        tagged_ports: vec![1],
                    },
                ],
            }),
        );
        vec![a, b]
    }

    #[test]
    fn test_vlan_topology_list() {
        let out = vlan_topology(&maps_fixture(), &BTreeMap::new(), false, TopoFormat::List);
        let out = out.expect("a VLAN topology section");

        assert!(out.starts_with("vlan topology: 2 vlan(s)\n"), "{}", out);

        // The block of VLAN 1 ( connected ): one line per member port
        // ( endpoint, state, membership state, the PVID marker and the
        // name of the port ).
        assert!(out.contains("vlan 1: 3 port(s), 1 segment\n"), "{}", out);
        assert!(out.contains("  a:1  1G/f      U ( pvid )  PC"), "{}", out);
        assert!(out.contains("  a:2  1G/f      U ( pvid )"), "{}", out);
        assert!(out.contains("  b:1  1G/f      U ( pvid )"), "{}", out);

        // The block of VLAN 100 ( connected ): the tagged members are
        // marked "T" and the PVID of the printer port is marked.
        assert!(out.contains("vlan 100: 4 port(s), 1 segment\n"), "{}", out);
        assert!(out.contains("  a:2  1G/f      T"), "{}", out);
        assert!(out.contains("  a:3  100M/f    U ( pvid )"), "{}", out);
        assert!(out.contains("  b:1  1G/f      T"), "{}", out);
        assert!(
            out.contains("  b:2  100M/f    U ( pvid )  printer"),
            "{}",
            out
        );
        // A connected VLAN lists no segments.
        assert!(!out.contains("segments: "), "{}", out);
    }

    #[test]
    fn test_vlan_topology_named() {
        let mut names = BTreeMap::new();
        names.insert(100u16, "VoIP".to_string());
        let out = vlan_topology(&maps_fixture(), &names, false, TopoFormat::List).unwrap();
        // The name of the VLAN ( from the [vlans] section of the config
        // file ) is shown in parentheses in the header of the block; the
        // unnamed VLAN keeps the plain header.
        assert!(out.contains("vlan 1: 3 port(s), 1 segment\n"), "{}", out);
        assert!(
            out.contains("vlan 100 (VoIP): 4 port(s), 1 segment\n"),
            "{}",
            out
        );
        assert!(!out.contains("vlan 100:"), "{}", out);
    }

    #[test]
    fn test_vlan_topology_disconnected_lists_segments() {
        // Drop the VLAN 100 membership of b:1 ( the uplink to a no
        // longer carries the VLAN ), keep it on the printer ( b:2 ) :
        // the member ports of a and of b are not connected, so the
        // block is marked "!" and lists the segments.
        let mut maps = maps_fixture();
        maps[1].vlan.as_mut().unwrap().memberships = vec![
            VlanMembership {
                vlan: 1,
                member_ports: vec![1],
                tagged_ports: Vec::new(),
            },
            VlanMembership {
                vlan: 100,
                member_ports: vec![2],
                tagged_ports: Vec::new(),
            },
        ];
        let out = vlan_topology(&maps, &BTreeMap::new(), false, TopoFormat::List).unwrap();

        assert!(
            out.contains("vlan 100: 3 port(s), ! 2 segments\n"),
            "{}",
            out
        );
        assert!(out.contains("  segments: [ a, *router ]  [ b ]"), "{}", out);
        // The connected VLAN 1 is unmarked.
        assert!(out.contains("vlan 1: 3 port(s), 1 segment\n"), "{}", out);
    }

    #[test]
    fn test_vlan_topology_incomplete_data() {
        // A switch with an active engine but no membership data and a
        // switch with a failed VLAN probe are reported below the
        // section.
        let mut maps = maps_fixture();
        maps[1].vlan.as_mut().unwrap().memberships = Vec::new();
        maps[1].name = Some("b-missing".to_string());
        maps.push(switch_map("c", "10.0.0.3", true, Vec::new(), None));
        maps[2].vlan_error = Some("no response".to_string());

        let out = vlan_topology(&maps, &BTreeMap::new(), false, TopoFormat::List).unwrap();
        assert!(
            out.contains("( membership data missing on: b-missing )"),
            "{}",
            out
        );
        assert!(out.contains("( vlan probe failed on: c )"), "{}", out);
    }

    #[test]
    fn test_vlan_topology_mermaid_and_dot() {
        let out = vlan_topology(
            &maps_fixture(),
            &BTreeMap::new(),
            false,
            TopoFormat::Mermaid,
        )
        .unwrap();
        assert!(out.contains("```mermaid\ngraph LR"), "{}", out);
        assert!(out.contains("v100[\"VLAN 100\"]"), "{}", out);
        assert!(out.contains("```"), "{}", out);
        // The list is not part of the mermaid format.
        assert!(!out.contains("vlan 1: "), "{}", out);

        let out = vlan_topology(&maps_fixture(), &BTreeMap::new(), false, TopoFormat::Dot).unwrap();
        assert!(out.contains("graph prosafe_vlan_topology {"), "{}", out);
        assert!(
            out.contains("dot -Tsvg prosafe-vlan-topology.dot"),
            "{}",
            out
        );
        assert!(!out.contains("vlan 1: "), "{}", out);

        // All: the list plus both graph descriptions.
        let out = vlan_topology(&maps_fixture(), &BTreeMap::new(), false, TopoFormat::All).unwrap();
        assert!(out.contains("vlan 1: 3 port(s), 1 segment"), "{}", out);
        assert!(out.contains("```mermaid\ngraph LR"), "{}", out);
        assert!(out.contains("graph prosafe_vlan_topology {"), "{}", out);
    }

    #[test]
    fn test_vlan_topology_ascii_map() {
        let out =
            vlan_topology(&maps_fixture(), &BTreeMap::new(), false, TopoFormat::Ascii).unwrap();
        // The rendered map: box-drawing characters for the nodes and the
        // label of every edge ( the membership state ).
        assert!(out.contains("┌"), "{}", out);
        assert!(out.contains("VLAN 100"), "{}", out);
        // The plain list is not part of the ascii map.
        assert!(!out.contains("vlan 1: "), "{}", out);
    }

    #[test]
    fn test_vlan_topology_colors() {
        let colored =
            vlan_topology(&maps_fixture(), &BTreeMap::new(), true, TopoFormat::List).unwrap();
        assert!(colored.contains("\u{1b}"), "{}", colored);
        let plain =
            vlan_topology(&maps_fixture(), &BTreeMap::new(), false, TopoFormat::List).unwrap();
        assert!(!plain.contains('\u{1b}'), "{}", plain);
    }

    #[test]
    fn test_vlan_topology_empty_without_vlan_data() {
        // No VLAN data ( probe disabled, all switches down ): no section.
        let maps = vec![switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![port(1, Some(Link::Speed1Gbps), Some(Duplex::Full))],
            None,
        )];
        assert!(vlan_topology(&maps, &BTreeMap::new(), false, TopoFormat::List).is_none());
    }
}
