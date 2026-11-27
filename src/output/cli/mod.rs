//! The one-shot port map ( the `--map` option ): probe the link state
//! ( speed / duplex ) of every target once and render the ASCII art map
//! of the ports to stdout; the web server is not started.
//!
//! The port names in the config file are shown below the port table ( a
//! port marked unused without a name keeps an empty name and the
//! " ( unused )" note ): an unmatched name means the config is out of
//! date ( or the switch is not fully populated ).
//!
//! The rendering itself is split over:
//! - `render`: the ANSI colors, the port grid, the legend and the text
//!   layout helpers;
//! - `vlan`: the VLAN table of the ports ( PVID and the tagged /
//!   untagged VLAN membership );
//! - `link_topology`: the interconnect links of the switches ( the
//!   link topology );
//! - `vlan_topology`: the VLANs of the switch set ( the member ports
//!   of every VLAN and the connectivity of every VLAN over the uplinks
//!   that carry the VLAN ).

pub mod link_topology;
pub mod render;
pub mod vlan;
pub mod vlan_topology;

use crate::config::Target;
use crate::core::ProbeContext;
use crate::core::map::{SwitchMap, has_vlan_table, probe_targets};
use crate::output::cli::link_topology::topology;
use crate::output::cli::render::{ansi, grid, legend, paint, summary};
use crate::output::cli::vlan::vlan_section;
use crate::output::cli::vlan_topology::vlan_topology;
use clap::ValueEnum;
use std::collections::BTreeMap;
use std::time::Duration;

/// The format of the topology sections of the --map output ( the
/// --map.link-topo and --map.vlan-topo options ).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum TopoFormat {
    /// The topology rendered as an ASCII art map ( the default; the
    /// Mermaid description is rendered by selkie ).
    #[default]
    Ascii,
    /// The plain link list: one line per interconnect link, grouped
    /// into internal and external links.
    List,
    /// The Mermaid flowchart ( wrapped in a ```mermaid fence; GitHub,
    /// GitLab, mermaid.live and similar viewers render it as a diagram ).
    Mermaid,
    /// The Graphviz DOT graph ( render with `dot -Tsvg` ).
    Dot,
    /// The plain link list plus both graph descriptions.
    All,
}

/// Probe every target, print the ASCII map to stdout and return the exit
/// code ( 0 when every switch answered, 1 when at least one is down ).
///
/// `ctx` is the shared probe state of the process ( the talk back port,
/// the interface caches, the configured default interface; see
/// ProbeContext ), `vlan_names` are the names of the VLANs from the
/// config file ( the [vlans] section; shown in the VLAN topology
/// section ), `colored` controls the ANSI colors of the port states ( see
/// the --map.color option: auto is " TTY and no NO_COLOR " ), `link_topo`
/// the format of the link topology section and `vlan_topo` the format of
/// the VLAN topology section ( see TopoFormat, the --map.link-topo and
/// --map.vlan-topo options ) and `probe_vlan` probes the VLAN
/// configuration of the switches for the VLAN tables and the VLAN
/// topology ( the --probe.vlan option ).
#[allow(clippy::too_many_arguments)]
pub fn run(
    targets: &[Target],
    ctx: &ProbeContext,
    vlan_names: &BTreeMap<u16, String>,
    probe_timeout: Duration,
    colored: bool,
    link_topo: TopoFormat,
    vlan_topo: TopoFormat,
    probe_vlan: bool,
) -> i32 {
    let maps = probe_targets(targets, ctx, probe_timeout, probe_vlan);
    print!(
        "{}",
        render_with(&maps, vlan_names, colored, link_topo, vlan_topo)
    );
    if maps.iter().all(|m| m.up) { 0 } else { 1 }
}

/// Render the map of every switch as ASCII art ( `colored`: use ANSI
/// colors for the port states, the colors only make sense on a TTY,
/// `link_topo`: the format of the link topology section, `vlan_topo`:
/// the format of the VLAN topology section; see TopoFormat ).
pub fn render_with(
    maps: &[SwitchMap],
    vlan_names: &BTreeMap<u16, String>,
    colored: bool,
    link_topo: TopoFormat,
    vlan_topo: TopoFormat,
) -> String {
    let mut out = String::new();
    for (i, sw) in maps.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let name = sw.name.as_deref().unwrap_or("unnamed switch");
        let unexpected = sw.ports.iter().filter(|p| p.is_mismatch(sw.up)).count();
        let mut summary = summary(&sw.ports);
        if unexpected > 0 {
            summary.push_str(&format!(", {unexpected} unexpected"));
        }
        let title = if sw.up {
            format!("{} ({}) — {}", name, sw.address, summary)
        } else {
            let down = if colored {
                paint(Some(ansi::RED), "DOWN")
            } else {
                "DOWN".to_string()
            };
            format!(
                "{} ({}) — {}: {}",
                name,
                sw.address,
                down,
                sw.error.as_deref().unwrap_or("probe failed")
            )
        };
        out.push_str(&title);
        out.push('\n');
        if sw.ports.is_empty() {
            out.push_str("  ( no port data )\n");
            continue;
        }
        out.push_str(&grid(&sw.ports, sw.up, colored));
        for line in legend(&sw.ports) {
            out.push_str("  ");
            out.push_str(&line);
            out.push('\n');
        }
        if let Some(section) = vlan_section(sw) {
            out.push('\n');
            out.push_str(&section);
        }
    }
    let link_section = topology(maps, colored, link_topo);
    let vlan_section = vlan_topology(maps, vlan_names, colored, vlan_topo);
    if let Some(section) = &link_section {
        out.push('\n');
        out.push_str(section);
    }
    if let Some(section) = &vlan_section {
        out.push('\n');
        out.push_str(section);
    }
    out.push('\n');
    let mut footer = String::from(
        "port cell: port number / speed + duplex ( f: full, h: half )\n\
         \u{2014} down: link down, ??? : unknown or switch down\n\
         \u{2014} ! : differs from the expected speed / duplex of the config file",
    );
    if maps.iter().any(|m| m.ports.iter().any(|p| p.allow_down)) {
        footer.push_str(
            "\n\u{2014} allow_down: a down link is not marked as unexpected ( the port may be \
             powered off, e.g. a notebook at night )",
        );
    }
    if maps.iter().any(|m| m.ports.iter().any(|p| p.unused)) {
        footer.push_str(
            "\n\u{2014} unused: the port is marked unused in the config file ( a free port: a \
             down link is the expected state, an up link is unexpected )",
        );
    }
    if link_section.is_some() || vlan_section.is_some() {
        footer.push_str(
            "\n\u{2014} * : external link ( a device outside the switch set, e.g. a router or a WLAN access point )",
        );
    }
    if vlan_section.is_some() {
        footer.push_str(
            "\n\u{2014} vlan topology: U = untagged member ( the VLAN of the untagged frames, i.e. the end devices of the port ), T = tagged member ( a trunk or uplink that carries the VLAN ), ( pvid ) = the VLAN is the port VLAN ID of the port",
        );
        footer.push_str(
            "\n\u{2014} ! : the member ports of the VLAN are not connected into one segment over the uplinks that carry the VLAN ( the segments are listed below the VLAN )",
        );
    }
    if maps
        .iter()
        .any(|m| m.vlan.as_ref().is_some_and(has_vlan_table))
    {
        footer.push_str(
            "\n\u{2014} vlans: pvid = the VLAN of the untagged frames ( the VLAN the port is \
             connected to ), untagged = the member VLANs carried without an 802.1Q tag, \
             tagged = the member VLANs carried with an 802.1Q tag",
        );
        if maps
            .iter()
            .any(|m| m.ports.iter().any(|p| p.has_vlan_expectation()))
        {
            footer
                .push_str(" ; ! = differs from the expected VLAN configuration of the config file");
        }
    }
    footer.push('\n');
    out.push_str(&footer);
    if colored {
        out.push_str(&format!(
            "colors: {}green{} 1G, {}bright green{} 10G, {}yellow{} 100M, \
             {}bright yellow{} 10M, {}red{} link down\n",
            ansi::GREEN,
            ansi::RESET,
            ansi::BRIGHT_GREEN,
            ansi::RESET,
            ansi::YELLOW,
            ansi::RESET,
            ansi::BRIGHT_YELLOW,
            ansi::RESET,
            ansi::RED,
            ansi::RESET
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::map::PortMap;
    use crate::core::stats::{Duplex, Link};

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

    #[test]
    fn test_render_up_switch() {
        let ports = vec![
            port(
                1,
                Some(Link::Speed1Gbps),
                Some(Duplex::Full),
                Some("PC Philipp"),
            ),
            port(2, Some(Link::None), None, Some("frei")),
            port(3, Some(Link::Speed100Mbps), Some(Duplex::Half), None),
        ];
        let sw = SwitchMap {
            name: Some("switch-1".to_string()),
            address: "192.168.88.11".to_string(),
            up: true,
            error: None,
            ports,
            vlan: None,
            vlan_error: None,
        };
        let out = render_with(
            &[sw],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        assert!(
            out.contains("switch-1 (192.168.88.11) — 2/3 ports up ( 1x100M, 1x1G )"),
            "{}",
            out
        );
        assert!(out.contains("1  PC Philipp"), "{}", out);
        assert!(out.contains("2  frei"), "{}", out);
        assert!(out.contains("down"), "{}", out);
        assert!(out.contains("100M/h"), "{}", out);
    }

    #[test]
    fn test_render_down_switch() {
        let sw = SwitchMap {
            name: Some("switch-2".to_string()),
            address: "192.168.88.12".to_string(),
            up: false,
            error: Some("no response from 192.168.88.12".to_string()),
            ports: vec![port(1, None, None, Some("WLAN AP"))],
            vlan: None,
            vlan_error: None,
        };
        let out = render_with(
            &[sw],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        assert!(
            out.contains("switch-2 (192.168.88.12) — DOWN: no response from 192.168.88.12"),
            "{}",
            out
        );
        assert!(out.contains("???"), "{}", out);
        assert!(out.contains("1  WLAN AP"), "{}", out);
    }

    #[test]
    fn test_render_multiple_switches_and_unnamed_ports() {
        let sw1 = SwitchMap {
            name: None,
            address: "192.168.88.13".to_string(),
            up: true,
            error: None,
            ports: vec![port(1, Some(Link::Speed10Mbps), Some(Duplex::Half), None)],
            vlan: None,
            vlan_error: None,
        };
        let sw2 = SwitchMap {
            name: Some("b".to_string()),
            address: "10.0.0.2".to_string(),
            up: false,
            error: None,
            ports: Vec::new(),
            vlan: None,
            vlan_error: None,
        };
        let out = render_with(
            &[sw1, sw2],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        // The unnamed target falls back to a generic title, the switch
        // without port data is reported in one line.
        assert!(out.contains("unnamed switch (192.168.88.13)"), "{}", out);
        assert!(out.contains("10M/h"), "{}", out);
        assert!(out.contains("b (10.0.0.2) — DOWN"), "{}", out);
        assert!(out.contains("( no port data )"), "{}", out);
    }

    #[test]
    fn test_render_counts_unexpected_ports() {
        let ports = vec![
            expected(
                1,
                Some(Link::Speed1Gbps),
                Some(Duplex::Full),
                Some(10000.0),
                None,
            ),
            expected(
                2,
                Some(Link::Speed1Gbps),
                Some(Duplex::Full),
                Some(1000.0),
                None,
            ),
        ];
        let sw = SwitchMap {
            name: Some("m".to_string()),
            address: "10.0.0.2".to_string(),
            up: true,
            error: None,
            ports,
            vlan: None,
            vlan_error: None,
        };
        let out = render_with(
            &[sw],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        assert!(
            out.contains("m (10.0.0.2) — 2/2 ports up ( 2x1G ), 1 unexpected"),
            "{}",
            out
        );
    }

    #[test]
    fn test_render_allow_down_not_unexpected() {
        // A down port marked allow_down is not counted as unexpected and
        // the port name carries the allow_down note.
        let ports = vec![
            port(
                1,
                Some(Link::Speed1Gbps),
                Some(Duplex::Full),
                Some("server"),
            ),
            PortMap {
                name: Some("notebook".to_string()),
                allow_down: true,
                ..expected(2, Some(Link::None), None, Some(1000.0), None)
            },
        ];
        let sw = SwitchMap {
            name: Some("m".to_string()),
            address: "10.0.0.3".to_string(),
            up: true,
            error: None,
            ports,
            vlan: None,
            vlan_error: None,
        };
        let out = render_with(
            &[sw],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        let title = out.lines().next().unwrap();
        assert!(title.contains("1/2 ports up ( 1x1G )"), "{}", title);
        // The down port is not counted as unexpected ( the title carries
        // no "unexpected" count; the footer explains the allow_down note
        // instead ).
        assert!(!title.contains("unexpected"), "{}", title);
        // No mismatch marker on the port cell ( "!down" ).
        assert!(!out.contains("!down"), "{}", out);
        assert!(out.contains("2  notebook ( allow_down )"), "{}", out);
        assert!(
            out.contains("allow_down: a down link is not marked as unexpected"),
            "{}",
            out
        );
    }
}
