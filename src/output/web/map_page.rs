//! The web rendering of the port map ( the body of the `/` endpoint
//! of the web server ): the switch sections with the port tables, the
//! VLAN tables, the link topology ( the Mermaid graph and the link to
//! the live version rendered by mermaid.live ) and the VLAN topology
//! ( a global VLAN summary and a per-VLAN member-port table ).

use crate::core::link_topology::{collect_links, mermaid_graph};
use crate::core::map::{PortMap, SwitchMap, has_vlan_table, port_vlans, state_text, vlans_text};
use crate::core::vlan_topology;
use crate::core::{Duplex, Link, engine_text};
use crate::output::web::page::{html_escape, repo_url};
use crate::output::web::query::percent_encode;
use std::collections::BTreeMap;

/// Render the map of every switch as the body of the web page ( the /
/// endpoint of the web server ): one section per switch with a status
/// badge ( UP / DOWN ), summary chips ( how many ports are up, at which
/// speed, how many differ from the expectation ), the link state of
/// every port as a color-coded port grid ( the CSS classes `st-10g`,
/// `st-1g`, `st-100m`, `st-10m`, `st-down` and `st-unknown` are defined
/// in the page ) and the configured ports ( the port names from the
/// config file; a port marked unused without a name keeps an empty
/// name ) in a table with the expected and the observed link state, and ( when the switch
/// reports one ) a VLAN table: the PVID of every port ( the VLAN of the
/// untagged frames ), the untagged VLANs ( the member VLANs carried
/// without an 802.1Q tag ) and the tagged ones ( carried with an
/// 802.1Q tag ). Ports that carry an
/// `uplink` annotation are additionally rendered as a link topology
/// section: the Mermaid description of the interconnect links, embedded
/// in the page so that mermaid.js ( loaded from a CDN by the page ) can
/// render it as a diagram. Switches that carry a VLAN table
/// additionally form the VLAN topology section: the member ports of
/// every VLAN ( with the link state of the ports ) and the connected
/// segments of the VLANs over the uplinks that carry the VLAN, as a
/// summary table and a detail table for each VLAN. The page footer is
/// a markdown block ( rendered by marked.js ) with the explanation of
/// the port cells and the markers.
///
/// All user-supplied strings ( switch and port names, addresses, error
/// messages, device names ) are HTML-escaped.
pub fn render_web(maps: &[SwitchMap], vlan_names: &BTreeMap<u16, String>) -> String {
    let mut out = String::new();
    for (i, sw) in maps.iter().enumerate() {
        out.push_str(&switch_section(sw, i));
    }
    let has_topo = !collect_links(maps).is_empty();
    let has_vlan = maps
        .iter()
        .any(|m| m.vlan.as_ref().is_some_and(has_vlan_table));
    let has_allow_down = maps.iter().any(|m| m.ports.iter().any(|p| p.allow_down));
    let has_unused = maps.iter().any(|m| m.ports.iter().any(|p| p.unused));
    let has_vlan_expectation = maps
        .iter()
        .any(|m| m.ports.iter().any(|p| p.has_vlan_expectation()));
    let link_topo = if has_topo {
        Some(link_topology_section(maps))
    } else {
        None
    };
    let vlan_topo = vlan_topology_section(maps, vlan_names);
    if let Some(section) = &link_topo {
        out.push_str(section);
    }
    if let Some(section) = &vlan_topo {
        out.push_str(section);
    }
    out.push_str(&legend_section(
        has_topo,
        has_vlan,
        has_allow_down,
        has_unused,
        has_vlan_expectation,
        vlan_topo.is_some(),
    ));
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
    for (value, label) in [
        (10.0, "10M"),
        (100.0, "100M"),
        (1000.0, "1G"),
        (10_000.0, "10G"),
    ] {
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
/// port grid and the table of the configured ports. The switch name links to
/// the map of that switch alone ( ?target=<address> ).
fn switch_section(sw: &SwitchMap, idx: usize) -> String {
    let name = sw
        .name
        .clone()
        .unwrap_or_else(|| "unnamed switch".to_string());
    let status = if sw.up { "up" } else { "down" };
    let unexpected = sw.ports.iter().filter(|p| p.is_mismatch(sw.up)).count();
    let target_link = format!("/?target={}", percent_encode(sw.address.as_bytes()));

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
        s.push_str(&format!(
            "<p class=\"switch-error\">{}</p>\n",
            html_escape(error)
        ));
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
        state_text(p.link, p.duplex)
    )
}

/// The table of the configured ports of a switch ( the legend of the
/// --map output, plus the expected and the observed link state ): the
/// ports with a name from the config file and the ports marked unused
/// ( an unused port without a name keeps an empty name, so its number
/// is not missing from the table ).
fn named_ports_table(sw: &SwitchMap) -> Option<String> {
    let listed: Vec<&PortMap> = sw
        .ports
        .iter()
        .filter(|p| p.name.is_some() || p.unused)
        .collect();
    if listed.is_empty() {
        return None;
    }
    let mut s = String::from(
        "<table class=\"port-names\"><thead><tr><th>Port</th><th>Name</th><th>Expected</th><th>Observed</th></tr></thead><tbody>\n",
    );
    for p in listed {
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
            expected.push_str(" (unused, expected to be down)");
        }
        s.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td><span class=\"state {}\">{}</span></td></tr>\n",
            p.port,
            // An unused port without a name keeps an empty name cell.
            p.name.as_ref().map(|n| html_escape(n)).unwrap_or_default(),
            if expected.is_empty() {
                "\u{2014}".to_string()
            } else {
                expected
            },
            speed_class(p.link),
            state_text(p.link, p.duplex)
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
            Some("<p class=\"muted\">vlans: engine disabled ( no VLAN data )</p>\n".to_string())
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
                        p.expected_tagged_vlans.is_empty() || v.tagged == p.expected_tagged_vlans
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

/// The link topology section of the web page: the interconnect links of
/// the switches ( the uplink annotations of the config file ) as a
/// Mermaid diagram, rendered client-side by mermaid.js from the source
/// that is embedded in the page ( in the "Mermaid source" details
/// element, which also serves as the offline fallback ), with a link
/// that opens the diagram in the mermaid.live editor. Returns None when
/// no uplink is configured.
fn link_topology_section(maps: &[SwitchMap]) -> String {
    let links = collect_links(maps);
    let internal = links.iter().filter(|l| l.peer.is_some()).count();
    let external = links.len() - internal;
    let graph = mermaid_graph(&links, maps);

    let mut s = String::from("<section class=\"card\" id=\"link-topology\">\n");
    s.push_str("<h2>Link topology</h2>\n");
    s.push_str(&format!(
        "<p class=\"muted\">link topology: {internal} internal link(s), {external} external link(s)</p>\n"
    ));
    s.push_str("<div class=\"diagram\" id=\"link-topo-diagram\"></div>\n");
    s.push_str("<div class=\"diagram-actions\">\n");
    s.push_str(&format!(
        "<a class=\"ext-link\" href=\"{}\" target=\"_blank\" rel=\"noopener\">Open in mermaid.live</a>\n",
        html_escape(&mermaid_live_url(&graph))
    ));
    s.push_str("<details><summary>Mermaid source</summary>\n");
    s.push_str(&format!(
        "<pre id=\"link-topo-mermaid-src\" class=\"code mermaid-src\" data-target=\"link-topo-diagram\">{}</pre>\n",
        html_escape(&graph)
    ));
    s.push_str("</details>\n");
    s.push_str("</div>\n");
    s.push_str("</section>\n");
    s
}

/// The VLAN topology section of the web page: one block per VLAN ( in
/// VLAN ID order ) with the member ports of the VLAN on every switch —
/// the port with the name of the switch, the link state ( the same
/// format as the port cells ), the membership state ( U untagged / T
/// tagged, ` ( pvid )` when the VLAN is the PVID of the port ) and the
/// name of the port ( the end device ) — and the connected segments of
/// the VLAN ( the `!` marker and the segments below the block when the
/// member ports are not connected into one segment over the uplinks that
/// carry the VLAN ). This mirrors the `list` format of the CLI output.
/// Returns None when no switch carries a VLAN table with member ports.
fn vlan_topology_section(maps: &[SwitchMap], vlan_names: &BTreeMap<u16, String>) -> Option<String> {
    let vlans = vlan_topology::collect(maps, vlan_names);
    if vlans.is_empty() {
        return None;
    }

    let mut s = String::from("<section class=\"card\" id=\"vlan-topology\">\n");
    s.push_str("<h2>VLAN topology</h2>\n");
    s.push_str(&format!(
        "<p class=\"muted\">vlan topology: {} vlan(s)</p>\n",
        vlans.len()
    ));

    // Summary table ( VLAN, Ports, Segments )
    s.push_str(
        "<table class=\"port-names vlan\" id=\"vlan-summary\"><thead><tr><th>VLAN</th><th>Ports</th><th>Segments</th></tr></thead><tbody>\n"
    );
    for v in &vlans {
        let segments = if v.connected() {
            "1 segment".to_string()
        } else {
            format!("! {} segments", v.segments.len())
        };
        let cls = if v.connected() {
            ""
        } else {
            " class=\"vlan-mismatch\""
        };
        s.push_str(&format!(
            "<tr{cls}><td>{}</td><td>{}</td><td>{}</td></tr>\n",
            vlan_cell(v),
            v.sites.len(),
            segments
        ));
    }
    s.push_str("</tbody></table>\n");

    // Detail table for each VLAN, matching the per-switch VLAN tables.
    for (i, v) in vlans.iter().enumerate() {
        if i > 0 {
            s.push_str("<div class=\"vlan-separator\"></div>\n");
        }
        s.push_str(&format!(
            "<h3>{}</h3>\n<table class=\"port-names vlan\"><thead><tr><th>Port</th><th>Name</th><th>State</th><th>Mode</th></tr></thead><tbody>\n",
            html_escape(&v.label())
        ));
        for site in &v.sites {
            let state_class = speed_class(site.link);
            let state_text = state_text(site.link, site.duplex);
            let mode = mode_text(site);
            let endpoint = html_escape(&site.endpoint());
            let name = site
                .name
                .as_deref()
                .filter(|n| !n.is_empty())
                .map(html_escape)
                .unwrap_or_else(|| "\u{2014}".to_string());
            s.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td><span class=\"state {state_class}\">{}</span></td><td>{}</td></tr>\n",
                endpoint, name, state_text, html_escape(&mode)
            ));
        }
        s.push_str("</tbody></table>\n");
        if !v.connected() {
            let segs: Vec<String> = v
                .segments
                .iter()
                .map(|g| format!("[ {} ]", g.join(", ")))
                .collect();
            s.push_str(&format!(
                "<p class=\"vlan-segments\">segments: {}</p>\n",
                segs.join("  ")
            ));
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
        s.push_str(&format!(
            "<p class=\"muted\">( membership data missing on: {} )</p>\n",
            missing.join(", ")
        ));
    }
    let failed: Vec<String> = maps
        .iter()
        .filter(|m| m.vlan_error.is_some())
        .map(label)
        .collect();
    if !failed.is_empty() {
        s.push_str(&format!(
            "<p class=\"muted\">( vlan probe failed on: {} )</p>\n",
            failed.join(", ")
        ));
    }

    s.push_str("</section>\n");
    Some(s)
}

/// The membership state of a member port ( "U" untagged / "T" tagged,
/// with the PVID marker ).
fn mode_text(s: &vlan_topology::VlanSite) -> String {
    let mut text = s.mode().to_string();
    if s.pvid {
        text.push_str(" ( pvid )");
    }
    text
}

/// The cell of the VLAN column of the VLAN summary table ( the number
/// of the VLAN, with the name from the config file in parentheses when
/// it is named ).
fn vlan_cell(v: &vlan_topology::Vlan) -> String {
    match &v.name {
        Some(name) => format!("{} ({})", v.vlan, html_escape(name)),
        None => v.vlan.to_string(),
    }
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

/// The footer legend, split into short, conditional explanations so it
/// remains scannable as the map features vary.
fn legend_section(
    has_topo: bool,
    has_vlan: bool,
    has_allow_down: bool,
    has_unused: bool,
    has_vlan_expectation: bool,
    has_vlan_topo: bool,
) -> String {
    let mut out = format!(
        "<footer class=\"legend\"><div class=\"legend-heading\"><h2>Legend</h2><a href=\"{}\">prosafe_exporter</a></div><div class=\"legend-grid\">\n",
        repo_url()
    );
    out.push_str(
        "<section class=\"legend-item\"><h3>Port state</h3><p>Each port cell shows its link speed and duplex: <code>f</code> full, <code>h</code> half. <code>down</code> means no link; <code>???</code> means unknown. <code>!</code> marks a link that differs from its configured expectation.</p></section>\n",
    );
    if has_vlan {
        out.push_str(
            "<section class=\"legend-item\"><h3>VLAN table</h3><p><strong>PVID</strong> is the VLAN for untagged frames. <strong>Untagged</strong> VLANs travel without an 802.1Q tag; <strong>tagged</strong> VLANs travel with one.</p>",
        );
        if has_vlan_expectation {
            out.push_str("<p><code>!</code> marks a value that differs from the configured VLAN expectation.</p>");
        }
        out.push_str("</section>\n");
    }
    if has_allow_down || has_unused {
        out.push_str("<section class=\"legend-item\"><h3>Port configuration</h3><ul>");
        if has_allow_down {
            out.push_str("<li><code>allow_down</code>: a down link is allowed; expected speed and duplex still apply when up.</li>");
        }
        if has_unused {
            out.push_str("<li><code>unused</code>: the port is free, so down is expected and up is unexpected.</li>");
        }
        out.push_str("</ul></section>\n");
    }
    if has_topo {
        out.push_str(
            "<section class=\"legend-item\"><h3>Link topology</h3><p><code>*</code> identifies an external device outside the switch set, such as a router or access point.</p></section>\n",
        );
    }
    if has_vlan_topo {
        out.push_str(
            "<section class=\"legend-item\"><h3>VLAN topology</h3><p><code>U</code> is an untagged member; <code>T</code> is a tagged member. <code>(pvid)</code> marks the port's PVID. <code>!</code> marks a VLAN split across multiple disconnected segments.</p></section>\n",
        );
    }
    out.push_str("</div></footer>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Uplink;
    use crate::core::stats::{Duplex, Link, VlanMembership, VlanPvid, VlanStats};
    use crate::output::cli::{TopoFormat, render_with};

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
    fn test_render_web() {
        let ports = vec![
            port(
                1,
                Some(Link::Speed1Gbps),
                Some(Duplex::Full),
                Some("PC <A> & B"),
            ),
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

        let html = render_web(&[sw], &BTreeMap::new());

        // The port cells carry the class of the link state ( and the
        // port number and state text of the --map port cells ).
        assert!(
            html.contains(r#"<div class="port st-1g" title=""#),
            "{}",
            html
        );
        assert!(
            html.contains(r#"<span class="port-state">1G/f</span>"#),
            "{}",
            html
        );
        assert!(
            html.contains(r#"<div class="port st-down" title=""#),
            "{}",
            html
        );
        assert!(
            html.contains(r#"<span class="port-state">down</span>"#),
            "{}",
            html
        );
        // The HTML special characters of the port name are escaped ( in
        // the tooltip and the port table ) and no raw angle brackets of
        // the name survive.
        assert!(html.contains("PC &lt;A&gt; &amp; B"), "{}", html);
        assert!(!html.contains("PC <A> & B"), "{}", html);
        // The switch section carries the name, the address, the UP
        // badge and the summary chips.
        assert!(html.contains(">s</a>"), "{}", html);
        assert!(
            html.contains(r#"<code class="switch-addr">10.0.0.9:eth0</code>"#),
            "{}",
            html
        );
        assert!(
            html.contains(r#"<span class="badge up">UP</span>"#),
            "{}",
            html
        );
        assert!(html.contains("1/2 ports up"), "{}", html);
        assert!(html.contains("1×1G"), "{}", html);
        // The switch name links to the map of that switch alone.
        assert!(
            html.contains(r#"href="/?target=10.0.0.9%3Aeth0""#),
            "{}",
            html
        );
        // No ANSI escapes survive, and the legend is rendered as
        // grouped, readable sections.
        assert!(!html.contains('\u{1b}'), "{}", html);
        assert!(
            html.contains("<footer class=\"legend\"><div class=\"legend-heading\">"),
            "{}",
            html
        );
        assert!(html.contains("<h2>Legend</h2>"), "{}", html);
        assert!(html.contains("class=\"legend-grid\""), "{}", html);
        assert!(html.contains("<h3>Port state</h3>"), "{}", html);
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
                expected(
                    1,
                    Some(Link::Speed100Mbps),
                    Some(Duplex::Full),
                    Some(1000.0),
                    None,
                ),
                expected(
                    2,
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                    Some(1000.0),
                    None,
                ),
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

        let html = render_web(&[a, b], &BTreeMap::new());

        assert!(
            html.contains(r#"<div class="port st-100m mismatch" title=""#),
            "{}",
            html
        );
        assert!(
            html.contains(r#"<div class="port st-1g" title=""#),
            "{}",
            html
        );
        assert!(
            html.contains(r#"<div class="port st-unknown" title=""#),
            "{}",
            html
        );
        assert!(
            html.contains(r#"<span class="badge down">DOWN</span>"#),
            "{}",
            html
        );
        assert!(html.contains("no response from 10.0.0.2"), "{}", html);
        assert!(html.contains("1 unexpected"), "{}", html);
        // The tooltip carries the expectation and the mismatch note.
        assert!(html.contains("( expected: 1G )"), "{}", html);
        assert!(
            html.contains("differs from the expectation of the config file"),
            "{}",
            html
        );
        // The port table shows the expected and the observed state.
        assert!(html.contains(r#"<table class="port-names">"#), "{}", html);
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
    fn test_render_web_unused_port_without_name() {
        // Port 2 is marked unused and carries no name: the port table
        // keeps its name cell empty and notes the unused expectation
        // ( expected to be down ), so the port number is not missing
        // from the table.
        let mut ports = vec![
            port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("PC")),
            port(2, Some(Link::None), None, None),
            port(
                3,
                Some(Link::Speed1Gbps),
                Some(Duplex::Full),
                Some("server"),
            ),
        ];
        ports[1].unused = true;
        let sw = switch_map("s", "10.0.0.9", true, ports);

        let html = render_web(&[sw], &BTreeMap::new());

        assert!(html.contains("<tr><td>1</td><td>PC</td>"), "{}", html);
        assert!(
            html.contains(
                "<tr><td>2</td><td></td><td> (unused, expected to be down)</td><td><span class=\"state st-down\">down</span></td></tr>"
            ),
            "{}",
            html
        );
        assert!(html.contains("<tr><td>3</td><td>server</td>"), "{}", html);
    }

    #[test]
    fn test_render_web_link_topology() {
        let maps = graph_fixture();
        let html = render_web(&maps, &BTreeMap::new());

        assert!(html.contains("id=\"link-topology\""), "{}", html);
        assert!(html.contains("<h2>Link topology</h2>"), "{}", html);
        assert!(
            html.contains("link topology: 1 internal link(s), 1 external link(s)"),
            "{}",
            html
        );
        // The Mermaid description is embedded ( escaped ) for mermaid.js,
        // with the copy button and the mermaid.live link.
        assert!(html.contains("graph LR"), "{}", html);
        assert!(
            html.contains(
                r#"<pre id="link-topo-mermaid-src" class="code mermaid-src" data-target="link-topo-diagram">"#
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
    fn test_render_web_vlan_topology() {
        // One switch with a VLAN table ( vlan_fixture: VLAN 1 on ports
        // 1-4, VLAN 100 on ports 2 ( tagged ) and 3 ( untagged, the
        // PVID ) ) and the router at port 3 ( an external uplink ) :
        // both VLANs are one segment ( the router is part of the
        // segments of VLAN 100, which is the PVID of port 3 ).
        let mut sw = switch_map(
            "s",
            "10.0.0.9",
            true,
            vec![
                port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("PC")),
                {
                    let mut p = port(2, Some(Link::Speed1Gbps), Some(Duplex::Full), None);
                    p.uplink = Some(Uplink::Internal {
                        switch: "a".to_string(),
                        port: 1,
                    });
                    p
                },
                {
                    let mut p = port(3, Some(Link::Speed100Mbps), Some(Duplex::Full), None);
                    p.uplink = Some(Uplink::External {
                        device: "router".to_string(),
                    });
                    p
                },
                port(4, Some(Link::Speed1Gbps), Some(Duplex::Full), None),
            ],
        );
        sw.vlan = Some(vlan_fixture());

        let html = render_web(&[sw], &BTreeMap::new());

        assert!(html.contains("id=\"vlan-topology\""), "{}", html);
        assert!(html.contains("<h2>VLAN topology</h2>"), "{}", html);
        assert!(html.contains("vlan topology: 2 vlan(s)"), "{}", html);
        // Summary table: VLAN, Ports, Segments
        assert!(html.contains("id=\"vlan-summary\""), "{}", html);
        assert!(
            html.contains("<th>VLAN</th><th>Ports</th><th>Segments</th>"),
            "{}",
            html
        );
        assert!(
            html.contains("<td>1</td><td>4</td><td>1 segment</td>"),
            "{}",
            html
        );
        assert!(
            html.contains("<td>100</td><td>2</td><td>1 segment</td>"),
            "{}",
            html
        );
        // Each VLAN has a detail table listing endpoint, name, link state,
        // and membership mode.
        assert!(html.contains("<h3>VLAN 1</h3>"), "{}", html);
        assert!(html.contains("<h3>VLAN 100</h3>"), "{}", html);
        assert!(
            html.contains("<th>Port</th><th>Name</th><th>State</th><th>Mode</th>"),
            "{}",
            html
        );
        assert!(html.contains("<td>s:1</td><td>PC</td><td><span class=\"state st-1g\">1G/f</span></td><td>U ( pvid )</td>"), "{}", html);
        assert!(
            html.contains(
                "<td>s:2</td><td>—</td><td><span class=\"state st-1g\">1G/f</span></td><td>T</td>"
            ),
            "{}",
            html
        );
        // No mermaid diagram anymore
        assert!(!html.contains("vlan-topo-diagram"), "{}", html);
        assert!(!html.contains("vlan-topo-mermaid-src"), "{}", html);
        // The legend explains the membership states and disconnected VLAN marker.
        assert!(html.contains("<h3>VLAN topology</h3>"), "{}", html);
        assert!(
            html.contains("<code>U</code> is an untagged member"),
            "{}",
            html
        );
        assert!(html.contains("multiple disconnected segments"), "{}", html);
    }

    #[test]
    fn test_render_web_vlan_topology_named() {
        let mut sw = switch_map(
            "s",
            "10.0.0.9",
            true,
            vec![
                port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("PC")),
                port(2, Some(Link::Speed1Gbps), Some(Duplex::Full), None),
                port(3, Some(Link::Speed100Mbps), Some(Duplex::Full), None),
                port(4, Some(Link::Speed1Gbps), Some(Duplex::Full), None),
            ],
        );
        sw.vlan = Some(vlan_fixture());

        let mut names = BTreeMap::new();
        names.insert(100u16, "VoIP".to_string());
        let html = render_web(&[sw], &names);

        // The name of the VLAN ( from the [vlans] section of the config
        // file ) is shown in the summary table and in the heading of the
        // detail table; the unnamed VLAN keeps the plain form.
        // The VLAN column of the summary table carries the name in
        // parentheses; the unnamed VLAN keeps the plain number.
        let summary = html.split("id=\"vlan-summary\"").nth(1).unwrap();
        assert!(summary.contains("<td>1</td><td>4</td>"), "{}", summary);
        assert!(
            summary.contains("<td>100 (VoIP)</td><td>2</td>"),
            "{}",
            summary
        );
        // The heading of the detail table carries the name as well.
        assert!(html.contains("<h3>VLAN 1</h3>"), "{}", html);
        assert!(html.contains("<h3>VLAN 100 (VoIP)</h3>"), "{}", html);
    }

    #[test]
    fn test_render_web_vlan_topology_disconnected() {
        // s ( vlan_fixture: VLAN 1 on ports 1-4, VLAN 100 on ports 2 ( tagged )
        // and 3 ( untagged, the PVID ), the router at port 3 ) is linked to a
        // at s:2 <-> a:1. VLAN 1 crosses the uplink ( both ends are members ),
        // but VLAN 100 does not ( a:1 is not a member ): the segments of VLAN
        // 100 are [ s, *router ] and [ a ] ( the VLAN is not connected ).
        let mut s = switch_map(
            "s",
            "10.0.0.9",
            true,
            vec![
                port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("PC")),
                uplinked(
                    2,
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                    Uplink::Internal {
                        switch: "a".to_string(),
                        port: 1,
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
                port(4, Some(Link::Speed1Gbps), Some(Duplex::Full), None),
            ],
        );
        s.vlan = Some(vlan_fixture());
        let mut a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![
                uplinked(
                    1,
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                    Uplink::Internal {
                        switch: "s".to_string(),
                        port: 2,
                    },
                ),
                port(5, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("Phone")),
            ],
        );
        a.vlan = Some(VlanStats {
            engine: Some(4),
            pvids: vec![
                VlanPvid {
                    port_no: 1,
                    pvid: 1,
                },
                VlanPvid {
                    port_no: 5,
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
                    member_ports: vec![5],
                    tagged_ports: Vec::new(),
                },
            ],
        });

        let html = render_web(&[s, a], &BTreeMap::new());
        // VLAN 1 crosses the uplink: one segment ( s, a and the router
        // of port 3, which is a member of VLAN 1 ).
        assert!(
            html.contains("<td>1</td><td>5</td><td>1 segment</td>"),
            "{}",
            html
        );
        // VLAN 100 does not cross the uplink: two segments, marked with
        // the "!" marker and the warning class ( as in the CLI output ).
        assert!(html.contains(r#"<tr class="vlan-mismatch">"#), "{}", html);
        assert!(
            html.contains("<td>100</td><td>3</td><td>! 2 segments</td>"),
            "{}",
            html
        );
        // Detailed member ports are rendered in per-VLAN tables, with
        // disconnected segment details below the affected VLAN.
        assert!(html.contains("<h3>VLAN 1</h3>"), "{}", html);
        assert!(html.contains("<h3>VLAN 100</h3>"), "{}", html);
        assert!(
            html.contains("<th>Port</th><th>Name</th><th>State</th><th>Mode</th>"),
            "{}",
            html
        );
        assert!(html.contains("<td>a:5</td><td>Phone</td>"), "{}", html);
        assert!(html.contains("segments: [ s, *router ]  [ a ]"), "{}", html);
        // The legend explains the disconnected VLAN marker.
        assert!(html.contains("multiple disconnected segments"), "{}", html);
    }
    #[test]
    fn test_render_web_no_topology_without_uplinks() {
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None)],
        );
        let html = render_web(&[a], &BTreeMap::new());
        // No uplink annotations and no VLAN data: no link topology
        // section, no VLAN topology section and no external-link line
        // in the legend.
        assert!(!html.contains("topology:"), "{}", html);
        assert!(!html.contains("topo-diagram"), "{}", html);
        assert!(!html.contains("external link"), "{}", html);
        assert!(!html.contains("vlan-topology"), "{}", html);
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
    fn test_link_topology_all_formats() {
        let maps = graph_fixture();
        let out = render_with(
            &maps,
            &BTreeMap::new(),
            false,
            TopoFormat::All,
            TopoFormat::List,
        );
        assert!(out.contains("internal links:"), "{}", out);
        assert!(out.contains("external links:"), "{}", out);
        assert!(out.contains("```mermaid\ngraph LR"), "{}", out);
        assert!(out.contains("graph prosafe_link_topology {"), "{}", out);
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

        let html = render_web(&[sw], &BTreeMap::new());

        assert!(
            html.contains("vlans ( engine: 802.1Q advanced )"),
            "{}",
            html
        );
        assert!(
            html.contains(r#"<table class="port-names vlan">"#),
            "{}",
            html
        );
        assert!(html.contains("<th>Untagged</th>"), "{}", html);
        // The row of port 2 carries the PVID ( 1 ), the untagged VLAN
        // ( 1 ) and the tagged one ( 100 ).
        let row = html.lines().find(|l| l.contains("<td>2</td>")).unwrap();
        assert!(row.contains("<td>1</td>"), "{row}");
        assert!(row.contains("<td>100</td>"), "{row}");
        // The legend explains the VLAN table columns.
        assert!(html.contains("<h3>VLAN table</h3>"), "{}", html);
        assert!(
            html.contains("PVID</strong> is the VLAN for untagged frames"),
            "{}",
            html
        );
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

        let html = render_web(&[sw], &BTreeMap::new());

        // The mismatching cells of port 1 carry the vlan-mismatch class.
        let row1 = html
            .lines()
            .find(|l| l.contains("<td>1</td>") && l.contains("vlan-mismatch"))
            .expect("a VLAN row of port 1 with a mismatching cell");
        assert!(
            row1.contains(r#"<td class="vlan-mismatch">!1</td>"#),
            "{row1}"
        );
        // The matching row of port 2 is unmarked.
        let row2 = html.lines().find(|l| l.contains("<td>2</td>")).unwrap();
        assert!(!row2.contains("vlan-mismatch"), "{row2}");
        // The legend explains VLAN mismatch and unused-port markers.
        assert!(
            html.contains("differs from the configured VLAN expectation"),
            "{}",
            html
        );
        assert!(
            html.contains("<code>unused</code>: the port is free"),
            "{}",
            html
        );
        // The tooltip of the unused port explains the expected state.
        assert!(
            html.contains("unused: the port is expected to be down"),
            "{}",
            html
        );
        // The port name table of the unused port notes the expectation
        // ( unused, expected to be down ).
        assert!(
            html.contains("(unused, expected to be down)"),
            "{}",
            html
        );
    }
}
