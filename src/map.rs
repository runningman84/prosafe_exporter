//! The web rendering of the port map ( the body of the `/` endpoint
//! of the web server ): the switch sections with the port tables, the
//! VLAN tables and the topology ( the Mermaid graph and the link to
//! the live version rendered by mermaid.live ).

use crate::core::map::{
    has_vlan_table, port_vlans, state_text, vlans_text, PortMap, SwitchMap,
};
use crate::core::topology::{collect_links, mermaid_graph};
use crate::core::{engine_text, Duplex, Link};

/// Render the map of every switch as the body of the web page ( the /
/// endpoint of the web server ): one section per switch with a status
/// badge ( UP / DOWN ), summary chips ( how many ports are up, at which
/// speed, how many differ from the expectation ), the link state of
/// every port as a color-coded port grid ( the CSS classes `st-10g`,
/// `st-1g`, `st-100m`, `st-10m`, `st-down` and `st-unknown` are defined
/// in the page ) and the port names from the config file in a table
/// with the expected and the observed link state, and ( when the switch
/// reports one ) a VLAN table: the PVID of every port ( the VLAN of the
/// untagged frames ), the untagged VLANs ( the member VLANs carried
/// without an 802.1Q tag ) and the tagged ones ( carried with an
/// 802.1Q tag ). Ports that carry an
/// `uplink` annotation are additionally rendered as a topology section:
/// the Mermaid description of the interconnect links, embedded in the
/// page so that mermaid.js ( loaded from a CDN by the page ) can render
/// it as a diagram. The page footer is a markdown block ( rendered by
/// marked.js ) with the explanation of the port cells and the markers.
///
/// All user-supplied strings ( switch and port names, addresses, error
/// messages, device names ) are HTML-escaped.
pub fn render_web(maps: &[SwitchMap]) -> String {
    let mut out = String::new();
    for (i, sw) in maps.iter().enumerate() {
        out.push_str(&switch_section(sw, i));
    }
    let has_topo = !collect_links(maps).is_empty();
    let has_vlan = maps.iter().any(|m| m.vlan.as_ref().is_some_and(has_vlan_table));
    let has_allow_down = maps.iter().any(|m| m.ports.iter().any(|p| p.allow_down));
    let has_unused = maps.iter().any(|m| m.ports.iter().any(|p| p.unused));
    let has_vlan_expectation =
        maps.iter().any(|m| m.ports.iter().any(|p| p.has_vlan_expectation()));
    if let Some(section) = topology_section(maps) {
        out.push_str(&section);
    }
    out.push_str(&legend_section(
        has_topo,
        has_vlan,
        has_allow_down,
        has_unused,
        has_vlan_expectation,
    ));
    out
}

/// Escape a string for an HTML text node or an ( "-quoted ) attribute
/// value.
pub(crate) fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// The CSS class of a link state ( the color-coded port cells and the
/// observed-state column of the port table, defined in the page ).
fn speed_class(link: Option<Link>) -> &'static str {
    match link {
        Some(Link::Speed10Gbps) => "st-10g",
        Some(Link::Speed1Gbps) => "st-1g",
        Some(Link::Speed100Mbps) => "st-100m",
        Some(Link::Speed10Mbps) => "st-10m",
        Some(Link::None) => "st-down",
        None | Some(Link::Unknown) => "st-unknown",
    }
}

/// The name of a duplex mode ( "full" / "half" ).
fn duplex_name(duplex: Duplex) -> &'static str {
    match duplex {
        Duplex::Full => "full",
        Duplex::Half => "half",
    }
}

/// The human readable label of a link speed in Mbps ( the familiar
/// names for the standard speeds, "N Mbps" for anything else ).
fn speed_label(mbps: f64) -> String {
    for (value, label) in [(10.0, "10M"), (100.0, "100M"), (1000.0, "1G"), (10_000.0, "10G")] {
        if (mbps - value).abs() < 1e-6 {
            return label.to_string();
        }
    }
    if mbps.fract() == 0.0 {
        format!("{} Mbps", mbps as i64)
    } else {
        format!("{mbps} Mbps")
    }
}

/// The summary chips of a switch section ( the summary of the switch
/// title of the --map output, split into one chip per item: "N/M ports
/// up" plus one chip per speed ).
fn summary_chips(ports: &[PortMap]) -> Vec<String> {
    let up = ports
        .iter()
        .filter(|p| matches!(p.link, Some(l) if l != Link::None && l != Link::Unknown))
        .count();
    let mut chips = vec![format!("{}/{} ports up", up, ports.len())];
    for (link, text) in [
        (Link::Speed10Mbps, "10M"),
        (Link::Speed100Mbps, "100M"),
        (Link::Speed1Gbps, "1G"),
        (Link::Speed10Gbps, "10G"),
    ] {
        let n = ports.iter().filter(|p| p.link == Some(link)).count();
        if n > 0 {
            chips.push(format!("{n}\u{00d7}{text}"));
        }
    }
    chips
}

/// The tooltip of a port cell: the port number, the name from the
/// config file ( if any ), the observed state and the expectation ( if
/// any ), with a note when the state differs from the expectation.
fn port_tooltip(p: &PortMap, switch_up: bool) -> String {
    let mut s = format!("Port {}", p.port);
    if let Some(name) = &p.name {
        s.push_str(&format!(" \u{2014} {name}"));
    }
    let observed = match p.link {
        None => "unknown ( switch down or port not reported )".to_string(),
        Some(Link::None) => "link down".to_string(),
        Some(link) => {
            let speed = match link {
                Link::Speed10Mbps => "10M",
                Link::Speed100Mbps => "100M",
                Link::Speed1Gbps => "1G",
                Link::Speed10Gbps => "10G",
                Link::Unknown => "unknown speed",
                Link::None => unreachable!("handled above"),
            };
            match p.duplex {
                Some(d) => format!("{speed} {}-duplex", duplex_name(d)),
                None => speed.to_string(),
            }
        }
    };
    s.push_str(&format!(" \u{2014} {observed}"));
    if p.expected_speed_mbps.is_some() || p.expected_duplex.is_some() {
        let mut expected = String::new();
        if let Some(speed) = p.expected_speed_mbps {
            expected.push_str(&speed_label(speed));
        }
        if let Some(duplex) = p.expected_duplex {
            if !expected.is_empty() {
                expected.push(' ');
            }
            expected.push_str(&format!("{}-duplex", duplex_name(duplex)));
        }
        s.push_str(&format!(" ( expected: {expected} )"));
    }
    if p.unused {
        s.push_str(" \u{2014} unused: the port is expected to be down ( a free port )");
    }
    if p.is_mismatch(switch_up) {
        s.push_str(" \u{2014} differs from the expectation of the config file");
    }
    if p.allow_down && matches!(p.link, Some(Link::None)) {
        s.push_str(" \u{2014} down is allowed for this port ( allow_down )");
    }
    s
}

/// The section of one switch of the web page: the status badge ( UP /
/// DOWN, with the reason for a down switch ), the summary chips, the
/// port grid and the table of the named ports. The switch name links to
/// the map of that switch alone ( ?target=<address> ).
fn switch_section(sw: &SwitchMap, idx: usize) -> String {
    let name = sw.name.clone().unwrap_or_else(|| "unnamed switch".to_string());
    let status = if sw.up { "up" } else { "down" };
    let unexpected = sw.ports.iter().filter(|p| p.is_mismatch(sw.up)).count();
    let target_link = format!(
        "/?target={}",
        url::form_urlencoded::byte_serialize(sw.address.as_bytes()).collect::<String>()
    );

    let mut s = format!("<section class=\"switch card {status}\" id=\"sw-{idx}\">\n");
    s.push_str("<header class=\"switch-head\">\n");
    s.push_str(&format!(
        "<h2><a class=\"switch-name\" href=\"{target_link}\" title=\"Map this switch alone\">{}</a></h2>\n",
        html_escape(&name)
    ));
    s.push_str(&format!(
        "<code class=\"switch-addr\">{}</code>\n",
        html_escape(&sw.address)
    ));
    s.push_str(&format!(
        "<span class=\"badge {status}\">{}</span>\n",
        if sw.up { "UP" } else { "DOWN" }
    ));
    s.push_str("</header>\n");
    if let Some(error) = &sw.error {
        s.push_str(&format!("<p class=\"switch-error\">{}</p>\n", html_escape(error)));
    }
    if sw.ports.is_empty() {
        s.push_str("<p class=\"muted\">( no port data )</p>\n");
    } else {
        s.push_str("<div class=\"chips\">\n");
        for chip in summary_chips(&sw.ports) {
            s.push_str(&format!("<span class=\"chip\">{chip}</span>\n"));
        }
        if unexpected > 0 {
            s.push_str(&format!(
                "<span class=\"chip warn\">{unexpected} unexpected</span>\n"
            ));
        }
        s.push_str("</div>\n");
        s.push_str("<div class=\"port-grid\">\n");
        for p in &sw.ports {
            s.push_str(&port_cell(p, sw.up));
        }
        s.push_str("</div>\n");
        if let Some(table) = named_ports_table(sw) {
            s.push_str(&table);
        }
        if let Some(table) = vlan_table(sw) {
            s.push_str(&table);
        }
    }
    s.push_str("</section>\n");
    s
}

/// One cell of the port grid: the port number and the link state ( the
/// text of the --map port cells ), colored by the link state ( the
/// `st-*` classes of the page ) and marked when the state differs from
/// the expectation of the config file ( the `mismatch` class, with the
/// details in the tooltip ).
fn port_cell(p: &PortMap, switch_up: bool) -> String {
    let mismatch = p.is_mismatch(switch_up);
    let mark = if mismatch { " mismatch" } else { "" };
    format!(
        "<div class=\"port {}{mark}\" title=\"{}\"><span class=\"port-no\">{}</span><span class=\"port-state\">{}</span></div>\n",
        speed_class(p.link),
        html_escape(&port_tooltip(p, switch_up)),
        p.port,
        state_text(p)
    )
}

/// The table of the named ports of a switch ( the legend of the --map
/// output, plus the expected and the observed link state ).
fn named_ports_table(sw: &SwitchMap) -> Option<String> {
    let named: Vec<&PortMap> = sw.ports.iter().filter(|p| p.name.is_some()).collect();
    if named.is_empty() {
        return None;
    }
    let mut s = String::from(
        "<table class=\"port-names\"><thead><tr><th>Port</th><th>Name</th><th>Expected</th><th>Observed</th></tr></thead><tbody>\n",
    );
    for p in named {
        let mut expected = String::new();
        if let Some(speed) = p.expected_speed_mbps {
            expected.push_str(&speed_label(speed));
        }
        if let Some(duplex) = p.expected_duplex {
            if !expected.is_empty() {
                expected.push(' ');
            }
            expected.push_str(&format!("{}-duplex", duplex_name(duplex)));
        }
        if p.allow_down {
            expected.push_str(" (may be down)");
        }
        if p.unused {
            expected.push_str(" (expected to be down)");
        }
        s.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td><span class=\"state {}\">{}</span></td></tr>\n",
            p.port,
            html_escape(p.name.as_ref().unwrap()),
            if expected.is_empty() {
                "\u{2014}".to_string()
            } else {
                expected
            },
            speed_class(p.link),
            state_text(p)
        ));
    }
    s.push_str("</tbody></table>\n");
    Some(s)
}

/// The VLAN table of a switch section ( the VLAN table of the --map
/// output ): the PVID of every port ( the VLAN of the untagged frames ),
/// the untagged VLANs ( the member VLANs carried without an 802.1Q tag )
/// and the tagged ones ( carried with an 802.1Q tag ). The header line
/// carries the engine mode.
/// Returns None when the switch has no VLAN data ( a failed VLAN probe
/// is reported in one line instead ).
fn vlan_table(sw: &SwitchMap) -> Option<String> {
    match &sw.vlan {
        Some(v) if v.engine == Some(0) => {
            Some(
                "<p class=\"muted\">vlans: engine disabled ( no VLAN data )</p>\n".to_string(),
            )
        }
        Some(v) => {
            let engine = match v.engine {
                Some(mode) => engine_text(mode).to_string(),
                None => "unknown".to_string(),
            };
            let mut s = format!(
                "<p class=\"muted\">vlans ( engine: {} )</p>\n",
                html_escape(&engine)
            );
            s.push_str(
                "<table class=\"port-names vlan\"><thead><tr><th>Port</th><th>Name</th><th>PVID</th><th>Untagged</th><th>Tagged</th></tr></thead><tbody>\n",
            );
            for p in &sw.ports {
                let v = port_vlans(&sw.vlan, p.port);
                // A cell that differs from the VLAN expectation of the
                // config file ( for a port that carries the respective
                // expectation ) is marked with a "!" and the
                // vlan-mismatch class; an unset expectation is not
                // compared.
                let cell = |actual: String, matches_expected: bool| {
                    if matches_expected {
                        format!("<td>{actual}</td>")
                    } else {
                        format!("<td class=\"vlan-mismatch\">!{actual}</td>")
                    }
                };
                s.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td>{pvid_cell}{untagged_cell}{tagged_cell}</tr>\n",
                    p.port,
                    p.name.as_ref().map(|n| html_escape(n)).unwrap_or_default(),
                    pvid_cell = cell(
                        v.pvid
                            .map(|p| p.to_string())
                            .unwrap_or_else(|| "\u{2014}".to_string()),
                        p.expected_pvid.is_none() || v.pvid == p.expected_pvid
                    ),
                    untagged_cell = cell(
                        vlans_text(&v.untagged),
                        p.expected_untagged_vlans.is_empty()
                            || v.untagged == p.expected_untagged_vlans
                    ),
                    tagged_cell = cell(
                        vlans_text(&v.tagged),
                        p.expected_tagged_vlans.is_empty()
                            || v.tagged == p.expected_tagged_vlans
                    )
                ));
            }
            s.push_str("</tbody></table>\n");
            Some(s)
        }
        None if sw.vlan_error.is_some() => {
            Some("<p class=\"muted\">vlans: probe failed ( see the log )</p>\n".to_string())
        }
        None => None,
    }
}

/// The topology section of the web page: the interconnect links of the
/// switches ( the uplink annotations of the config file ) as a Mermaid
/// diagram, rendered client-side by mermaid.js from the source that is
/// embedded in the page ( in the "Mermaid source" details element, which
/// also serves as the offline fallback ), with a copy button and a link
/// that opens the diagram in the mermaid.live editor. Returns None when
/// no uplink is configured.
fn topology_section(maps: &[SwitchMap]) -> Option<String> {
    let links = collect_links(maps);
    if links.is_empty() {
        return None;
    }
    let internal = links.iter().filter(|l| l.peer.is_some()).count();
    let external = links.len() - internal;
    let graph = mermaid_graph(&links, maps);

    let mut s = String::from("<section class=\"card\" id=\"topology\">\n");
    s.push_str("<h2>Topology</h2>\n");
    s.push_str(&format!(
        "<p class=\"muted\">topology: {internal} internal link(s), {external} external link(s)</p>\n"
    ));
    s.push_str("<div class=\"diagram\" id=\"topo-diagram\"></div>\n");
    s.push_str("<div class=\"diagram-actions\">\n");
    s.push_str(&format!(
        "<a class=\"ext-link\" href=\"{}\" target=\"_blank\" rel=\"noopener\">Open in mermaid.live</a>\n",
        html_escape(&mermaid_live_url(&graph))
    ));
    s.push_str("<details><summary>Mermaid source</summary>\n");
    s.push_str(&format!(
        "<pre id=\"topo-mermaid-src\" class=\"code mermaid-src\" data-target=\"topo-diagram\">{}</pre>\n",
        html_escape(&graph)
    ));
    s.push_str("</details>\n");
    s.push_str("</div>\n");
    s.push_str("</section>\n");
    Some(s)
}

/// A link that opens the topology diagram in the mermaid.live editor:
/// the `#base64:` URL form of the editor is the URL-safe base64 ( no
/// padding ) of the editor state JSON, of which only the `code` field
/// needs to be set ( the editor fills in the defaults ).
fn mermaid_live_url(graph: &str) -> String {
    let mut json = String::from("{\"code\":\"");
    push_json_string(&mut json, graph);
    json.push_str("\"}");
    format!(
        "https://mermaid.live/edit#base64:{}",
        base64url(json.as_bytes())
    )
}

/// Append `text` to `json` as a JSON string value ( without the quotes
/// ).
fn push_json_string(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
}

/// The URL-safe base64 of `input` ( RFC 4648 section 5, no padding ).
fn base64url(input: &[u8]) -> String {
    const CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (chunk.get(1).copied().unwrap_or(0) as u32) << 8
            | chunk.get(2).copied().unwrap_or(0) as u32;
        out.push(CHARS[((n >> 18) & 0x3F) as usize] as char);
        out.push(CHARS[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(CHARS[((n >> 6) & 0x3F) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(CHARS[(n & 0x3F) as usize] as char);
        }
    }
    out
}

/// The footer of the web page: the explanation of the port cells and
/// the markers ( the footer of the --map output ) as a markdown block,
/// which the page renders with marked.js ( when it could be loaded from
/// the CDN; without it, the raw markdown stays visible ).
fn legend_section(
    has_topo: bool,
    has_vlan: bool,
    has_allow_down: bool,
    has_unused: bool,
    has_vlan_expectation: bool,
) -> String {
    let mut md = String::from(
        "**Legend** \u{2014} the port cell shows the port number and the link state \
         ( speed + duplex, `f`: full, `h`: half ): `down` is a down link, `???` an unknown \
         state ( e.g. the switch is down ), and `!` marks a port that differs from the \
         expected speed / duplex of the config file.",
    );
    if has_vlan {
        md.push_str(
            " The VLAN table lists the PVID ( the VLAN of the untagged frames, i.e. the \
             VLAN the port is connected to ), the untagged VLANs ( the member VLANs \
             carried without an 802.1Q tag on the port ) and the tagged VLANs ( carried \
             with an 802.1Q tag ).",
        );
        if has_vlan_expectation {
            md.push_str(
                " A `!` before a value marks a cell that differs from the expected VLAN \
                 configuration of the config file.",
            );
        }
    }
    if has_allow_down {
        md.push_str(
            " Ports marked as `allow_down` in the config file may be down without being marked \
             as unexpected ( e.g. a notebook that is powered off at night ); the expected \
             speed / duplex still applies when the link is up.",
        );
    }
    if has_unused {
        md.push_str(
            " Ports marked as `unused` in the config file are free ports: a down link is the \
             expected state, an up link is marked as unexpected.",
        );
    }
    if has_topo {
        md.push_str(
            " In the topology, `*` marks an external link ( a device outside the switch set, \
             e.g. a router or a WLAN access point ).",
        );
    }
    md.push_str("\n\n[prosafe_exporter](https://github.com/dalance/prosafe_exporter)");
    format!(
        "<footer class=\"legend\"><div class=\"md\">{}</div></footer>\n",
        html_escape(&md)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Uplink;
    use crate::core::stats::{Duplex, Link, VlanMembership, VlanPvid, VlanStats};
    use crate::output::cli::{render_with, TopoFormat};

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

    /// A port with an uplink annotation ( for the topology tests ).
    fn uplinked(port: u8, link: Option<Link>, duplex: Option<Duplex>, uplink: Uplink) -> PortMap {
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

    /// Two switches with one internal and one external link ( the test    /// Two switches with one internal and one external link ( the test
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
                        Some(Link::Speed1Gbps),
                        Some(Duplex::Full),
                        Uplink::Internal {
                            switch: "b".to_string(),
                            port: 2,
                        },
                    ),
                    uplinked(
                        3,
                        Some(Link::Speed100Mbps),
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
                vec![port(2, Some(Link::Speed1Gbps), Some(Duplex::Full), None)],
            ),
        ]
    }

    /// The VLAN configuration of the VLAN tests: an 802.1Q advanced
    /// engine, the PVIDs of three ports and two VLANs ( VLAN 1 on ports
    /// 1-4, VLAN 100 on ports 2 and 3 — tagged on port 2 only ).
    fn vlan_fixture() -> VlanStats {
        VlanStats {
            engine: Some(4),
            pvids: vec![
                VlanPvid { port_no: 1, pvid: 1 },
                VlanPvid { port_no: 2, pvid: 1 },
                VlanPvid { port_no: 3, pvid: 100 },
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
    fn test_render_web() {
        let ports = vec![
            port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("PC <A> & B")),
            port(2, Some(Link::None), None, None),
        ];
        let sw = SwitchMap {
            name: Some("s".to_string()),
            address: "10.0.0.9:eth0".to_string(),
            up: true,
            error: None,
            ports,
            vlan: None,
            vlan_error: None,
        };

        let html = render_web(&[sw]);

        // The port cells carry the class of the link state ( and the
        // port number and state text of the --map port cells ).
        assert!(html.contains(r#"<div class="port st-1g" title=""#), "{}", html);
        assert!(html.contains(r#"<span class="port-state">1G/f</span>"#), "{}", html);
        assert!(html.contains(r#"<div class="port st-down" title=""#), "{}", html);
        assert!(html.contains(r#"<span class="port-state">down</span>"#), "{}", html);
        // The HTML special characters of the port name are escaped ( in
        // the tooltip and the port table ) and no raw angle brackets of
        // the name survive.
        assert!(html.contains("PC &lt;A&gt; &amp; B"), "{}", html);
        assert!(!html.contains("PC <A> & B"), "{}", html);
        // The switch section carries the name, the address, the UP
        // badge and the summary chips.
        assert!(html.contains(">s</a>"), "{}", html);
        assert!(html.contains(r#"<code class="switch-addr">10.0.0.9:eth0</code>"#), "{}", html);
        assert!(html.contains(r#"<span class="badge up">UP</span>"#), "{}", html);
        assert!(html.contains("1/2 ports up"), "{}", html);
        assert!(html.contains("1×1G"), "{}", html);
        // The switch name links to the map of that switch alone.
        assert!(html.contains(r#"href="/?target=10.0.0.9%3Aeth0""#), "{}", html);
        // No ANSI escapes survive, and the legend is embedded as a
        // markdown block ( rendered by marked.js in the page ).
        assert!(!html.contains('\u{1b}'), "{}", html);
        assert!(html.contains("<footer class=\"legend\"><div class=\"md\">"), "{}", html);
        assert!(html.contains("**Legend**"), "{}", html);
    }

    #[test]
    fn test_render_web_mismatch_and_down_switch() {
        // a:1 expects 1G but runs at 100M ( a mismatch cell ), a:2 is
        // fine, b is down ( its configured port is unknown ).
        let mut a = SwitchMap {
            name: Some("a".to_string()),
            address: "10.0.0.1".to_string(),
            up: true,
            error: None,
            ports: vec![
                expected(1, Some(Link::Speed100Mbps), Some(Duplex::Full), Some(1000.0), None),
                expected(2, Some(Link::Speed1Gbps), Some(Duplex::Full), Some(1000.0), None),
            ],
            vlan: None,
            vlan_error: None,
        };
        // Name the mismatching port, so that the port table shows its
        // expected and observed state.
        a.ports[0].name = Some("server".to_string());
        let b = SwitchMap {
            name: Some("b".to_string()),
            address: "10.0.0.2".to_string(),
            up: false,
            error: Some("no response from 10.0.0.2".to_string()),
            ports: vec![port(1, None, None, Some("WLAN AP"))],
            vlan: None,
            vlan_error: None,
        };

        let html = render_web(&[a, b]);

        assert!(html.contains(r#"<div class="port st-100m mismatch" title=""#), "{}", html);
        assert!(html.contains(r#"<div class="port st-1g" title=""#), "{}", html);
        assert!(html.contains(r#"<div class="port st-unknown" title=""#), "{}", html);
        assert!(html.contains(r#"<span class="badge down">DOWN</span>"#), "{}", html);
        assert!(html.contains("no response from 10.0.0.2"), "{}", html);
        assert!(html.contains("1 unexpected"), "{}", html);
        // The tooltip carries the expectation and the mismatch note.
        assert!(
            html.contains("( expected: 1G )"),
            "{}",
            html
        );
        assert!(
            html.contains("differs from the expectation of the config file"),
            "{}",
            html
        );
        // The port table shows the expected and the observed state.
        assert!(
            html.contains(r#"<table class="port-names">"#),
            "{}",
            html
        );
        // The port table carries the expected and the observed state
        // ( the observed state colored like the port cells ).
        assert!(
            html.contains(r#"<span class="state st-100m">100M/f</span>"#),
            "{}",
            html
        );
        assert!(html.contains("WLAN AP"), "{}", html);
    }

    #[test]
    fn test_render_web_topology() {
        let maps = graph_fixture();
        let html = render_web(&maps);

        assert!(
            html.contains("topology: 1 internal link(s), 1 external link(s)"),
            "{}",
            html
        );
        // The Mermaid description is embedded ( escaped ) for mermaid.js,
        // with the copy button and the mermaid.live link.
        assert!(html.contains("graph LR"), "{}", html);
        assert!(
            html.contains(
                r#"<pre id="topo-mermaid-src" class="code mermaid-src" data-target="topo-diagram">"#
            ),
            "{}",
            html
        );
        assert!(html.contains("sw0[&quot;a&quot;]"), "{}", html);
        assert!(html.contains("ext0[&quot;*router&quot;]"), "{}", html);
        assert!(
            html.contains("https://mermaid.live/edit#base64:"),
            "{}",
            html
        );
    }

    #[test]
    fn test_render_web_no_topology_without_uplinks() {
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None)],
        );
        let html = render_web(&[a]);
        // No uplink annotations: no topology section and no external-
        // link line in the legend.
        assert!(!html.contains("topology:"), "{}", html);
        assert!(!html.contains("topo-diagram"), "{}", html);
        assert!(!html.contains("external link"), "{}", html);
    }

    #[test]
    fn test_base64url() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"a"), "YQ");
        assert_eq!(base64url(b"ab"), "YWI");
        assert_eq!(base64url(b"abc"), "YWJj");
        assert_eq!(base64url(b"abcd"), "YWJjZA");
        assert_eq!(base64url(b"abcde"), "YWJjZGU");
        // The URL-safe alphabet ( the standard alphabet would be "++/=" ).
        assert_eq!(base64url(b"\xfb\xef"), "--8");
    }

    #[test]
    fn test_mermaid_live_url() {
        // The fragment is the URL-safe base64 ( without padding ) of the
        // editor state JSON ( of which only the code field is set ); the
        // newline of the graph is JSON-escaped.
        assert_eq!(
            mermaid_live_url("graph LR\n"),
            "https://mermaid.live/edit#base64:eyJjb2RlIjoiZ3JhcGggTFJcbiJ9"
        );
        // The quotes of the node labels ( and the newline ) are
        // JSON-escaped inside the base64 fragment.
        assert_eq!(
            mermaid_live_url("sw0[\"a\"]\n"),
            "https://mermaid.live/edit#base64:eyJjb2RlIjoic3cwW1wiYVwiXVxuIn0"
        );
    }

    #[test]
    fn test_topology_all_formats() {
        let maps = graph_fixture();
        let out = render_with(&maps, false, TopoFormat::All);
        assert!(out.contains("internal links:"), "{}", out);
        assert!(out.contains("external links:"), "{}", out);
        assert!(out.contains("```mermaid\ngraph LR"), "{}", out);
        assert!(out.contains("graph prosafe_topology {"), "{}", out);
    }

    #[test]
    fn test_render_web_vlan_table() {
        let mut sw = switch_map(
            "s",
            "10.0.0.9",
            true,
            vec![
                port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("PC")),
                port(2, Some(Link::Speed1Gbps), Some(Duplex::Full), None),
            ],
        );
        sw.vlan = Some(vlan_fixture());

        let html = render_web(&[sw]);

        assert!(html.contains("vlans ( engine: 802.1Q advanced )"), "{}", html);
        assert!(html.contains(r#"<table class="port-names vlan">"#), "{}", html);
        assert!(html.contains("<th>Untagged</th>"), "{}", html);
        // The row of port 2 carries the PVID ( 1 ), the untagged VLAN
        // ( 1 ) and the tagged one ( 100 ).
        let row = html.lines().find(|l| l.contains("<td>2</td>")).unwrap();
        assert!(row.contains("<td>1</td>"), "{row}");
        assert!(row.contains("<td>100</td>"), "{row}");
        // The legend explains the columns of the VLAN table.
        assert!(html.contains("The VLAN table lists the PVID"), "{}", html);
    }

    #[test]
    fn test_render_web_vlan_expectations() {
        let mut sw = switch_map(
            "s",
            "10.0.0.9",
            true,
            vec![
                port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("PC")),
                port(2, Some(Link::Speed1Gbps), Some(Duplex::Full), None),
                port(3, Some(Link::None), None, Some("free")),
            ],
        );
        sw.vlan = Some(vlan_fixture());

        // Port 1 ( actual: pvid 1, untagged 1 ) deviates from the
        // expectation in both cells.
        let p1 = sw.ports.iter_mut().find(|p| p.port == 1).unwrap();
        p1.expected_pvid = Some(100);
        p1.expected_untagged_vlans = vec![100];
        // Port 2 ( actual: pvid 1, untagged 1, tagged 100 ) matches.
        let p2 = sw.ports.iter_mut().find(|p| p.port == 2).unwrap();
        p2.expected_pvid = Some(1);
        p2.expected_untagged_vlans = vec![1];
        p2.expected_tagged_vlans = vec![100];
        // Port 3 is a free port ( no expectation, down link expected ).
        let p3 = sw.ports.iter_mut().find(|p| p.port == 3).unwrap();
        p3.unused = true;

        let html = render_web(&[sw]);

        // The mismatching cells of port 1 carry the vlan-mismatch class.
        let row1 = html
            .lines()
            .find(|l| l.contains("<td>1</td>") && l.contains("vlan-mismatch"))
            .expect("a VLAN row of port 1 with a mismatching cell");
        assert!(row1.contains(r#"<td class="vlan-mismatch">!1</td>"#), "{row1}");
        // The matching row of port 2 is unmarked.
        let row2 = html.lines().find(|l| l.contains("<td>2</td>")).unwrap();
        assert!(!row2.contains("vlan-mismatch"), "{row2}");
        // The legend explains the "!" marker and the unused ports.
        assert!(html.contains("differs from the expected VLAN configuration"), "{}", html);
        assert!(html.contains("free ports: a down link is the expected state"), "{}", html);
        // The tooltip of the unused port explains the expected state.
        assert!(html.contains("unused: the port is expected to be down"), "{}", html);
        // The port name table of the unused port notes the expectation.
        assert!(html.contains("(expected to be down)"), "{}", html);
    }
}
