//! The link topology section of the port map: the interconnect links
//! of the switches, rendered as a compact list ( the default ), as the
//! ASCII art map or as a Mermaid graph ( the `--map.link-topo` option ).

use crate::core::link_topology::{
    Endpoint, Link, collect_links, dot_graph, endpoint_state, mermaid_graph,
};
use crate::core::map::SwitchMap;
use crate::output::cli::TopoFormat;
use crate::output::cli::render::{fit, pad_left, paint, state_color};
use log::warn;

/// The link state of one end of a link of the link topology: the same
/// format ( speed + duplex ), colors and `!` mismatch markers as the
/// port cells of the map, or "???" when the switch or the port is
/// unknown.
fn endpoint_cell(maps: &[SwitchMap], ep: &Endpoint, colored: bool) -> String {
    const W: usize = 8; // width of one state cell ( as in the port grid )
    let (text, link) = endpoint_state(maps, ep);
    paint(
        if colored { state_color(link) } else { None },
        &fit(&text, W),
    )
}

/// The link topology section of the map output: the interconnect links
/// from the `uplink` annotations of the config file, in the format
/// given by `format` ( see TopoFormat ): the ASCII art map ( the
/// default ), the plain link list, the Mermaid flowchart, the Graphviz
/// DOT graph or the list plus both descriptions. Every form carries the
/// state of every end with the same format and "!" mismatch markers as
/// the port cells, so a broken or degraded uplink stands out. Returns
/// None when no uplink is configured.
pub fn topology(maps: &[SwitchMap], colored: bool, format: TopoFormat) -> Option<String> {
    let links = collect_links(maps);
    if links.is_empty() {
        return None;
    }

    let internal = links.iter().filter(|l| l.peer.is_some()).count();
    let external = links.len() - internal;

    let mut out = String::new();
    out.push_str(&format!(
        "link topology: {internal} internal link(s), {external} external link(s)\n"
    ));

    match format {
        TopoFormat::Ascii => {
            out.push('\n');
            out.push_str(&topo_ascii(maps, colored, &links));
        }
        TopoFormat::List => out.push_str(&topology_list(&links, maps, colored)),
        TopoFormat::Mermaid => {
            out.push('\n');
            out.push_str("```mermaid\n");
            out.push_str(&mermaid_graph(&links, maps));
            out.push_str("```\n");
        }
        TopoFormat::Dot => {
            out.push('\n');
            out.push_str(&dot_graph(&links, maps));
        }
        TopoFormat::All => {
            out.push_str(&topology_list(&links, maps, colored));
            out.push('\n');
            out.push_str("```mermaid\n");
            out.push_str(&mermaid_graph(&links, maps));
            out.push_str("```\n");
            out.push('\n');
            out.push_str(&dot_graph(&links, maps));
        }
    }

    Some(out)
}

/// The plain link list of the link topology section ( the `list`
/// format ): one line per interconnect link, grouped into internal
/// links ( between the switches of the config file ) and external links
/// ( to a device outside the set of switches, marked with a leading
/// `*` ).
fn topology_list(links: &[Link], maps: &[SwitchMap], colored: bool) -> String {
    let internal: Vec<&Link> = links.iter().filter(|l| l.peer.is_some()).collect();
    let external: Vec<&Link> = links.iter().filter(|l| l.peer.is_none()).collect();

    let mut out = String::new();
    if !internal.is_empty() {
        let w_left = internal
            .iter()
            .map(|l| l.a.label().chars().count())
            .max()
            .unwrap();
        let w_right = internal
            .iter()
            .map(|l| l.peer.as_ref().unwrap().label().chars().count())
            .max()
            .unwrap();
        out.push_str("internal links:\n");
        for l in internal {
            let peer = l.peer.as_ref().unwrap();
            let mut line = String::new();
            line.push_str("  ");
            line.push_str(&pad_left(&l.a.label(), w_left));
            line.push_str(" \u{2500}\u{2500} ");
            line.push_str(&pad_left(&peer.label(), w_right));
            line.push_str("  ");
            line.push_str(&endpoint_cell(maps, &l.a, colored));
            line.push(' ');
            line.push_str(&endpoint_cell(maps, peer, colored));
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }

    if !external.is_empty() {
        let w_left = external
            .iter()
            .map(|l| l.a.label().chars().count())
            .max()
            .unwrap();
        let w_right = external
            .iter()
            .map(|l| 1 + l.device.as_ref().unwrap().chars().count())
            .max()
            .unwrap();
        out.push_str("external links:\n");
        for l in external {
            let mut line = String::new();
            line.push_str("  ");
            line.push_str(&pad_left(&l.a.label(), w_left));
            line.push_str(" \u{2500}\u{2500} ");
            line.push_str(&pad_left(
                &format!("*{}", l.device.as_ref().unwrap()),
                w_right,
            ));
            line.push_str("  ");
            line.push_str(&endpoint_cell(maps, &l.a, colored));
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }

    out
}

/// The link topology as an ASCII art map: the Mermaid description
/// rendered by selkie ( box-drawing characters for the nodes, braille
/// dots for the edge routing; pipe friendly, works in every terminal ).
/// When the rendering fails, the plain link list is returned instead.
fn topo_ascii(maps: &[SwitchMap], colored: bool, links: &[Link]) -> String {
    let mermaid = mermaid_graph(links, maps);
    let ascii = match selkie::render_text_ascii(&mermaid) {
        Ok(ascii) => ascii,
        Err(e) => {
            warn!(
                "map: failed to render the link topology map ( {e} ): falling back to the link list"
            );
            return topology_list(links, maps, colored);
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
    use crate::core::stats::{Duplex, Link as LinkState};
    use crate::output::cli::render::ansi;
    use crate::output::cli::render_with;
    use std::collections::BTreeMap;

    fn port(
        port: u8,
        link: Option<LinkState>,
        duplex: Option<Duplex>,
        name: Option<&str>,
    ) -> PortMap {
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

    /// A port with an uplink annotation ( for the link topology tests ).
    fn uplinked(
        port: u8,
        link: Option<LinkState>,
        duplex: Option<Duplex>,
        uplink: Uplink,
    ) -> PortMap {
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
            uplink: Some(uplink),
            allow_down: false,
            unused: false,
        }
    }

    /// A probed switch with the given name / address / up state and the
    /// given ports ( for the link topology tests ).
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

    /// Two switches with one internal and one external link ( the test
    /// fixture of the graph format tests ).
    fn graph_fixture() -> Vec<SwitchMap> {
        vec![
            switch_map(
                "a",
                "10.0.0.1",
                true,
                vec![
                    uplinked(
                        1,
                        Some(LinkState::Speed1Gbps),
                        Some(Duplex::Full),
                        Uplink::Internal {
                            switch: "b".to_string(),
                            port: 2,
                        },
                    ),
                    uplinked(
                        3,
                        Some(LinkState::Speed100Mbps),
                        Some(Duplex::Full),
                        Uplink::External {
                            device: "router".to_string(),
                        },
                    ),
                ],
            ),
            switch_map(
                "b",
                "10.0.0.2",
                true,
                vec![port(
                    2,
                    Some(LinkState::Speed1Gbps),
                    Some(Duplex::Full),
                    None,
                )],
            ),
        ]
    }

    #[test]
    fn test_link_topology_render_internal_and_external() {
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![
                uplinked(
                    1,
                    Some(LinkState::Speed1Gbps),
                    Some(Duplex::Full),
                    Uplink::Internal {
                        switch: "b".to_string(),
                        port: 2,
                    },
                ),
                uplinked(
                    2,
                    Some(LinkState::Speed100Mbps),
                    Some(Duplex::Full),
                    Uplink::External {
                        device: "router".to_string(),
                    },
                ),
            ],
        );
        let b = switch_map(
            "b",
            "10.0.0.2",
            true,
            vec![port(
                2,
                Some(LinkState::Speed1Gbps),
                Some(Duplex::Full),
                None,
            )],
        );

        let out = render_with(
            &[a, b],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );

        // The link topology section is part of the map output, with one
        // line per link and the state of both ends ( same format as the
        // port cells ).
        assert!(
            out.contains("link topology: 1 internal link(s), 1 external link(s)"),
            "{}",
            out
        );
        assert!(out.contains("internal links:"), "{}", out);
        assert!(out.contains("external links:"), "{}", out);
        assert!(out.contains("  a:1 \u{2500}\u{2500} b:2"), "{}", out);
        assert!(out.contains("1G/f"), "{}", out);
        assert!(out.contains("  a:2 \u{2500}\u{2500} *router"), "{}", out);
        assert!(out.contains("100M/f"), "{}", out);
        // The footer explains the external-link marker.
        assert!(out.contains("* : external link"), "{}", out);
    }

    #[test]
    fn test_link_topology_render_no_uplinks() {
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![port(
                1,
                Some(LinkState::Speed1Gbps),
                Some(Duplex::Full),
                None,
            )],
        );
        let out = render_with(
            &[a],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        // No uplink annotations: no link topology section and no
        // external-link line in the footer.
        assert!(!out.contains("link topology:"), "{}", out);
        assert!(!out.contains("* : external link"), "{}", out);
    }

    #[test]
    fn test_link_topology_render_down_peer_is_unknown() {
        // The peer switch is down: its end of the link is "???", and a
        // down end is not marked as a mismatch.
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![uplinked(
                1,
                Some(LinkState::Speed1Gbps),
                Some(Duplex::Full),
                Uplink::Internal {
                    switch: "b".to_string(),
                    port: 2,
                },
            )],
        );
        let mut b = switch_map("b", "10.0.0.2", false, vec![port(2, None, None, None)]);
        b.error = Some("no response".to_string());

        let out = render_with(
            &[a, b],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        assert!(
            out.contains("link topology: 1 internal link(s), 0 external link(s)"),
            "{}",
            out
        );
        // The line carries a:1 ( up ) and b:2 ( unknown ); the "???" end
        // has no "!" marker.
        let line = out
            .lines()
            .find(|l| l.contains("a:1") && l.contains("b:2"))
            .unwrap();
        assert!(line.contains("1G/f"), "{line}");
        assert!(line.contains("???"), "{line}");
        assert!(!line.contains('!'), "{line}");
    }

    #[test]
    fn test_link_topology_render_mismatch_marker() {
        // A link end that deviates from its expectation is prefixed with
        // "!" ( like in the port cells ).
        let mut a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![uplinked(
                1,
                Some(LinkState::Speed100Mbps),
                Some(Duplex::Full),
                Uplink::Internal {
                    switch: "b".to_string(),
                    port: 2,
                },
            )],
        );
        // a:1 expects 1G ( from the config file ) but runs at 100M.
        a.ports[0].expected_speed_mbps = Some(1000.0);
        let b = switch_map(
            "b",
            "10.0.0.2",
            true,
            vec![port(
                2,
                Some(LinkState::Speed1Gbps),
                Some(Duplex::Full),
                None,
            )],
        );

        let out = render_with(
            &[a, b],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        let line = out
            .lines()
            .find(|l| l.contains("a:1") && l.contains("b:2"))
            .unwrap();
        assert!(line.contains("!100M/f"), "{line}");
        assert!(line.contains("1G/f"), "{line}");
    }

    #[test]
    fn test_link_topology_render_colors() {
        // The link states carry the same colors as the port cells ( green
        // for 1G, red for a down link, yellow for 100M ).
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![
                uplinked(
                    1,
                    Some(LinkState::Speed1Gbps),
                    Some(Duplex::Full),
                    Uplink::External {
                        device: "router".to_string(),
                    },
                ),
                uplinked(
                    2,
                    Some(LinkState::Speed100Mbps),
                    Some(Duplex::Full),
                    Uplink::External {
                        device: "nas".to_string(),
                    },
                ),
                uplinked(
                    3,
                    Some(LinkState::None),
                    None,
                    Uplink::External {
                        device: "printer".to_string(),
                    },
                ),
            ],
        );

        let colored = render_with(
            std::slice::from_ref(&a),
            &BTreeMap::new(),
            true,
            TopoFormat::List,
            TopoFormat::List,
        );
        assert!(
            colored.contains(&format!("{}  1G/f  {}", ansi::GREEN, ansi::RESET)),
            "{}",
            colored
        );
        assert!(
            colored.contains(&format!("{} 100M/f {}", ansi::YELLOW, ansi::RESET)),
            "{}",
            colored
        );
        assert!(
            colored.contains(&format!("{}  down  {}", ansi::RED, ansi::RESET)),
            "{}",
            colored
        );

        // The uncolored output carries no ANSI escapes.
        let plain = render_with(
            &[a],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        assert!(!plain.contains('\u{1b}'), "{}", plain);
    }

    #[test]
    fn test_link_topology_external_endpoint_not_marked_down() {
        // An external link end is a device ( no state of its own is
        // probed ); only the local end is shown, and a local end that is
        // down while an expectation is set is marked "!".
        let mut a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![uplinked(
                1,
                Some(LinkState::None),
                None,
                Uplink::External {
                    device: "router".to_string(),
                },
            )],
        );
        a.ports[0].expected_speed_mbps = Some(1000.0);

        let out = render_with(
            &[a],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        let line = out.lines().find(|l| l.contains("*router")).unwrap();
        assert!(line.contains("!down"), "{line}");
    }

    #[test]
    fn test_link_topology_ascii_map() {
        // Three switches: a chain a-b and a-c plus the router and the
        // WLAN AP ( two external links to the same device name ) are all
        // visible in the rendered map, with the label of every link.
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![
                uplinked(
                    1,
                    Some(LinkState::Speed1Gbps),
                    Some(Duplex::Full),
                    Uplink::Internal {
                        switch: "b".to_string(),
                        port: 2,
                    },
                ),
                uplinked(
                    2,
                    Some(LinkState::Speed10Gbps),
                    Some(Duplex::Full),
                    Uplink::Internal {
                        switch: "c".to_string(),
                        port: 1,
                    },
                ),
                uplinked(
                    3,
                    Some(LinkState::Speed1Gbps),
                    Some(Duplex::Full),
                    Uplink::External {
                        device: "router".to_string(),
                    },
                ),
            ],
        );
        let b = switch_map(
            "b",
            "10.0.0.2",
            true,
            vec![
                uplinked(
                    1,
                    Some(LinkState::Speed100Mbps),
                    Some(Duplex::Full),
                    Uplink::External {
                        device: "WLAN AP".to_string(),
                    },
                ),
                uplinked(
                    2,
                    Some(LinkState::Speed1Gbps),
                    Some(Duplex::Full),
                    Uplink::Internal {
                        switch: "a".to_string(),
                        port: 1,
                    },
                ),
            ],
        );
        let c = switch_map(
            "c",
            "10.0.0.3",
            true,
            vec![port(
                1,
                Some(LinkState::Speed10Gbps),
                Some(Duplex::Full),
                None,
            )],
        );

        let out = render_with(
            &[a, b, c],
            &BTreeMap::new(),
            false,
            TopoFormat::Ascii,
            TopoFormat::List,
        );

        // The rendered map: box-drawing characters for the nodes and the
        // label of every link ( state and port numbers ).
        assert!(
            out.contains("link topology: 2 internal link(s), 2 external link(s)"),
            "{}",
            out
        );
        assert!(out.contains("┌"), "{}", out);
        assert!(out.contains("*router"), "{}", out);
        assert!(out.contains("*WLAN AP"), "{}", out);
        assert!(out.contains("1G/f (1↔2)"), "{}", out);
        assert!(out.contains("10G/f (2↔1)"), "{}", out);
        assert!(out.contains("1G/f (3)"), "{}", out);
        assert!(out.contains("100M/f (1)"), "{}", out);
        // The plain link list is not part of the ascii map.
        assert!(!out.contains("internal links:"), "{}", out);
        assert!(!out.contains("external links:"), "{}", out);
    }

    #[test]
    fn test_link_topology_mermaid_rendered_section() {
        let maps = graph_fixture();
        let out = render_with(
            &maps,
            &BTreeMap::new(),
            false,
            TopoFormat::Mermaid,
            TopoFormat::List,
        );
        assert!(out.contains("```mermaid\ngraph LR"), "{}", out);
        assert!(out.contains("```"), "{}", out);
        // The plain link list is not printed in mermaid mode.
        assert!(!out.contains("internal links:"), "{}", out);
        assert!(!out.contains("external links:"), "{}", out);
    }
}
