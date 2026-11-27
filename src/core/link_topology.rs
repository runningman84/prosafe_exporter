//! The link topology of the switch set: the interconnect links derived from
//! the `uplink` annotations of the config file ( between the switches or
//! to a device outside the set, e.g. a router or a WLAN access point ),
//! with the link state of every end, and the graph descriptions of the
//! links ( Mermaid flowchart, Graphviz DOT ). The CLI map and the web
//! page render these links in different forms.

use crate::config::Uplink;
use crate::core::map::{SwitchMap, state_text};
use crate::core::stats::Link as LinkState;
use std::collections::{BTreeMap, BTreeSet};

/// One end of a link of the link topology: a port of a named switch.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Endpoint {
    /// The name of the switch ( the switch name from the config file ).
    pub switch: String,
    /// The port number.
    pub port: u8,
}

impl Endpoint {
    /// The label of the endpoint ( e.g. "switch-1:14" ).
    pub fn label(&self) -> String {
        format!("{}:{}", self.switch, self.port)
    }
}

/// One interconnect link of the link topology, from an `uplink` annotation of
/// the config file: `peer` is Some for an internal link ( between two
/// switches of the config file, with the smaller endpoint on the left )
/// and `device` is Some for an external link ( to a device outside the
/// set of switches, e.g. a router or a WLAN access point ).
#[derive(Debug)]
pub struct Link {
    /// The first endpoint ( on the left of the output ).
    pub a: Endpoint,
    /// The peer endpoint ( internal links only ).
    pub peer: Option<Endpoint>,
    /// The name of the external device ( external links only ).
    pub device: Option<String>,
}

/// Collect the interconnect links from the `uplink` annotations of the
/// config file. A link annotated on both ends is listed only once ( the
/// annotations are validated to agree ); the endpoints of an internal
/// link are sorted so that the output order is stable. The links are
/// sorted by their first endpoint.
pub fn collect_links(maps: &[SwitchMap]) -> Vec<Link> {
    let mut links: Vec<Link> = Vec::new();
    // The internal links seen so far ( as the sorted endpoint pair ).
    let mut seen: BTreeSet<(Endpoint, Endpoint)> = BTreeSet::new();

    for sw in maps {
        let Some(name) = sw.name.as_deref() else {
            continue;
        };
        for p in &sw.ports {
            let Some(uplink) = p.uplink.as_ref() else {
                continue;
            };
            let a = Endpoint {
                switch: name.to_string(),
                port: p.port,
            };
            match uplink {
                Uplink::External { device } => links.push(Link {
                    a,
                    peer: None,
                    device: Some(device.clone()),
                }),
                Uplink::Internal { switch, port } => {
                    let b = Endpoint {
                        switch: switch.clone(),
                        port: *port,
                    };
                    let (first, second) = if a <= b { (a, b) } else { (b, a) };
                    if seen.insert((first.clone(), second.clone())) {
                        links.push(Link {
                            a: first,
                            peer: Some(second),
                            device: None,
                        });
                    }
                }
            }
        }
    }

    links.sort_by(|x, y| x.a.cmp(&y.a));
    links
}

/// The link state of one end of a link of the link topology: the state text ( the
/// same format as the port cells, prefixed with "!" when the state
/// differs from the expectation of the config file, or "???" when the
/// switch or the port is unknown ) and the link ( for the color ).
pub fn endpoint_state(maps: &[SwitchMap], ep: &Endpoint) -> (String, Option<LinkState>) {
    let Some(sw) = maps
        .iter()
        .find(|m| m.name.as_deref() == Some(ep.switch.as_str()))
    else {
        return ("???".to_string(), None);
    };
    let Some(p) = sw.ports.iter().find(|p| p.port == ep.port) else {
        return ("???".to_string(), None);
    };
    let mut text = state_text(p.link, p.duplex);
    if p.is_mismatch(sw.up) {
        text.insert(0, '!');
    }
    (text, p.link)
}

// ---------------------------------------------------------------------------------------------------------------------
// Graph descriptions ( Mermaid, Graphviz DOT )
// ---------------------------------------------------------------------------------------------------------------------

/// One node of the link topology graph ( a switch or an external device ),
/// in the order the graph formats emit them: the switches ( in the
/// order of the maps ) first, then the external devices ( in the order
/// of first appearance of their links ).
#[derive(Debug)]
pub struct GraphNode {
    /// The label of the node ( the switch name, or the name of the
    /// external device with a leading `*` ).
    pub label: String,
    /// True for an external device ( a device outside the switch set ).
    pub external: bool,
}

/// The nodes of the link topology graph: every switch that is an end of at
/// least one link and every external device the links point to.
pub fn graph_nodes(links: &[Link], maps: &[SwitchMap]) -> Vec<GraphNode> {
    let mut nodes: Vec<GraphNode> = Vec::new();
    for sw in maps {
        let Some(name) = sw.name.as_deref() else {
            continue;
        };
        let linked = links
            .iter()
            .any(|l| l.a.switch == name || l.peer.as_ref().is_some_and(|p| p.switch == name));
        if linked {
            nodes.push(GraphNode {
                label: name.to_string(),
                external: false,
            });
        }
    }
    let mut seen_devices: BTreeSet<&str> = BTreeSet::new();
    for l in links {
        if let Some(device) = l.device.as_deref().filter(|d| seen_devices.insert(d)) {
            nodes.push(GraphNode {
                label: format!("*{device}"),
                external: true,
            });
        }
    }
    nodes
}

/// The edge label of a link of the link topology for the graph formats ( the ASCII
/// map, mermaid, dot ): the state of the end(s) ( the same text as the
/// port cells, including the "!" mismatch markers ) and the port
/// number(s), e.g. "1G/f (15↔8)" for an internal link and "100M/f (2)"
/// for an external link. The states of both ends of an internal link
/// are joined with "↔" when they differ.
pub fn link_label(l: &Link, maps: &[SwitchMap]) -> String {
    let (a, _) = endpoint_state(maps, &l.a);
    match &l.peer {
        Some(peer) => {
            let (b, _) = endpoint_state(maps, peer);
            let ports = format!("{}↔{}", l.a.port, peer.port);
            if a == b {
                format!("{a} ({ports})")
            } else {
                format!("{a}↔{b} ({ports})")
            }
        }
        None => format!("{a} ({})", l.a.port),
    }
}

/// The label of the peer end of a link of the link topology for the graph formats:
/// the switch name for an internal link, the name of the external
/// device ( with a leading `*` ) for an external link.
pub fn link_peer_label(l: &Link) -> String {
    match &l.peer {
        Some(peer) => peer.switch.clone(),
        None => format!("*{}", l.device.as_deref().unwrap()),
    }
}

/// Escape a string for a quoted label of a Mermaid graph.
fn mermaid_escape(text: &str) -> String {
    text.replace('"', "&quot;")
}

/// The link topology as a Mermaid flowchart: the switches and external
/// devices ( a leading `*` marks the external devices, which are styled
/// with a dashed border ) and one edge per interconnect link with the
/// label of the link ( see link_label ). The text can be pasted into a
/// Markdown document; GitHub, GitLab and mermaid.live render it as a
/// diagram.
pub fn mermaid_graph(links: &[Link], maps: &[SwitchMap]) -> String {
    let nodes = graph_nodes(links, maps);

    // The node id of every node label ( "sw<i>" for the switches and
    // "ext<i>" for the external devices, numbered separately ).
    let mut id: BTreeMap<&str, String> = BTreeMap::new();
    let mut sw_count = 0;
    let mut ext_count = 0;
    for node in &nodes {
        let node_id = if node.external {
            let node_id = format!("ext{ext_count}");
            ext_count += 1;
            node_id
        } else {
            let node_id = format!("sw{sw_count}");
            sw_count += 1;
            node_id
        };
        id.insert(node.label.as_str(), node_id);
    }

    let mut out = String::from("graph LR\n");
    for node in &nodes {
        let node_id = &id[node.label.as_str()];
        out.push_str(&format!(
            "    {node_id}[\"{}\"]\n",
            mermaid_escape(&node.label)
        ));
    }
    for l in links {
        let peer = link_peer_label(l);
        let (Some(a), Some(b)) = (id.get(l.a.switch.as_str()), id.get(peer.as_str())) else {
            continue; // An end without a node ( cannot happen ).
        };
        let arrow = if l.peer.is_some() { "---" } else { "-->" };
        out.push_str(&format!(
            "    {a} -- \"{}\" {arrow} {b}\n",
            mermaid_escape(&link_label(l, maps))
        ));
    }
    if nodes.iter().any(|n| n.external) {
        let ext_ids: Vec<&str> = nodes
            .iter()
            .filter(|n| n.external)
            .map(|n| id[n.label.as_str()].as_str())
            .collect();
        out.push_str("    classDef ext stroke-dasharray: 5 5;\n");
        out.push_str(&format!("    class {} ext\n", ext_ids.join(",")));
    }
    out
}

/// Escape a string for a quoted string of a Graphviz DOT graph.
fn dot_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The link topology as a Graphviz DOT graph: the switches ( filled boxes )
/// and the external devices ( dashed ellipses, a leading `*` in the
/// name ) and one edge per interconnect link with the label of the
/// link ( see link_label ). Render with
/// `dot -Tsvg prosafe-link-topology.dot -o prosafe-link-topology.svg`.
pub fn dot_graph(links: &[Link], maps: &[SwitchMap]) -> String {
    let nodes = graph_nodes(links, maps);

    let mut out = String::new();
    out.push_str("// prosafe link topology ( generated by prosafe_exporter --map )\n");
    out.push_str(
        "// Render with: dot -Tsvg prosafe-link-topology.dot -o prosafe-link-topology.svg\n",
    );
    out.push_str("graph prosafe_link_topology {\n");
    out.push_str("    rankdir=LR;\n");
    out.push_str(
        "    node [shape=box, style=\"rounded,filled\", fillcolor=\"#f7f7f7\", fontname=\"DejaVu Sans\"];\n",
    );
    for node in nodes.iter().filter(|n| !n.external) {
        out.push_str(&format!("    \"{}\";\n", dot_escape(&node.label)));
    }
    if nodes.iter().any(|n| n.external) {
        out.push_str(
            "    node [shape=ellipse, style=\"rounded,dashed\", fillcolor=\"#ffffff\"];\n",
        );
        for node in nodes.iter().filter(|n| n.external) {
            out.push_str(&format!("    \"{}\";\n", dot_escape(&node.label)));
        }
    }
    for l in links {
        let label = dot_escape(&link_label(l, maps));
        out.push_str(&format!(
            "    \"{}\" -- \"{}\" [label=\"{label}\"];\n",
            dot_escape(&l.a.switch),
            dot_escape(&link_peer_label(l))
        ));
    }
    out.push_str("}\n");
    out
}

// ---------------------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Uplink;
    use crate::core::map::PortMap;
    use crate::core::stats::{Duplex, Link as LinkState};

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

    #[test]
    fn test_link_topology_collect_links() {
        // Internal link annotated on both ends ( listed once, smaller
        // endpoint on the left ), an internal link annotated on one end
        // only, and two external links.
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
                    3,
                    Some(LinkState::Speed1Gbps),
                    Some(Duplex::Full),
                    Uplink::Internal {
                        switch: "c".to_string(),
                        port: 1,
                    },
                ),
            ],
        );
        let b = switch_map(
            "b",
            "10.0.0.2",
            true,
            vec![uplinked(
                2,
                Some(LinkState::Speed1Gbps),
                Some(Duplex::Full),
                Uplink::Internal {
                    switch: "a".to_string(),
                    port: 1,
                },
            )],
        );
        let c = switch_map(
            "c",
            "10.0.0.3",
            true,
            vec![
                // Not annotated: the link from a:3 is still collected.
                port(1, Some(LinkState::Speed1Gbps), Some(Duplex::Full), None),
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

        let links = collect_links(&[a, b, c]);
        assert_eq!(links.len(), 3, "{links:?}");

        // Sorted by the first endpoint; the a<->b link is listed once
        // with the smaller endpoint ( a:1 ) on the left.
        let first = &links[0];
        assert_eq!(first.a.label(), "a:1");
        assert_eq!(
            first.peer.as_ref().map(|e| e.label()),
            Some("b:2".to_string())
        );
        assert!(first.device.is_none());

        let second = &links[1];
        assert_eq!(second.a.label(), "a:3");
        assert_eq!(
            second.peer.as_ref().map(|e| e.label()),
            Some("c:1".to_string())
        );

        let third = &links[2];
        assert_eq!(third.a.label(), "c:2");
        assert!(third.peer.is_none());
        assert_eq!(third.device.as_deref(), Some("router"));
    }

    /// Two switches ( a internal link a:1<->b:2 ) plus an external
    /// router ( a:3 ).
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
    fn test_link_topology_mermaid_graph() {
        let maps = graph_fixture();
        let links = collect_links(&maps);
        let mermaid = mermaid_graph(&links, &maps);
        let expected = "graph LR\n    sw0[\"a\"]\n    sw1[\"b\"]\n    ext0[\"*router\"]\n    sw0 -- \"1G/f (1↔2)\" --- sw1\n    sw0 -- \"100M/f (3)\" --> ext0\n    classDef ext stroke-dasharray: 5 5;\n    class ext0 ext\n";
        assert_eq!(mermaid, expected);
    }

    #[test]
    fn test_link_topology_dot_graph() {
        let maps = graph_fixture();
        let links = collect_links(&maps);
        let dot = dot_graph(&links, &maps);
        assert!(dot.contains("graph prosafe_link_topology {"), "{}", dot);
        assert!(dot.contains("\"a\";"), "{}", dot);
        assert!(dot.contains("\"b\";"), "{}", dot);
        assert!(dot.contains("\"*router\";"), "{}", dot);
        assert!(
            dot.contains("\"a\" -- \"b\" [label=\"1G/f (1↔2)\"]"),
            "{}",
            dot
        );
        assert!(
            dot.contains("\"a\" -- \"*router\" [label=\"100M/f (3)\"]"),
            "{}",
            dot
        );
        assert!(
            dot.contains("dot -Tsvg prosafe-link-topology.dot"),
            "{}",
            dot
        );
        assert!(dot.ends_with("}\n"), "{}", dot);
    }

    #[test]
    fn test_link_topology_graph_mismatch_label() {
        // a:1 expects 1G but runs at 100M ( "!" marker ) and the ends
        // differ: the label carries both states.
        let mut maps = graph_fixture();
        maps[0].ports[0].link = Some(LinkState::Speed100Mbps);
        maps[0].ports[0].expected_speed_mbps = Some(1000.0);
        let links = collect_links(&maps);
        let mermaid = mermaid_graph(&links, &maps);
        assert!(
            mermaid.contains("sw0 -- \"!100M/f↔1G/f (1↔2)\" --- sw1"),
            "{}",
            mermaid
        );
        let dot = dot_graph(&links, &maps);
        assert!(dot.contains("[label=\"!100M/f↔1G/f (1↔2)\"]"), "{}", dot);
    }

    #[test]
    fn test_link_topology_graph_escapes_quotes() {
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![uplinked(
                1,
                Some(LinkState::Speed1Gbps),
                Some(Duplex::Full),
                Uplink::External {
                    device: "ro\"uter".to_string(),
                },
            )],
        );
        let links = collect_links(std::slice::from_ref(&a));
        let mermaid = mermaid_graph(&links, std::slice::from_ref(&a));
        assert!(mermaid.contains("ext0[\"*ro&quot;uter\"]"), "{}", mermaid);
        let dot = dot_graph(&links, &[a]);
        assert!(dot.contains("\"*ro\\\"uter\";"), "{}", dot);
    }
}
