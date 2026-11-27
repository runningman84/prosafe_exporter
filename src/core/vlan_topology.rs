//! The VLAN topology of the switch set: which ports ( and the end
//! devices they carry ) are in which VLAN, on every switch, plus the
//! connectivity of every VLAN across the link topology ( the uplinks
//! that carry the VLAN ).
//!
//! The data is the VLAN configuration probed per switch ( the PVID and
//! the tagged / untagged membership of every port, see `core::map` ),
//! grouped per VLAN. An uplink carries a VLAN when both of its ends are
//! member ports of the VLAN; a VLAN is connected when all of its member
//! ports and external devices form one segment over the uplinks that
//! carry the VLAN.
//!
//! The graph descriptions ( Mermaid flowchart, Graphviz DOT ) show
//! every VLAN as a node with one edge to each member port ( labeled with
//! the membership state "U" untagged / "T" tagged ), the member ports
//! grouped into the switches ( Mermaid subgraphs, DOT clusters ) and the
//! external devices of an uplink port as a leaf node ( a leading `*`
//! marks the external devices, which are styled with a dashed border ).

use crate::config::Uplink;
use crate::core::link_topology::{Link, collect_links};
use crate::core::map::{SwitchMap, port_vlans, state_text};
use crate::core::stats::{Duplex, Link as LinkState};
use std::collections::{BTreeMap, BTreeSet};

/// One member port of a VLAN: a port of a named switch that is an
/// untagged or tagged member of the VLAN.
#[derive(Debug, Clone)]
pub struct VlanSite {
    /// The name of the switch ( the switch name from the config file ).
    pub switch: String,
    /// The port number.
    pub port: u8,
    /// The name of the port ( the end device of the port ) from the
    /// config file ( if any ).
    pub name: Option<String>,
    /// True when the port is an untagged member of the VLAN ( the "U"
    /// state; the untagged frames of the port, i.e. the end devices of
    /// the port, are in the VLAN ). False for a tagged member ( the "T"
    /// state; a trunk or uplink that carries the VLAN ).
    pub untagged: bool,
    /// True when the VLAN is the PVID of the port.
    pub pvid: bool,
    /// The link state of the port ( None: unknown, e.g. the switch is
    /// down or did not report the port ).
    pub link: Option<LinkState>,
    /// The duplex mode of the port ( only when the link is up ).
    pub duplex: Option<Duplex>,
    /// The uplink annotation of the port from the config file ( if any ).
    pub uplink: Option<Uplink>,
}

impl VlanSite {
    /// The label of the member port ( e.g. "switch-1:14" ).
    pub fn endpoint(&self) -> String {
        format!("{}:{}", self.switch, self.port)
    }

    /// The membership state of the port in the VLAN ( "U" untagged, "T"
    /// tagged; the cell state of the Netgear UI ).
    pub fn mode(&self) -> &'static str {
        if self.untagged { "U" } else { "T" }
    }

    /// The link state of the port ( the same format as the port cells
    /// of the map: speed + duplex, "down" for a down link, "???" when
    /// the state is unknown ).
    pub fn state_text(&self) -> String {
        state_text(self.link, self.duplex)
    }
}

/// The VLAN topology of one VLAN: every member port of the VLAN ( on
/// every switch of the switch set ) and the connected segments the
/// member ports form over the uplinks that carry the VLAN.
#[derive(Debug, Clone)]
pub struct Vlan {
    /// The VLAN ID.
    pub vlan: u16,
    /// The human readable name of the VLAN from the config file ( the
    /// [vlans] section; if any ).
    pub name: Option<String>,
    /// The member ports, in switch order ( the order of the maps ) and
    /// port number order.
    pub sites: Vec<VlanSite>,
    /// The connected segments of the VLAN: the switches and external
    /// devices ( with a leading `*` ) the member ports belong to,
    /// grouped over the uplinks that carry the VLAN ( an uplink carries
    /// the VLAN when both of its ends are member ports of it ). One
    /// element per segment ( the switch names in the order of the maps,
    /// then the external devices in name order ); a single segment
    /// means the VLAN is connected.
    pub segments: Vec<Vec<String>>,
}

impl Vlan {
    /// True when the VLAN is connected ( all member ports and external
    /// devices form one segment over the uplinks that carry the VLAN ).
    pub fn connected(&self) -> bool {
        self.segments.len() == 1
    }

    /// The label of the VLAN ( "VLAN 100"; "VLAN 100 (VoIP)" when the
    /// VLAN is named in the config file ).
    pub fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("VLAN {} ({})", self.vlan, name),
            None => format!("VLAN {}", self.vlan),
        }
    }
}

/// The VLAN topology of the switch set: one view per VLAN that is a
/// member of at least one port of at least one named switch ( sorted by
/// VLAN ID ), with the member ports and the connected segments. The
/// names of the VLANs ( the [vlans] section of the config file ) are
/// taken from `vlan_names`.
pub fn collect(maps: &[SwitchMap], vlan_names: &BTreeMap<u16, String>) -> Vec<Vlan> {
    let links = collect_links(maps);

    // The member ports of every VLAN, in the order of the switches ( and
    // the ports within a switch, which are in port number order ).
    let mut by_vlan: BTreeMap<u16, Vec<VlanSite>> = BTreeMap::new();
    for sw in maps {
        let Some(name) = sw.name.as_deref() else {
            continue;
        };
        if sw.vlan.is_none() {
            continue;
        }
        for p in &sw.ports {
            let v = port_vlans(&sw.vlan, p.port);
            for id in v.untagged.iter().chain(v.tagged.iter()) {
                by_vlan.entry(*id).or_default().push(VlanSite {
                    switch: name.to_string(),
                    port: p.port,
                    name: p.name.clone(),
                    untagged: v.untagged.contains(id),
                    pvid: v.pvid == Some(*id),
                    link: p.link,
                    duplex: p.duplex,
                    uplink: p.uplink.clone(),
                });
            }
        }
    }

    by_vlan
        .into_iter()
        .map(|(vlan, sites)| Vlan {
            segments: segments(&sites, &links, maps),
            name: vlan_names.get(&vlan).cloned(),
            vlan,
            sites,
        })
        .collect()
}

/// The union-find ( disjoint-set ) of the nodes of a VLAN segment
/// computation: the nodes are named ( switch names, external device
/// names with a leading `*` ), added in the order of first appearance.
struct UnionFind {
    parent: Vec<usize>,
    labels: Vec<String>,
    id: BTreeMap<String, usize>,
}

impl UnionFind {
    fn new() -> Self {
        Self {
            parent: Vec::new(),
            labels: Vec::new(),
            id: BTreeMap::new(),
        }
    }

    /// The index of the node named `name` ( added on first use ).
    fn node(&mut self, name: &str) -> usize {
        if let Some(&i) = self.id.get(name) {
            return i;
        }
        let i = self.labels.len();
        self.labels.push(name.to_string());
        self.parent.push(i);
        self.id.insert(name.to_string(), i);
        i
    }

    /// The root of the set of `x` ( with path compression ).
    fn find(&mut self, mut x: usize) -> usize {
        let mut root = x;
        while self.parent[root] != root {
            root = self.parent[root];
        }
        while self.parent[x] != root {
            let next = self.parent[x];
            self.parent[x] = root;
            x = next;
        }
        root
    }

    /// Join the sets of `a` and `b`.
    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.parent[ra] = rb;
        }
    }
}

/// The connected segments of a VLAN ( see `Vlan.segments` ): the
/// switches and external devices of the member ports are joined over the
/// uplinks of the link topology that carry the VLAN ( an uplink carries
/// the VLAN when both of its ends are member ports of it ). The segments
/// are returned in the order of first appearance of their first node;
/// within a segment the switch names come first ( in the order of the
/// maps ) and the external devices behind ( in name order ).
fn segments(sites: &[VlanSite], links: &[Link], maps: &[SwitchMap]) -> Vec<Vec<String>> {
    // The member ports of the VLAN as ( switch, port ) pairs.
    let members: BTreeSet<(String, u8)> =
        sites.iter().map(|s| (s.switch.clone(), s.port)).collect();

    // The nodes: the switches of the member ports ( in the order of the
    // maps ) and the external devices of the uplink ports ( in the order
    // of first appearance ).
    let mut uf = UnionFind::new();

    // One node per member port ( the switch node and, for an uplink
    // port, the external device node, joined to the switch ).
    for s in sites {
        let sw = uf.node(&s.switch);
        if let Some(Uplink::External { device }) = &s.uplink {
            let d = uf.node(&format!("*{device}"));
            uf.union(sw, d);
        }
    }
    // The internal uplinks whose both ends are member ports of the VLAN
    // join the two switches.
    for l in links {
        let Some(peer) = &l.peer else {
            continue;
        };
        if members.contains(&(l.a.switch.clone(), l.a.port))
            && members.contains(&(peer.switch.clone(), peer.port))
        {
            let a = uf.node(&l.a.switch);
            let b = uf.node(&peer.switch);
            uf.union(a, b);
        }
    }

    // Group the nodes into their segments.
    let mut groups: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for i in 0..uf.labels.len() {
        let root = uf.find(i);
        groups.entry(root).or_default().push(uf.labels[i].clone());
    }
    let mut ordered = groups.into_values().collect::<Vec<_>>();

    // The order of the switch names ( the order of the maps ).
    let switch_order: BTreeSet<&str> = maps.iter().filter_map(|m| m.name.as_deref()).collect();
    for names in &mut ordered {
        // The switch names ( already in the order of the maps, which is
        // the order the nodes were created in ) and the external devices
        // ( in name order ) behind them.
        let (switches, mut devices): (Vec<String>, Vec<String>) = names
            .drain(..)
            .partition(|n| switch_order.contains(n.as_str()));
        devices.sort();
        names.extend(switches);
        names.extend(devices);
    }
    ordered
}

// ---------------------------------------------------------------------------------------------------------------------
// Graph descriptions ( Mermaid, Graphviz DOT )
// ---------------------------------------------------------------------------------------------------------------------

/// The switches ( in the order of first appearance of their member
/// ports ) and the external devices ( in the order of first appearance )
/// of the VLAN topology, plus the name of every member port ( switch,
/// port, port name ).
/// The nodes of a topology graph ( see `graph_nodes` ): the switch
/// names, the external device names and the port names ( switch, port,
/// port name ).
type GraphNodes = (
    Vec<String>,
    Vec<String>,
    BTreeMap<String, BTreeMap<u8, Option<String>>>,
);

fn graph_nodes(vlans: &[Vlan]) -> GraphNodes {
    let mut switches: Vec<String> = Vec::new();
    let mut devices: Vec<String> = Vec::new();
    let mut port_names: BTreeMap<String, BTreeMap<u8, Option<String>>> = BTreeMap::new();
    for v in vlans {
        for s in &v.sites {
            if !switches.iter().any(|n| n == &s.switch) {
                switches.push(s.switch.clone());
            }
            if let Some(Uplink::External { device }) = &s.uplink
                && !devices.iter().any(|n| n == device)
            {
                devices.push(device.clone());
            }
            port_names
                .entry(s.switch.clone())
                .or_default()
                .entry(s.port)
                .or_insert_with(|| s.name.clone());
        }
    }
    (switches, devices, port_names)
}

/// The label of a member port of the graph formats: the port number,
/// with the name of the port ( the end device ) when it is set.
fn port_label(port: u8, name: Option<&str>) -> String {
    match name {
        Some(name) => format!("{port}: {name}"),
        None => port.to_string(),
    }
}

/// Escape a string for a quoted label of a Mermaid graph.
fn mermaid_escape(text: &str) -> String {
    text.replace('"', "&quot;")
}

/// The VLAN topology as a Mermaid flowchart: one subgraph per switch (
/// the member ports of the switch, in port number order ), one node per
/// VLAN and one edge per member port ( labeled with the membership state
/// "U" untagged / "T" tagged ), and the external devices of an uplink
/// port as a leaf node ( a leading `*` marks the external devices, which
/// are styled with a dashed border ). The text can be pasted into a
/// Markdown document; GitHub, GitLab and mermaid.live render it as a
/// diagram.
pub fn mermaid_graph(vlans: &[Vlan]) -> String {
    let (switches, devices, port_names) = graph_nodes(vlans);
    let sw_idx: BTreeMap<&str, usize> = switches
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();
    let d_idx: BTreeMap<&str, usize> = devices
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();

    let mut out = String::from("graph LR\n");
    for (si, name) in switches.iter().enumerate() {
        out.push_str(&format!(
            "    subgraph s{si}[\"{}\"]\n",
            mermaid_escape(name)
        ));
        if let Some(ports) = port_names.get(name) {
            for port in ports.keys() {
                let label = port_label(*port, ports.get(port).and_then(|n| n.as_deref()));
                out.push_str(&format!(
                    "        s{si}_{port}[\"{}\"]\n",
                    mermaid_escape(&label)
                ));
            }
        }
        out.push_str("    end\n");
    }
    for v in vlans {
        out.push_str(&format!(
            "    v{}[\"{}\"]\n",
            v.vlan,
            mermaid_escape(&v.label())
        ));
    }
    for (di, device) in devices.iter().enumerate() {
        out.push_str(&format!("    d{di}[\"*{}\"]\n", mermaid_escape(device)));
    }
    let mut device_edges: BTreeSet<(usize, u8, usize)> = BTreeSet::new();
    for v in vlans {
        for s in &v.sites {
            let si = sw_idx[s.switch.as_str()];
            out.push_str(&format!(
                "    v{} -- \"{}\" --- s{si}_{}\n",
                v.vlan,
                s.mode(),
                s.port
            ));
            if let Some(Uplink::External { device }) = &s.uplink {
                let di = d_idx[device.as_str()];
                if device_edges.insert((si, s.port, di)) {
                    out.push_str(&format!("    s{si}_{} --- d{di}\n", s.port));
                }
            }
        }
    }
    if !devices.is_empty() {
        let ids: Vec<String> = (0..devices.len()).map(|i| format!("d{i}")).collect();
        out.push_str("    classDef ext stroke-dasharray: 5 5;\n");
        out.push_str(&format!("    class {} ext\n", ids.join(",")));
    }
    out
}

/// Escape a string for a quoted string of a Graphviz DOT graph.
fn dot_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The fill color of a VLAN node ( and its edges ): a deterministic
/// member of a fixed palette, chosen by the VLAN ID.
fn vlan_color(vlan: u16) -> &'static str {
    const PALETTE: [&str; 12] = [
        "#e6194b", "#3cb44b", "#4363d8", "#f58231", "#911eb4", "#42d4f4", "#f032e6", "#9a6324",
        "#469990", "#800000", "#f0e442", "#000075",
    ];
    PALETTE[(vlan as usize) % PALETTE.len()]
}

/// The VLAN topology as a Graphviz DOT graph: one cluster per switch
/// ( filled boxes, the member ports of the switch ), one node per VLAN (
/// a filled ellipse in the color of the VLAN ) and the external devices
/// of an uplink port ( dashed ellipses, a leading `*` in the name ), and
/// one edge per member port ( labeled with the membership state, colored
/// like the VLAN node ). Render with
/// `dot -Tsvg prosafe-vlan-topology.dot -o prosafe-vlan-topology.svg`.
pub fn dot_graph(vlans: &[Vlan]) -> String {
    let (switches, devices, port_names) = graph_nodes(vlans);
    let sw_idx: BTreeMap<&str, usize> = switches
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();
    let d_idx: BTreeMap<&str, usize> = devices
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();

    let mut out = String::new();
    out.push_str("// prosafe vlan topology ( generated by prosafe_exporter --map )\n");
    out.push_str(
        "// Render with: dot -Tsvg prosafe-vlan-topology.dot -o prosafe-vlan-topology.svg\n",
    );
    out.push_str("graph prosafe_vlan_topology {\n");
    out.push_str("    rankdir=LR;\n");
    for (si, name) in switches.iter().enumerate() {
        out.push_str(&format!("    subgraph cluster_s{si} {{\n"));
        out.push_str("        style=rounded;\n");
        out.push_str(&format!("        label=\"{}\";\n", dot_escape(name)));
        out.push_str(
            "        node [shape=box, style=\"rounded,filled\", fillcolor=\"#f7f7f7\", fontname=\"DejaVu Sans\"];\n",
        );
        if let Some(ports) = port_names.get(name) {
            for port in ports.keys() {
                let label = dot_escape(&port_label(
                    *port,
                    ports.get(port).and_then(|n| n.as_deref()),
                ));
                out.push_str(&format!("        \"s{si}_{port}\" [label=\"{label}\"];\n"));
            }
        }
        out.push_str("    }\n");
    }
    out.push_str("    node [shape=ellipse, style=\"filled\", fontname=\"DejaVu Sans\"];\n");
    for v in vlans {
        let color = vlan_color(v.vlan);
        out.push_str(&format!(
            "    \"v{}\" [label=\"{}\", fillcolor=\"{color}\", fontcolor=\"#ffffff\"];\n",
            v.vlan,
            dot_escape(&v.label())
        ));
    }
    if !devices.is_empty() {
        out.push_str(
            "    node [shape=ellipse, style=\"rounded,dashed\", fillcolor=\"#ffffff\"];\n",
        );
        for (di, device) in devices.iter().enumerate() {
            out.push_str(&format!(
                "    \"d{di}\" [label=\"*{}\"];\n",
                dot_escape(device)
            ));
        }
    }
    let mut device_edges: BTreeSet<(usize, u8, usize)> = BTreeSet::new();
    for v in vlans {
        let color = vlan_color(v.vlan);
        for s in &v.sites {
            let si = sw_idx[s.switch.as_str()];
            out.push_str(&format!(
                "    \"v{}\" -- \"s{si}_{}\" [label=\"{}\", color=\"{color}\"];\n",
                v.vlan,
                s.port,
                s.mode()
            ));
            if let Some(Uplink::External { device }) = &s.uplink {
                let di = d_idx[device.as_str()];
                if device_edges.insert((si, s.port, di)) {
                    out.push_str(&format!(
                        "    \"s{si}_{}\" -- \"d{di}\" [style=dashed, color=\"#999999\"];\n",
                        s.port
                    ));
                }
            }
        }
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
    use crate::core::map::PortMap;
    use crate::core::stats::{VlanMembership, VlanPvid, VlanStats};

    /// A port with the given link state ( the uplink annotation and the
    /// name can be set on the result, for the topology tests ).
    fn port(port: u8, link: Option<LinkState>, duplex: Option<Duplex>) -> PortMap {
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

    /// The VLAN configuration of switch "a": an 802.1Q advanced engine;
    /// port 1 is an access port of VLAN 1 ( the PVID ), port 2 the
    /// uplink to b ( PVID 1, VLAN 1 untagged, VLAN 100 tagged ) and
    /// port 3 the uplink to the router ( PVID 100, VLAN 100 untagged ).
    fn vlan_a() -> VlanStats {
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
                    member_ports: vec![1, 2],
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

    /// The VLAN configuration of switch "b": port 1 the uplink to a
    /// ( PVID 1, VLAN 1 untagged, VLAN 100 tagged ), port 2 the printer
    /// ( an access port of VLAN 100, the PVID ), port 3 the uplink to c
    /// ( PVID 1, VLAN 1 untagged, VLAN 100 tagged ) and port 4 a spare
    /// access port of VLAN 200 ( the PVID; VLAN 200 is on no uplink ).
    fn vlan_b() -> VlanStats {
        VlanStats {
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
                VlanPvid {
                    port_no: 3,
                    pvid: 1,
                },
                VlanPvid {
                    port_no: 4,
                    pvid: 200,
                },
            ],
            memberships: vec![
                VlanMembership {
                    vlan: 1,
                    member_ports: vec![1, 3],
                    tagged_ports: Vec::new(),
                },
                VlanMembership {
                    vlan: 100,
                    member_ports: vec![1, 2, 3],
                    tagged_ports: vec![1, 3],
                },
                VlanMembership {
                    vlan: 200,
                    member_ports: vec![4],
                    tagged_ports: Vec::new(),
                },
            ],
        }
    }

    /// The VLAN configuration of switch "c": port 1 the uplink to b
    /// ( PVID 1, VLAN 1 untagged, VLAN 100 tagged ).
    fn vlan_c() -> VlanStats {
        VlanStats {
            engine: Some(4),
            pvids: vec![VlanPvid {
                port_no: 1,
                pvid: 1,
            }],
            memberships: vec![
                VlanMembership {
                    vlan: 1,
                    member_ports: vec![1],
                    tagged_ports: Vec::new(),
                },
                VlanMembership {
                    vlan: 100,
                    member_ports: vec![1],
                    tagged_ports: vec![1],
                },
            ],
        }
    }

    /// Three switches in a chain ( a:2 <-> b:1, b:3 <-> c:1 ) plus the
    /// router at a:3; the VLANs above, with VLAN 1 and 100 crossing all
    /// uplinks and VLAN 200 isolated on b:4.
    fn maps_fixture() -> Vec<SwitchMap> {
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![
                {
                    let mut p = port(1, Some(LinkState::Speed1Gbps), Some(Duplex::Full));
                    p.name = Some("PC".to_string());
                    p
                },
                {
                    let mut p = port(2, Some(LinkState::Speed1Gbps), Some(Duplex::Full));
                    p.uplink = Some(Uplink::Internal {
                        switch: "b".to_string(),
                        port: 1,
                    });
                    p
                },
                {
                    let mut p = port(3, Some(LinkState::Speed100Mbps), Some(Duplex::Full));
                    p.uplink = Some(Uplink::External {
                        device: "router".to_string(),
                    });
                    p
                },
            ],
            Some(vlan_a()),
        );
        let b = switch_map(
            "b",
            "10.0.0.2",
            true,
            vec![
                {
                    let mut p = port(1, Some(LinkState::Speed1Gbps), Some(Duplex::Full));
                    p.uplink = Some(Uplink::Internal {
                        switch: "a".to_string(),
                        port: 2,
                    });
                    p
                },
                {
                    let mut p = port(2, Some(LinkState::Speed1Gbps), Some(Duplex::Full));
                    p.name = Some("printer".to_string());
                    p
                },
                {
                    let mut p = port(3, Some(LinkState::Speed1Gbps), Some(Duplex::Full));
                    p.uplink = Some(Uplink::Internal {
                        switch: "c".to_string(),
                        port: 1,
                    });
                    p
                },
                port(4, Some(LinkState::Speed100Mbps), Some(Duplex::Full)),
            ],
            Some(vlan_b()),
        );
        let c = switch_map(
            "c",
            "10.0.0.3",
            true,
            vec![{
                let mut p = port(1, Some(LinkState::Speed1Gbps), Some(Duplex::Full));
                p.uplink = Some(Uplink::Internal {
                    switch: "b".to_string(),
                    port: 3,
                });
                p
            }],
            Some(vlan_c()),
        );
        vec![a, b, c]
    }

    #[test]
    fn test_vlan_collect_sites() {
        let vlans = collect(&maps_fixture(), &BTreeMap::new());
        let ids: Vec<u16> = vlans.iter().map(|v| v.vlan).collect();
        // Sorted by VLAN ID; every VLAN that is a member of at least one
        // port appears once.
        assert_eq!(ids, vec![1, 100, 200], "{ids:?}");

        // VLAN 1: a:1 ( access, PVID ), a:2 ( uplink, PVID ), b:1
        // ( uplink, PVID ), b:3 ( uplink, PVID ) and c:1 ( uplink,
        // PVID ).
        let v1 = &vlans[0];
        assert_eq!(
            v1.sites.iter().map(|s| s.endpoint()).collect::<Vec<_>>(),
            vec!["a:1", "a:2", "b:1", "b:3", "c:1"]
        );
        let a1 = &v1.sites[0];
        assert!(a1.untagged);
        assert!(a1.pvid);
        assert_eq!(a1.name.as_deref(), Some("PC"));
        assert_eq!(a1.state_text(), "1G/f");

        // VLAN 100: a:2 ( tagged uplink ), a:3 ( the untagged PVID of
        // the router uplink ), b:1 ( tagged uplink ), b:2 ( the access
        // port of the printer, PVID ), b:3 ( tagged uplink ) and c:1
        // ( tagged uplink ).
        let v100 = &vlans[1];
        assert_eq!(
            v100.sites
                .iter()
                .map(|s| (s.endpoint(), s.mode(), s.pvid))
                .collect::<Vec<_>>(),
            vec![
                ("a:2".to_string(), "T", false),
                ("a:3".to_string(), "U", true),
                ("b:1".to_string(), "T", false),
                ("b:2".to_string(), "U", true),
                ("b:3".to_string(), "T", false),
                ("c:1".to_string(), "T", false),
            ]
        );
        // The router uplink a:3 is an uplink port.
        let a3 = &v100.sites[1];
        assert!(matches!(a3.uplink, Some(Uplink::External { .. })));
        assert_eq!(a3.state_text(), "100M/f");

        // VLAN 200: only b:4 ( untagged, the PVID ).
        let v200 = &vlans[2];
        assert_eq!(v200.sites.len(), 1);
        assert_eq!(v200.sites[0].endpoint(), "b:4");
        assert!(v200.sites[0].untagged);
        assert!(v200.sites[0].pvid);
        assert!(v200.sites[0].uplink.is_none());
    }

    #[test]
    fn test_vlan_collect_segments() {
        let vlans = collect(&maps_fixture(), &BTreeMap::new());

        // VLAN 1: a, b and c are one segment ( both ends of the uplinks
        // are members ).
        let v1 = &vlans[0];
        assert_eq!(v1.segments, vec![vec!["a", "b", "c"]]);
        assert!(v1.connected());

        // VLAN 100: a, b, c and the router ( the external device of the
        // uplink a:3, which is a member of the VLAN ) are one segment.
        let v100 = &vlans[1];
        assert_eq!(v100.segments, vec![vec!["a", "b", "c", "*router"]]);
        assert!(v100.connected());

        // VLAN 200: only b:4 ( no uplink carries the VLAN ) : one
        // trivial segment.
        let v200 = &vlans[2];
        assert_eq!(v200.segments, vec![vec!["b"]]);
        assert!(v200.connected());
    }

    #[test]
    fn test_vlan_segments_disconnected() {
        // Drop the VLAN 100 memberships of b ( keep VLAN 1 and 200 ):
        // the uplinks a:2<->b:1 and b:3<->c:1 no longer carry VLAN 100,
        // so the member ports of a ( a:2, a:3 ) and of c ( c:1 ) form
        // separate segments.
        let mut maps = maps_fixture();
        maps[1].vlan.as_mut().unwrap().memberships = vec![
            VlanMembership {
                vlan: 1,
                member_ports: vec![1, 3],
                tagged_ports: Vec::new(),
            },
            VlanMembership {
                vlan: 200,
                member_ports: vec![4],
                tagged_ports: Vec::new(),
            },
        ];
        let vlans = collect(&maps, &BTreeMap::new());
        let v100 = vlans.iter().find(|v| v.vlan == 100).unwrap();
        assert_eq!(
            v100.sites.iter().map(|s| s.endpoint()).collect::<Vec<_>>(),
            vec!["a:2", "a:3", "c:1"],
            "{:?}",
            v100.sites
        );
        // The router stays with a ( its uplink port a:3 is a member ).
        assert_eq!(
            v100.segments,
            vec![
                vec!["a".to_string(), "*router".to_string()],
                vec!["c".to_string()]
            ],
            "{:?}",
            v100.segments
        );
        assert!(!v100.connected());
    }

    #[test]
    fn test_vlan_segments_unmembered_uplink_end() {
        // Drop the VLAN 1 membership of b ( keep VLAN 100 and 200 ):
        // the uplinks a:2<->b:1 and b:3<->c:1 no longer carry VLAN 1
        // ( one end is not a member ), so a ( a:1, a:2 ) and c ( c:1 )
        // are separate segments.
        let mut maps = maps_fixture();
        maps[1].vlan.as_mut().unwrap().memberships = vec![
            VlanMembership {
                vlan: 100,
                member_ports: vec![1, 2, 3],
                tagged_ports: vec![1, 3],
            },
            VlanMembership {
                vlan: 200,
                member_ports: vec![4],
                tagged_ports: Vec::new(),
            },
        ];
        let vlans = collect(&maps, &BTreeMap::new());
        let v1 = vlans.iter().find(|v| v.vlan == 1).unwrap();
        assert_eq!(
            v1.sites.iter().map(|s| s.endpoint()).collect::<Vec<_>>(),
            vec!["a:1", "a:2", "c:1"],
            "{:?}",
            v1.sites
        );
        assert_eq!(
            v1.segments,
            vec![vec!["a".to_string()], vec!["c".to_string()]],
            "{:?}",
            v1.segments
        );
        assert!(!v1.connected());
    }

    #[test]
    fn test_vlan_collect_skips_unnamed_switches() {
        // A switch without a name is not placed in the VLAN topology
        // ( its member ports are unknown to the uplink annotations ):
        // VLAN 100 loses c:1, VLAN 1 loses c:1, and the b:3<->c:1
        // uplink no longer carries either VLAN.
        let mut maps = maps_fixture();
        maps[2].name = None;
        let vlans = collect(&maps, &BTreeMap::new());
        let v1 = vlans.iter().find(|v| v.vlan == 1).unwrap();
        assert_eq!(
            v1.sites.iter().map(|s| s.endpoint()).collect::<Vec<_>>(),
            vec!["a:1", "a:2", "b:1", "b:3"],
            "{:?}",
            v1.sites
        );
        assert_eq!(v1.segments, vec![vec!["a", "b"]]);
        let v100 = vlans.iter().find(|v| v.vlan == 100).unwrap();
        assert_eq!(
            v100.sites.iter().map(|s| s.endpoint()).collect::<Vec<_>>(),
            vec!["a:2", "a:3", "b:1", "b:2", "b:3"],
            "{:?}",
            v100.sites
        );
        assert_eq!(v100.segments, vec![vec!["a", "b", "*router"]]);
    }

    #[test]
    fn test_vlan_collect_skips_vlanless_switches() {
        // A switch without VLAN data ( down, probe disabled or failed )
        // contributes no member ports and no segments.
        let mut maps = maps_fixture();
        maps[2].vlan = None;
        maps[2].up = false;
        let vlans = collect(&maps, &BTreeMap::new());
        let v1 = vlans.iter().find(|v| v.vlan == 1).unwrap();
        assert!(
            !v1.sites
                .iter()
                .any(|s| s.port == 1 && s.switch != "a" && s.switch != "b"),
            "{:?}",
            v1.sites
        );
        assert_eq!(v1.segments, vec![vec!["a", "b"]]);
    }

    #[test]
    fn test_vlan_mermaid_graph() {
        let vlans = collect(&maps_fixture(), &BTreeMap::new());
        let mermaid = mermaid_graph(&vlans);
        // The switches are subgraphs with the member ports of the
        // switch ( in port number order, the port name as the label ).
        assert!(mermaid.contains("subgraph s0[\"a\"]"), "{}", mermaid);
        assert!(mermaid.contains("s0_1[\"1: PC\"]"), "{}", mermaid);
        assert!(mermaid.contains("s0_2[\"2\"]"), "{}", mermaid);
        assert!(mermaid.contains("s0_3[\"3\"]"), "{}", mermaid);
        assert!(mermaid.contains("s1_2[\"2: printer\"]"), "{}", mermaid);
        assert!(mermaid.contains("subgraph s2[\"c\"]"), "{}", mermaid);
        // One node per VLAN and one edge per member port, labeled with
        // the membership state.
        assert!(mermaid.contains("v1[\"VLAN 1\"]"), "{}", mermaid);
        assert!(mermaid.contains("v100[\"VLAN 100\"]"), "{}", mermaid);
        assert!(mermaid.contains("v200[\"VLAN 200\"]"), "{}", mermaid);
        assert!(mermaid.contains("v1 -- \"U\" --- s0_1"), "{}", mermaid);
        assert!(mermaid.contains("v100 -- \"T\" --- s0_2"), "{}", mermaid);
        assert!(mermaid.contains("v100 -- \"U\" --- s0_3"), "{}", mermaid);
        assert!(mermaid.contains("v100 -- \"U\" --- s1_2"), "{}", mermaid);
        // The external device of the uplink a:3 is a leaf node ( with a
        // leading "*" and the dashed style ) attached to the port.
        assert!(mermaid.contains("d0[\"*router\"]"), "{}", mermaid);
        assert!(mermaid.contains("s0_3 --- d0"), "{}", mermaid);
        assert!(
            mermaid.contains("classDef ext stroke-dasharray: 5 5;"),
            "{}",
            mermaid
        );
        assert!(mermaid.contains("class d0 ext"), "{}", mermaid);
        // The port-device edge is emitted only once ( the port is a
        // member of several VLANs ).
        assert_eq!(mermaid.matches("s0_3 --- d0").count(), 1, "{}", mermaid);
    }

    #[test]
    fn test_vlan_dot_graph() {
        let vlans = collect(&maps_fixture(), &BTreeMap::new());
        let dot = dot_graph(&vlans);
        assert!(dot.contains("graph prosafe_vlan_topology {"), "{}", dot);
        assert!(dot.contains("subgraph cluster_s0 {"), "{}", dot);
        assert!(dot.contains("label=\"a\";"), "{}", dot);
        assert!(dot.contains(r#""s0_1" [label="1: PC"];"#), "{}", dot);
        // The VLAN nodes are filled ellipses in the color of the VLAN.
        let color_1 = vlan_color(1);
        let color_100 = vlan_color(100);
        assert!(dot.contains(r#"label="VLAN 1""#), "{}", dot);
        assert!(dot.contains(&format!("fillcolor=\"{color_1}\"")), "{}", dot);
        assert!(dot.contains(r#"label="VLAN 100""#), "{}", dot);
        assert!(
            dot.contains(&format!("fillcolor=\"{color_100}\"")),
            "{}",
            dot
        );
        // The edges are labeled with the membership state and colored
        // like the VLAN.
        assert!(
            dot.contains(&format!(
                r#""v1" -- "s0_1" [label="U", color="{color_1}"];"#
            )),
            "{}",
            dot
        );
        assert!(
            dot.contains(&format!(
                r#""v100" -- "s0_2" [label="T", color="{color_100}"];"#
            )),
            "{}",
            dot
        );
        // The external device is a dashed ellipse attached to the port.
        assert!(dot.contains(r#""d0" [label="*router"];"#), "{}", dot);
        assert!(
            dot.contains(r##""s0_3" -- "d0" [style=dashed, color="#999999"];"##),
            "{}",
            dot
        );
        assert!(
            dot.contains("dot -Tsvg prosafe-vlan-topology.dot"),
            "{}",
            dot
        );
        assert!(dot.ends_with("}\n"), "{}", dot);
    }

    #[test]
    fn test_vlan_graph_escapes_quotes() {
        let maps = vec![switch_map(
            "a\"b",
            "10.0.0.1",
            true,
            vec![port(1, Some(LinkState::Speed1Gbps), Some(Duplex::Full))],
            Some(VlanStats {
                engine: Some(4),
                pvids: Vec::new(),
                memberships: vec![VlanMembership {
                    vlan: 7,
                    member_ports: vec![1],
                    tagged_ports: Vec::new(),
                }],
            }),
        )];
        let vlans = collect(&maps, &BTreeMap::new());
        assert_eq!(vlans.len(), 1);
        let mermaid = mermaid_graph(&vlans);
        assert!(mermaid.contains("subgraph s0[\"a&quot;b\"]"), "{}", mermaid);
        let dot = dot_graph(&vlans);
        assert!(dot.contains("subgraph cluster_s0 {"), "{}", dot);
        assert!(dot.contains(r#"label="a\"b";"#), "{}", dot);
    }

    #[test]
    fn test_vlan_named_labels() {
        let mut names = BTreeMap::new();
        names.insert(100u16, "VoIP".to_string());
        names.insert(200u16, "cameras".to_string());
        let vlans = collect(&maps_fixture(), &names);

        // The name comes from the [vlans] section of the config file.
        let v1 = vlans.iter().find(|v| v.vlan == 1).unwrap();
        assert_eq!(v1.name, None);
        assert_eq!(v1.label(), "VLAN 1");
        let v100 = vlans.iter().find(|v| v.vlan == 100).unwrap();
        assert_eq!(v100.name.as_deref(), Some("VoIP"));
        assert_eq!(v100.label(), "VLAN 100 (VoIP)");

        // The graph formats use the label of the VLAN.
        let mermaid = mermaid_graph(&vlans);
        assert!(mermaid.contains("v1[\"VLAN 1\"]"), "{}", mermaid);
        assert!(mermaid.contains("v100[\"VLAN 100 (VoIP)\"]"), "{}", mermaid);
        assert!(
            mermaid.contains("v200[\"VLAN 200 (cameras)\"]"),
            "{}",
            mermaid
        );
        let dot = dot_graph(&vlans);
        assert!(dot.contains(r#"label="VLAN 1""#), "{}", dot);
        assert!(dot.contains(r#"label="VLAN 100 (VoIP)""#), "{}", dot);
    }
}
