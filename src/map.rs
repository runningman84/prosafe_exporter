//! One-shot port map ( the `--map` option ): probes the link state
//! ( speed / duplex ) of every target once, renders an ASCII art map of
//! the ports ( which port is connected and at which speed ) to stdout and
//! exits. The web server is not started.
//!
//! The port names from the config file are shown below the port table, so
//! the map doubles as a quick check of the physical port allocation.
//!
//! Ports that carry an `uplink` annotation in the config file are
//! additionally shown as a topology section: the interconnect links
//! ( between the switches or to an external device, e.g. a router or a
//! WLAN access point ), with the link state of every end. The topology
//! is described as a Mermaid flowchart and the section renders it as an
//! ASCII art map ( the default, via selkie ), or prints the description
//! as a Mermaid or a Graphviz DOT graph ( --map.topo ), so that a
//! dedicated renderer ( GitHub, GitLab, mermaid.live, `dot`, ... ) can
//! draw the map as well.
//!
//! The VLAN configuration of the switches ( the engine mode and, for
//! every port, the PVID and the untagged / tagged VLANs ) is probed as
//! well and shown in a VLAN table per switch ( the --map.vlan option
//! skips the probe ).

use crate::config::{Target, Uplink};
use crate::prosafe_switch::{engine_text, Duplex, Link, ProSafeSwitch, VlanStats};
use clap::ValueEnum;
use log::warn;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------------------------------------------------
// Data
// ---------------------------------------------------------------------------------------------------------------------

/// The format of the topology section of the --map output ( the
/// --map.topo option ).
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
    /// used for the topology section of the map.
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
                    && (self.expected_speed_mbps.is_some()
                        || self.expected_duplex.is_some())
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
    /// down, the VLAN probe is disabled ( --map.vlan ) or it failed.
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
/// the targets ).
pub fn probe_targets(
    targets: &[Target],
    nsdp_listen_port: u16,
    probe_timeout: Duration,
    probe_vlan: bool,
) -> Vec<SwitchMap> {
    targets
        .iter()
        .map(|t| probe_target(t, nsdp_listen_port, probe_timeout, probe_vlan))
        .collect()
}

/// Probe the link state ( and, when `probe_vlan`, the VLAN configuration
/// ) of a single target.
fn probe_target(
    target: &Target,
    nsdp_listen_port: u16,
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
        let finder = ProSafeSwitch::new(host, "*", nsdp_listen_port, probe_timeout);
        match finder.find_iface(probe_timeout, Some(deadline)) {
            Ok(iface) => ProSafeSwitch::new(host, &iface, nsdp_listen_port, probe_timeout),
            Err(x) => {
                warn!("map: {}: {}", target.address, x);
                return down_switch(target, x.to_string());
            }
        }
    } else {
        ProSafeSwitch::new(host, if_name.unwrap(), nsdp_listen_port, probe_timeout)
    };

    match sw.speed_stat() {
        Ok(stats) => {
            // The VLAN configuration ( engine mode, PVIDs, membership ):
            // a failed probe degrades to missing VLAN data, the link
            // state map is still shown.
            let (vlan, vlan_error) = if probe_vlan {
                match sw.vlan_stat() {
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
                    allow_down: target.ports.get(&s.port_no).map(|p| p.allow_down).unwrap_or(false),
                    unused: target.ports.get(&s.port_no).map(|p| p.unused).unwrap_or(false),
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

/// Probe every target, print the ASCII map to stdout and return the exit
/// code ( 0 when every switch answered, 1 when at least one is down ).
///
/// `colored` controls the ANSI colors of the port states ( see the
/// --map.color option: auto is " TTY and no NO_COLOR " ), `topo` the
/// format of the topology section ( see TopoFormat, the --map.topo
/// option ) and `probe_vlan` probes the VLAN configuration of the
/// switches for the VLAN tables ( the --map.vlan option ).
pub fn run(
    targets: &[Target],
    nsdp_listen_port: u16,
    probe_timeout: Duration,
    colored: bool,
    topo: TopoFormat,
    probe_vlan: bool,
) -> i32 {
    let maps = probe_targets(targets, nsdp_listen_port, probe_timeout, probe_vlan);
    print!("{}", render_with(&maps, colored, topo));
    if maps.iter().all(|m| m.up) {
        0
    } else {
        1
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------------------------------------------------

/// The ANSI escape codes of the port state colors. The colors use fixed
/// 256-color values ( exact RGB ) instead of the basic 16 ANSI colors:
/// the terminal theme can recolor those ( e.g. plain green can look
/// bluish on some themes ), the 256-color values look the same on every
/// terminal.
mod ansi {
    pub const GREEN: &str = "\u{1b}[38;5;42m"; // #00d700
    pub const BRIGHT_GREEN: &str = "\u{1b}[38;5;46m"; // #00ff00
    pub const YELLOW: &str = "\u{1b}[38;5;220m"; // #d7d700
    pub const BRIGHT_YELLOW: &str = "\u{1b}[38;5;226m"; // #ffff00
    pub const RED: &str = "\u{1b}[38;5;196m"; // #ff0000
    pub const RESET: &str = "\u{1b}[0m";
}

/// The ANSI color of a port state ( None: no color, e.g. unknown ).
fn state_color(link: Option<Link>) -> Option<&'static str> {
    match link {
        None | Some(Link::Unknown) => None,
        Some(Link::None) => Some(ansi::RED),
        Some(Link::Speed10Mbps) => Some(ansi::BRIGHT_YELLOW),
        Some(Link::Speed100Mbps) => Some(ansi::YELLOW),
        Some(Link::Speed1Gbps) => Some(ansi::GREEN),
        Some(Link::Speed10Gbps) => Some(ansi::BRIGHT_GREEN),
    }
}

/// Wrap `text` in ANSI color escapes ( when `color` is given ).
fn paint(color: Option<&str>, text: &str) -> String {
    match color {
        Some(c) => format!("{c}{text}{}", ansi::RESET),
        None => text.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------------------------------------------------

/// Render the map of every switch as ASCII art ( `colored`: use ANSI
/// colors for the port states, the colors only make sense on a TTY,
/// `topo`: the format of the topology section, see TopoFormat ).
pub fn render_with(maps: &[SwitchMap], colored: bool, topo: TopoFormat) -> String {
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
    let topo_section = topology(&maps, colored, topo);
    if let Some(section) = &topo_section {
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
    if topo_section.is_some() {
        footer.push_str(
            "\n\u{2014} * : external link ( a device outside the switch set, e.g. a router or a WLAN access point )",
        );
    }
    if maps.iter().any(|m| m.vlan.as_ref().is_some_and(has_vlan_table)) {
        footer.push_str(
            "\n\u{2014} vlans: pvid = the VLAN of the untagged frames ( the VLAN the port is \
             connected to ), untagged = the member VLANs carried without an 802.1Q tag, \
             tagged = the member VLANs carried with an 802.1Q tag",
        );
        if maps.iter().any(|m| m.ports.iter().any(|p| p.has_vlan_expectation())) {
            footer.push_str(
                " ; ! = differs from the expected VLAN configuration of the config file",
            );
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

// ---------------------------------------------------------------------------------------------------------------------
// Web rendering
// ---------------------------------------------------------------------------------------------------------------------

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

/// A one line summary of the port states ( e.g. "15/16 ports up (
/// 12x1G, 3x10G ) " ).
fn summary(ports: &[PortMap]) -> String {
    let up = ports
        .iter()
        .filter(|p| matches!(p.link, Some(l) if l != Link::None && l != Link::Unknown))
        .count();
    let mut counts: Vec<String> = Vec::new();
    for (link, text) in [
        (Link::Speed10Mbps, "10M"),
        (Link::Speed100Mbps, "100M"),
        (Link::Speed1Gbps, "1G"),
        (Link::Speed10Gbps, "10G"),
    ] {
        let n = ports.iter().filter(|p| p.link == Some(link)).count();
        if n > 0 {
            counts.push(format!("{n}x{text}"));
        }
    }
    if counts.is_empty() {
        format!("{up}/{} ports up", ports.len())
    } else {
        format!("{}/{} ports up ( {} )", up, ports.len(), counts.join(", "))
    }
}

/// The port table: one column per port, the port number in the first row
/// and the link state ( speed + duplex, with a "!" prefix when the state
/// differs from the expectation of the config file ) in the second.
fn grid(ports: &[PortMap], switch_up: bool, colored: bool) -> String {
    const W: usize = 8; // inner width of one port cell
    let n = ports.len();

    let rule = |first: char, mid: char, last: char| {
        let mut line = String::with_capacity(2 + n * (W + 1));
        for i in 0..n {
            line.push(if i == 0 { first } else { mid });
            line.push_str(&"─".repeat(W));
        }
        line.push(last);
        line
    };

    let row = |cells: &[String]| {
        let mut line = String::with_capacity(2 + n * (W + 1));
        for c in cells {
            line.push('│');
            line.push_str(&fit(c, W));
        }
        line.push('│');
        line
    };
    let state_row = |ports: &[PortMap], switch_up: bool, colored: bool| {
        let cells: Vec<String> = ports
            .iter()
            .map(|p| {
                let mut text = state_text(p);
                if p.is_mismatch(switch_up) {
                    text.insert(0, '!');
                }
                paint(if colored { state_color(p.link) } else { None }, &fit(&text, W))
            })
            .collect();
        let mut line = String::with_capacity(2 + n * (W + 1));
        for c in cells {
            line.push('│');
            line.push_str(&c);
        }
        line.push('│');
        line
    };

    let mut out = String::new();
    out.push_str(&rule('┌', '┬', '┐'));
    out.push('\n');
    let numbers: Vec<String> = ports.iter().map(|p| p.port.to_string()).collect();
    out.push_str(&row(&numbers));
    out.push('\n');
    out.push_str(&rule('├', '┼', '┤'));
    out.push('\n');
    out.push_str(&state_row(ports, switch_up, colored));
    out.push('\n');
    out.push_str(&rule('└', '┴', '┘'));
    out.push('\n');
    out
}

/// The second line of a port cell: the link state as "speed/duplex" (
/// "down" for a down link, "???" when the state is unknown ).
fn state_text(p: &PortMap) -> String {
    let (base, duplex) = match p.link {
        None => return "???".to_string(),
        Some(Link::None) => return "down".to_string(),
        Some(Link::Speed10Mbps) => ("10M", p.duplex),
        Some(Link::Speed100Mbps) => ("100M", p.duplex),
        Some(Link::Speed1Gbps) => ("1G", p.duplex),
        Some(Link::Speed10Gbps) => ("10G", p.duplex),
        Some(Link::Unknown) => return "???".to_string(),
    };
    match duplex {
        Some(Duplex::Full) => format!("{base}/f"),
        Some(Duplex::Half) => format!("{base}/h"),
        None => base.to_string(),
    }
}

/// The legend below the table: the configured port names, wrapped into a
/// few columns ( column-major, so the port numbers ascend from top to
/// bottom ).
fn legend(ports: &[PortMap]) -> Vec<String> {
    let entries: Vec<String> = ports
        .iter()
        .filter(|p| p.name.is_some())
        .map(|p| {
            let name = p.name.as_ref().unwrap();
            let mut suffix = String::new();
            if p.allow_down {
                suffix.push_str(" ( allow_down )");
            }
            if p.unused {
                suffix.push_str(" ( unused )");
            }
            format!("{:>2}  {}{}", p.port, name, suffix)
        })
        .collect();
    if entries.is_empty() {
        return Vec::new();
    }

    const TARGET_WIDTH: usize = 100;
    let col_width = entries.iter().map(|e| e.chars().count()).max().unwrap() + 2;
    let cols = (TARGET_WIDTH / col_width).clamp(1, entries.len());
    let rows = entries.len().div_ceil(cols);

    (0..rows)
        .map(|r| {
            let mut line = String::new();
            for c in 0..cols {
                let idx = r + c * rows;
                if idx < entries.len() {
                    let e = &entries[idx];
                    line.push_str(e);
                    let pad = col_width.saturating_sub(e.chars().count());
                    line.push_str(&" ".repeat(pad));
                }
            }
            line.trim_end().to_string()
        })
        .collect()
}

/// Center `text` in a cell of `width` columns ( padded with spaces ).
fn fit(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        // Does not fit ( cannot happen with the current cell contents );
        // keep the first `width` columns.
        text.chars().take(width).collect()
    } else {
        let left = (width - len) / 2;
        let mut s = " ".repeat(left);
        s.push_str(text);
        s.push_str(&" ".repeat(width - len - left));
        s
    }
}

/// Left-align `text` in a field of `width` columns ( padded with spaces,
/// truncated when longer ).
fn pad_left(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        text.chars().take(width).collect()
    } else {
        let mut s = text.to_string();
        s.push_str(&" ".repeat(width - len));
        s
    }
}

/// Right-align `text` in a field of `width` columns ( padded with spaces,
/// truncated when longer ).
fn pad_right(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        text.chars().take(width).collect()
    } else {
        let mut s = " ".repeat(width - len);
        s.push_str(text);
        s
    }
}

/// Truncate `text` to `max` columns, marking the truncation with an
/// ellipsis ( unchanged when it fits ).
fn truncate(text: &str, max: usize) -> String {
    let len = text.chars().count();
    if len <= max {
        text.to_string()
    } else if max == 0 {
        String::new()
    } else {
        let mut s: String = text.chars().take(max - 1).collect();
        s.push('\u{2026}');
        s
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// VLAN
// ---------------------------------------------------------------------------------------------------------------------

/// The VLAN view of one port, derived from the VLAN configuration of
/// the switch: the PVID ( the VLAN of the untagged frames, i.e. the VLAN
/// the port is "in" ) and the member VLANs, split into the ones carried
/// without an 802.1Q tag ( the "untagged" VLANs, the "U" cell state of
/// the Netgear UI ) and the ones carried with an 802.1Q tag ( the
/// "tagged" VLANs, the "T" cell state ).
struct PortVlans {
    /// The port VLAN ID ( None: not reported ).
    pvid: Option<u16>,
    /// The member VLANs carried without an 802.1Q tag ( the "untagged"
    /// VLANs of the port ), sorted ascending.
    untagged: Vec<u16>,
    /// The member VLANs carried with an 802.1Q tag ( the "tagged" VLANs
    /// of the port; empty for the port-based VLAN engines, which have no
    /// tagged ports ), sorted ascending.
    tagged: Vec<u16>,
}

/// The VLAN view of one port ( all unknown when the switch has no VLAN
/// data ).
fn port_vlans(vlan: &Option<VlanStats>, port: u8) -> PortVlans {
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
fn has_vlan_table(v: &VlanStats) -> bool {
    v.engine != Some(0)
}

/// Format a list of VLAN IDs as "1, 100, 200" ( "\u{2014}" when empty ).
fn vlans_text(vlans: &[u16]) -> String {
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

/// The VLAN section of the map output ( one per switch with VLAN data ):
/// the engine mode and a table with, for every port, the PVID ( the VLAN
/// of the untagged frames ), the untagged VLANs ( the member VLANs
/// carried without an 802.1Q tag ) and the tagged ones ( carried with an
/// 802.1Q tag ). The table shows the configured ( static ) VLAN setup of
/// the switch, not the live per-link state. Returns None when the switch
/// has no VLAN data ( and
/// the VLAN probe did not fail either, in which case the failure is
/// reported in one line; the details are in the log at the warn level ).
fn vlan_section(sw: &SwitchMap) -> Option<String> {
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
                                || v.untagged == p.expected_untagged_vlans
                        ),
                        mark(
                            vlans_text(&v.tagged),
                            p.expected_tagged_vlans.is_empty()
                                || v.tagged == p.expected_tagged_vlans
                        ),
                    )
                })
                .collect();

            // The width of every column: at least the width of the header
            // cell ( and 4 for the port and PVID columns, so that single
            // digits do not squeeze the column ).
            let width = |idx: usize, min: usize| {
                raw.iter()
                    .map(|r| match idx {
                        0 => &r.0,
                        1 => &r.1,
                        2 => &r.2,
                        3 => &r.3,
                        _ => &r.4,
                    }
                    .chars()
                    .count())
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
            if matches!(v.engine, Some(1 | 2 | 3 | 4)) && v.memberships.is_empty() {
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

// ---------------------------------------------------------------------------------------------------------------------
// Topology
// ---------------------------------------------------------------------------------------------------------------------

/// One end of a topology link: a port of a named switch.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Endpoint {
    /// The name of the switch ( the switch name from the config file ).
    switch: String,
    /// The port number.
    port: u8,
}

impl Endpoint {
    /// The label of the endpoint ( e.g. "switch-1:14" ).
    fn label(&self) -> String {
        format!("{}:{}", self.switch, self.port)
    }
}

/// One interconnect link of the topology, from an `uplink` annotation of
/// the config file: `peer` is Some for an internal link ( between two
/// switches of the config file, with the smaller endpoint on the left )
/// and `device` is Some for an external link ( to a device outside the
/// set of switches, e.g. a router or a WLAN access point ).
#[derive(Debug)]
struct TopologyLink {
    /// The first endpoint ( on the left of the output ).
    a: Endpoint,
    /// The peer endpoint ( internal links only ).
    peer: Option<Endpoint>,
    /// The name of the external device ( external links only ).
    device: Option<String>,
}

/// Collect the interconnect links from the `uplink` annotations of the
/// config file. A link annotated on both ends is listed only once ( the
/// annotations are validated to agree ); the endpoints of an internal
/// link are sorted so that the output order is stable. The links are
/// sorted by their first endpoint.
fn collect_links(maps: &[SwitchMap]) -> Vec<TopologyLink> {
    let mut links: Vec<TopologyLink> = Vec::new();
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
                Uplink::External { device } => links.push(TopologyLink {
                    a,
                    peer: None,
                    device: Some(device.clone()),
                }),
                Uplink::Internal { switch, port } => {
                    let b = Endpoint {
                        switch: switch.clone(),
                        port: *port,
                    };
                    let (first, second) = if a <= b {
                        (a, b)
                    } else {
                        (b, a)
                    };
                    if seen.insert((first.clone(), second.clone())) {
                        links.push(TopologyLink {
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

/// The link state of one end of a topology link: the state text ( the
/// same format as the port cells, prefixed with "!" when the state
/// differs from the expectation of the config file, or "???" when the
/// switch or the port is unknown ) and the link ( for the color ).
fn endpoint_state(maps: &[SwitchMap], ep: &Endpoint) -> (String, Option<Link>) {
    let Some(sw) = maps.iter().find(|m| m.name.as_deref() == Some(ep.switch.as_str())) else {
        return ("???".to_string(), None);
    };
    let Some(p) = sw.ports.iter().find(|p| p.port == ep.port) else {
        return ("???".to_string(), None);
    };
    let mut text = state_text(p);
    if p.is_mismatch(sw.up) {
        text.insert(0, '!');
    }
    (text, p.link)
}

/// The link state of one end of a topology link: the same format
/// ( speed + duplex ), colors and `!` mismatch markers as the port cells
/// of the map, or "???" when the switch or the port is unknown.
fn endpoint_cell(maps: &[SwitchMap], ep: &Endpoint, colored: bool) -> String {
    const W: usize = 8; // width of one state cell ( as in the port grid )
    let (text, link) = endpoint_state(maps, ep);
    paint(if colored { state_color(link) } else { None }, &fit(&text, W))
}

/// The topology section of the map output: the interconnect links from
/// the `uplink` annotations of the config file, in the format given by
/// `topo` ( see TopoFormat ): the ASCII art map ( the default ), the
/// plain link list, the Mermaid flowchart, the Graphviz DOT graph or
/// the list plus both descriptions. Every form carries the state of
/// every end with the same format and "!" mismatch markers as the port
/// cells, so a broken or degraded uplink stands out. Returns None when
/// no uplink is configured.
fn topology(maps: &[SwitchMap], colored: bool, topo: TopoFormat) -> Option<String> {
    let links = collect_links(maps);
    if links.is_empty() {
        return None;
    }

    let internal = links.iter().filter(|l| l.peer.is_some()).count();
    let external = links.len() - internal;

    let mut out = String::new();
    out.push_str(&format!(
        "topology: {internal} internal link(s), {external} external link(s)\n"
    ));

    match topo {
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

/// The plain link list of the topology section ( the `list` format ):
/// one line per interconnect link, grouped into internal links ( between
/// the switches of the config file ) and external links ( to a device
/// outside the set of switches, marked with a leading `*` ).
fn topology_list(links: &[TopologyLink], maps: &[SwitchMap], colored: bool) -> String {
    let internal: Vec<&TopologyLink> = links.iter().filter(|l| l.peer.is_some()).collect();
    let external: Vec<&TopologyLink> = links.iter().filter(|l| l.peer.is_none()).collect();

    let mut out = String::new();
    if !internal.is_empty() {
        let w_left = internal.iter().map(|l| l.a.label().chars().count()).max().unwrap();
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
        let w_left = external.iter().map(|l| l.a.label().chars().count()).max().unwrap();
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
            line.push_str(&pad_left(&format!("*{}", l.device.as_ref().unwrap()), w_right));
            line.push_str("  ");
            line.push_str(&endpoint_cell(maps, &l.a, colored));
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }

    out
}

/// The topology as an ASCII art map: the Mermaid description rendered
/// by selkie ( box-drawing characters for the nodes, braille dots for
/// the edge routing; pipe friendly, works in every terminal ). When the
/// rendering fails, the plain link list is returned instead.
fn topo_ascii(maps: &[SwitchMap], colored: bool, links: &[TopologyLink]) -> String {
    let mermaid = mermaid_graph(links, maps);
    let ascii = match selkie::render_text_ascii(&mermaid) {
        Ok(ascii) => ascii,
        Err(e) => {
            warn!(
                "map: failed to render the topology map ( {e} ): falling back to the link list"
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

/// One node of the topology graph ( a switch or an external device ),
/// in the order the graph formats emit them: the switches ( in the
/// order of the maps ) first, then the external devices ( in the order
/// of first appearance of their links ).
#[derive(Debug)]
struct GraphNode {
    /// The label of the node ( the switch name, or the name of the
    /// external device with a leading `*` ).
    label: String,
    /// True for an external device ( a device outside the switch set ).
    external: bool,
}

/// The nodes of the topology graph: every switch that is an end of at
/// least one link and every external device the links point to.
fn graph_nodes(links: &[TopologyLink], maps: &[SwitchMap]) -> Vec<GraphNode> {
    let mut nodes: Vec<GraphNode> = Vec::new();
    for sw in maps {
        let Some(name) = sw.name.as_deref() else {
            continue;
        };
        let linked = links.iter().any(|l| {
            l.a.switch == name || l.peer.as_ref().is_some_and(|p| p.switch == name)
        });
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

/// The edge label of a topology link for the graph formats ( the ASCII
/// map, mermaid, dot ): the state of the end(s) ( the same text as the
/// port cells, including the "!" mismatch markers ) and the port
/// number(s), e.g. "1G/f (15↔8)" for an internal link and "100M/f (2)"
/// for an external link. The states of both ends of an internal link
/// are joined with "↔" when they differ.
fn link_label(l: &TopologyLink, maps: &[SwitchMap]) -> String {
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

/// The label of the node a link points to ( the name of the peer switch
/// for an internal link, the name of the external device with a leading
/// `*` for an external link ).
fn link_peer_label(l: &TopologyLink) -> String {
    match &l.peer {
        Some(peer) => peer.switch.clone(),
        None => format!("*{}", l.device.as_deref().unwrap()),
    }
}

/// Escape a string for a quoted label of a Mermaid graph.
fn mermaid_escape(text: &str) -> String {
    text.replace('"', "&quot;")
}

/// The topology as a Mermaid flowchart: the switches and external
/// devices ( a leading `*` marks the external devices, which are styled
/// with a dashed border ) and one edge per interconnect link with the
/// label of the link ( see link_label ). The text can be pasted into a
/// Markdown document; GitHub, GitLab and mermaid.live render it as a
/// diagram.
fn mermaid_graph(links: &[TopologyLink], maps: &[SwitchMap]) -> String {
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

/// The topology as a Graphviz DOT graph: the switches ( filled boxes )
/// and the external devices ( dashed ellipses, a leading `*` in the
/// name ) and one edge per interconnect link with the label of the
/// link ( see link_label ). Render with
/// `dot -Tsvg prosafe-topology.dot -o prosafe-topology.svg`.
fn dot_graph(links: &[TopologyLink], maps: &[SwitchMap]) -> String {
    let nodes = graph_nodes(links, maps);

    let mut out = String::new();
    out.push_str("// prosafe topology ( generated by prosafe_exporter --map )\n");
    out.push_str("// Render with: dot -Tsvg prosafe-topology.dot -o prosafe-topology.svg\n");
    out.push_str("graph prosafe_topology {\n");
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
    use crate::prosafe_switch::{VlanMembership, VlanPvid};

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

    #[test]
    fn test_state_text() {
        assert_eq!(
            state_text(&port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None)),
            "1G/f"
        );
        assert_eq!(
            state_text(&port(1, Some(Link::Speed100Mbps), Some(Duplex::Half), None)),
            "100M/h"
        );
        assert_eq!(
            state_text(&port(1, Some(Link::Speed10Gbps), Some(Duplex::Full), None)),
            "10G/f"
        );
        assert_eq!(
            state_text(&port(1, Some(Link::None), None, None)),
            "down"
        );
        assert_eq!(state_text(&port(1, None, None, None)), "???");
        assert_eq!(
            state_text(&port(1, Some(Link::Unknown), None, None)),
            "???"
        );
    }

    #[test]
    fn test_summary() {
        let ports = vec![
            port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None),
            port(2, Some(Link::Speed10Gbps), Some(Duplex::Full), None),
            port(3, Some(Link::Speed10Gbps), Some(Duplex::Full), None),
            port(4, Some(Link::None), None, None),
            port(5, None, None, None),
        ];
        assert_eq!(summary(&ports), "3/5 ports up ( 1x1G, 2x10G )");
        assert_eq!(summary(&[port(1, Some(Link::None), None, None)]), "0/1 ports up");
    }

    #[test]
    fn test_fit() {
        assert_eq!(fit("1G/f", 8), "  1G/f  ");
        assert_eq!(fit("100M/h", 8), " 100M/h ");
        assert_eq!(fit("16", 8), "   16   ");
        // Overflow: truncated to the cell width.
        assert_eq!(fit("abcdefghi", 8), "abcdefgh");
    }

    #[test]
    fn test_grid_alignment() {
        let ports = vec![
            port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None),
            port(2, Some(Link::None), None, None),
            port(16, Some(Link::Speed10Gbps), Some(Duplex::Full), None),
        ];
        let grid = grid(&ports, false, false);
        let lines: Vec<&str> = grid.lines().collect();
        assert_eq!(lines.len(), 5);
        // Every line has the same width ( 3 cells of 8 columns ).
        let width = lines[0].chars().count();
        for line in &lines {
            assert_eq!(line.chars().count(), width, "misaligned line: {}", line);
        }
        assert!(grid.contains("│  1G/f  │"), "{}", grid);
        assert!(grid.contains("│  down  │"), "{}", grid);
        assert!(grid.contains("│ 10G/f  │"), "{}", grid);
        assert!(grid.contains("│   16   │"), "{}", grid);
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
        let out = render_with(&[sw], false, TopoFormat::List);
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
        let out = render_with(&[sw], false, TopoFormat::List);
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
        let out = render_with(&[sw1, sw2], false, TopoFormat::List);
        // The unnamed target falls back to a generic title, the switch
        // without port data is reported in one line.
        assert!(out.contains("unnamed switch (192.168.88.13)"), "{}", out);
        assert!(out.contains("10M/h"), "{}", out);
        assert!(out.contains("b (10.0.0.2) — DOWN"), "{}", out);
        assert!(out.contains("( no port data )"), "{}", out);
    }

    #[test]
    fn test_state_color() {
        assert_eq!(state_color(None), None);
        assert_eq!(state_color(Some(Link::Unknown)), None);
        assert_eq!(state_color(Some(Link::None)), Some(ansi::RED));
        assert_eq!(state_color(Some(Link::Speed10Mbps)), Some(ansi::BRIGHT_YELLOW));
        assert_eq!(state_color(Some(Link::Speed100Mbps)), Some(ansi::YELLOW));
        assert_eq!(state_color(Some(Link::Speed1Gbps)), Some(ansi::GREEN));
        assert_eq!(state_color(Some(Link::Speed10Gbps)), Some(ansi::BRIGHT_GREEN));
    }

    #[test]
    fn test_is_mismatch() {
        // No expectations: never a mismatch.
        assert!(!port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None).is_mismatch(true));

        // Speed mismatch ( 100M observed, 1G expected ).
        assert!(expected(1, Some(Link::Speed100Mbps), Some(Duplex::Full), Some(1000.0), None).is_mismatch(true));
        // Speed match.
        assert!(!expected(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some(1000.0), None).is_mismatch(true));

        // Duplex mismatch ( full observed, half expected ), speed matches.
        assert!(expected(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some(1000.0), Some(Duplex::Half)).is_mismatch(true));
        // Duplex match.
        assert!(!expected(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some(1000.0), Some(Duplex::Full)).is_mismatch(true));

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
        let up_slow = allowed_down(1, Some(Link::Speed100Mbps), Some(Duplex::Full), Some(1000.0), None);
        assert!(up_slow.is_mismatch(true));
        let up_ok = allowed_down(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some(1000.0), None);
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
    fn test_grid_mismatch_marker() {
        let ports = vec![
            expected(1, Some(Link::Speed100Mbps), Some(Duplex::Full), Some(1000.0), None),
            expected(2, Some(Link::Speed1Gbps), Some(Duplex::Full), Some(1000.0), None),
        ];
        let g = grid(&ports, true, false);
        assert!(g.contains("│!100M/f │"), "{}", g);
        assert!(g.contains("│  1G/f  │"), "{}", g);

        // Without observed data ( link: None, e.g. the switch is down )
        // nothing is marked, even with expectations set.
        let down_ports = vec![
            expected(1, None, None, Some(1000.0), None),
            expected(2, None, None, Some(1000.0), None),
        ];
        let g = grid(&down_ports, false, false);
        assert!(!g.contains("!"), "{}", g);
    }

    #[test]
    fn test_render_with_color() {
        let ports = vec![
            port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None),
            port(2, Some(Link::Speed100Mbps), Some(Duplex::Full), None),
            port(3, Some(Link::None), None, None),
        ];
        let sw = SwitchMap {
            name: Some("c".to_string()),
            address: "10.0.0.1".to_string(),
            up: true,
            error: None,
            ports,
            vlan: None,
            vlan_error: None,
        };

        let colored = render_with(&[sw.clone()], true, TopoFormat::List);
        // The cells carry the color of their state ( centered text
        // between the escape sequences ).
        assert!(colored.contains(&format!("{}  1G/f  {}", ansi::GREEN, ansi::RESET)), "{}", colored);
        assert!(colored.contains(&format!("{} 100M/f {}", ansi::YELLOW, ansi::RESET)), "{}", colored);
        assert!(colored.contains(&format!("{}  down  {}", ansi::RED, ansi::RESET)), "{}", colored);
        // The color legend is only part of the colored output.
        assert!(colored.contains("colors: "), "{}", colored);

        // The uncolored output carries no ANSI escapes.
        let plain = render_with(&[sw], false, TopoFormat::List);
        assert!(!plain.contains('\u{1b}'), "{}", plain);
        assert!(!plain.contains("colors: "), "{}", plain);
    }

    #[test]
    fn test_render_counts_unexpected_ports() {
        let ports = vec![
            expected(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some(10000.0), None),
            expected(2, Some(Link::Speed1Gbps), Some(Duplex::Full), Some(1000.0), None),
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
        let out = render_with(&[sw], false, TopoFormat::List);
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
            port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("server")),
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
        let out = render_with(&[sw], false, TopoFormat::List);
        let title = out.lines().next().unwrap();
        assert!(title.contains("1/2 ports up ( 1x1G )"), "{}", title);
        // The down port is not counted as unexpected ( the title carries
        // no "unexpected" count; the footer explains the allow_down note
        // instead ).
        assert!(!title.contains("unexpected"), "{}", title);
        // No mismatch marker on the port cell ( "!down" ).
        assert!(!out.contains("!down"), "{}", out);
        assert!(out.contains("2  notebook ( allow_down )"), "{}", out);
        assert!(out.contains("allow_down: a down link is not marked as unexpected"), "{}", out);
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
    fn test_legend_wraps_into_columns() {
        // 16 named ports: the legend wraps ( column-major ) and no line
        // exceeds the target width.
        let ports: Vec<PortMap> = (1..=16)
            .map(|p| port(p, Some(Link::Speed1Gbps), Some(Duplex::Full), Some(&format!("port {p}"))))
            .collect();
        let lines = legend(&ports);
        assert!(lines.len() > 1 && lines.len() < 16, "{lines:?}");
        // Column-major: the first line carries the first column ( the
        // lowest port numbers of each row of the column layout ).
        assert!(lines[0].starts_with(" 1  port 1"), "{lines:?}");
        for line in &lines {
            assert!(line.chars().count() <= 100, "line too wide: {line}");
        }
        // Every entry appears exactly once.
        let joined = lines.join("\n");
        for p in 1..=16u8 {
            let entry = format!("{p:>2}  port {p}");
            assert!(joined.contains(&entry), "missing {entry}:\n{joined}");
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

    #[test]
    fn test_topology_collect_links() {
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
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                    Uplink::Internal {
                        switch: "b".to_string(),
                        port: 2,
                    },
                ),
                uplinked(
                    3,
                    Some(Link::Speed1Gbps),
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
                Some(Link::Speed1Gbps),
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
                port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None),
                uplinked(
                    2,
                    Some(Link::Speed100Mbps),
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
        assert_eq!(first.peer.as_ref().map(|e| e.label()), Some("b:2".to_string()));
        assert!(first.device.is_none());

        let second = &links[1];
        assert_eq!(second.a.label(), "a:3");
        assert_eq!(second.peer.as_ref().map(|e| e.label()), Some("c:1".to_string()));

        let third = &links[2];
        assert_eq!(third.a.label(), "c:2");
        assert!(third.peer.is_none());
        assert_eq!(third.device.as_deref(), Some("router"));
    }

    #[test]
    fn test_topology_render_internal_and_external() {
        let a = switch_map(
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
                    2,
                    Some(Link::Speed100Mbps),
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
            vec![port(2, Some(Link::Speed1Gbps), Some(Duplex::Full), None)],
        );

        let out = render_with(&[a, b], false, TopoFormat::List);

        // The topology section is part of the map output, with one line
        // per link and the state of both ends ( same format as the port
        // cells ).
        assert!(out.contains("topology: 1 internal link(s), 1 external link(s)"), "{}", out);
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
    fn test_topology_render_no_uplinks() {
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None)],
        );
        let out = render_with(&[a], false, TopoFormat::List);
        // No uplink annotations: no topology section and no external-
        // link line in the footer.
        assert!(!out.contains("topology:"), "{}", out);
        assert!(!out.contains("* : external link"), "{}", out);
    }

    #[test]
    fn test_topology_render_down_peer_is_unknown() {
        // The peer switch is down: its end of the link is "???", and a
        // down end is not marked as a mismatch.
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![uplinked(
                1,
                Some(Link::Speed1Gbps),
                Some(Duplex::Full),
                Uplink::Internal {
                    switch: "b".to_string(),
                    port: 2,
                },
            )],
        );
        let mut b = switch_map(
            "b",
            "10.0.0.2",
            false,
            vec![port(2, None, None, None)],
        );
        b.error = Some("no response".to_string());

        let out = render_with(&[a, b], false, TopoFormat::List);
        assert!(out.contains("topology: 1 internal link(s), 0 external link(s)"), "{}", out);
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
    fn test_topology_render_mismatch_marker() {
        // A link end that deviates from its expectation is prefixed with
        // "!" ( like in the port cells ).
        let mut a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![uplinked(
                1,
                Some(Link::Speed100Mbps),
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
            vec![port(2, Some(Link::Speed1Gbps), Some(Duplex::Full), None)],
        );

        let out = render_with(&[a, b], false, TopoFormat::List);
        let line = out
            .lines()
            .find(|l| l.contains("a:1") && l.contains("b:2"))
            .unwrap();
        assert!(line.contains("!100M/f"), "{line}");
        assert!(line.contains("1G/f"), "{line}");
    }

    #[test]
    fn test_topology_render_colors() {
        // The link states carry the same colors as the port cells ( green
        // for 1G, red for a down link, yellow for 100M ).
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![
                uplinked(
                    1,
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                    Uplink::External {
                        device: "router".to_string(),
                    },
                ),
                uplinked(
                    2,
                    Some(Link::Speed100Mbps),
                    Some(Duplex::Full),
                    Uplink::External {
                        device: "nas".to_string(),
                    },
                ),
                uplinked(
                    3,
                    Some(Link::None),
                    None,
                    Uplink::External {
                        device: "printer".to_string(),
                    },
                ),
            ],
        );

        let colored = render_with(&[a.clone()], true, TopoFormat::List);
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
        let plain = render_with(&[a], false, TopoFormat::List);
        assert!(!plain.contains('\u{1b}'), "{}", plain);
    }

    #[test]
    fn test_topology_external_endpoint_not_marked_down() {
        // An external link end is a device ( no state of its own is
        // probed ); only the local end is shown, and a local end that is
        // down while an expectation is set is marked "!".
        let mut a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![uplinked(
                1,
                Some(Link::None),
                None,
                Uplink::External {
                    device: "router".to_string(),
                },
            )],
        );
        a.ports[0].expected_speed_mbps = Some(1000.0);

        let out = render_with(&[a], false, TopoFormat::List);
        let line = out
            .lines()
            .find(|l| l.contains("*router"))
            .unwrap();
        assert!(line.contains("!down"), "{line}");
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

    #[test]
    fn test_topology_ascii_map() {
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
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                    Uplink::Internal {
                        switch: "b".to_string(),
                        port: 2,
                    },
                ),
                uplinked(
                    2,
                    Some(Link::Speed10Gbps),
                    Some(Duplex::Full),
                    Uplink::Internal {
                        switch: "c".to_string(),
                        port: 1,
                    },
                ),
                uplinked(
                    3,
                    Some(Link::Speed1Gbps),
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
                    Some(Link::Speed100Mbps),
                    Some(Duplex::Full),
                    Uplink::External {
                        device: "WLAN AP".to_string(),
                    },
                ),
                uplinked(
                    2,
                    Some(Link::Speed1Gbps),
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
            vec![port(1, Some(Link::Speed10Gbps), Some(Duplex::Full), None)],
        );

        let out = render_with(&[a, b, c], false, TopoFormat::Ascii);

        // The rendered map: box-drawing characters for the nodes and the
        // label of every link ( state and port numbers ).
        assert!(
            out.contains("topology: 2 internal link(s), 2 external link(s)"),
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
    fn test_topology_mermaid_graph() {
        let maps = graph_fixture();
        let links = collect_links(&maps);
        let mermaid = mermaid_graph(&links, &maps);
        let expected = "graph LR\n    sw0[\"a\"]\n    sw1[\"b\"]\n    ext0[\"*router\"]\n    sw0 -- \"1G/f (1↔2)\" --- sw1\n    sw0 -- \"100M/f (3)\" --> ext0\n    classDef ext stroke-dasharray: 5 5;\n    class ext0 ext\n";
        assert_eq!(mermaid, expected);
    }

    #[test]
    fn test_topology_mermaid_rendered_section() {
        let maps = graph_fixture();
        let out = render_with(&maps, false, TopoFormat::Mermaid);
        assert!(out.contains("```mermaid\ngraph LR"), "{}", out);
        assert!(out.contains("```"), "{}", out);
        // The plain link list is not printed in mermaid mode.
        assert!(!out.contains("internal links:"), "{}", out);
        assert!(!out.contains("external links:"), "{}", out);
    }

    #[test]
    fn test_topology_dot_graph() {
        let maps = graph_fixture();
        let links = collect_links(&maps);
        let dot = dot_graph(&links, &maps);
        assert!(dot.contains("graph prosafe_topology {"), "{}", dot);
        assert!(dot.contains("\"a\";"), "{}", dot);
        assert!(dot.contains("\"b\";"), "{}", dot);
        assert!(dot.contains("\"*router\";"), "{}", dot);
        assert!(dot.contains("\"a\" -- \"b\" [label=\"1G/f (1↔2)\"]"), "{}", dot);
        assert!(dot.contains("\"a\" -- \"*router\" [label=\"100M/f (3)\"]"), "{}", dot);
        assert!(dot.contains("dot -Tsvg prosafe-topology.dot"), "{}", dot);
        assert!(dot.ends_with("}\n"), "{}", dot);
    }

    #[test]
    fn test_topology_graph_mismatch_label() {
        // a:1 expects 1G but runs at 100M ( "!" marker ) and the ends
        // differ: the label carries both states.
        let mut maps = graph_fixture();
        maps[0].ports[0].link = Some(Link::Speed100Mbps);
        maps[0].ports[0].expected_speed_mbps = Some(1000.0);
        let links = collect_links(&maps);
        let mermaid = mermaid_graph(&links, &maps);
        assert!(
            mermaid.contains("sw0 -- \"!100M/f↔1G/f (1↔2)\" --- sw1"),
            "{}",
            mermaid
        );
        let dot = dot_graph(&links, &maps);
        assert!(
            dot.contains("[label=\"!100M/f↔1G/f (1↔2)\"]"),
            "{}",
            dot
        );
    }

    #[test]
    fn test_topology_graph_escapes_quotes() {
        let a = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![uplinked(
                1,
                Some(Link::Speed1Gbps),
                Some(Duplex::Full),
                Uplink::External {
                    device: "ro\"uter".to_string(),
                },
            )],
        );
        let links = collect_links(&[a.clone()]);
        let mermaid = mermaid_graph(&links, &[a.clone()]);
        assert!(mermaid.contains("ext0[\"*ro&quot;uter\"]"), "{}", mermaid);
        let dot = dot_graph(&links, &[a]);
        assert!(dot.contains("\"*ro\\\"uter\";"), "{}", dot);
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

    // -------------------------------------------------------------------------------------------------
    // VLAN
    // -------------------------------------------------------------------------------------------------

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

    #[test]
    fn test_vlan_section_render() {
        let mut sw = switch_map(
            "a",
            "10.0.0.1",
            true,
            vec![
                port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("PC")),
                port(2, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("uplink")),
                port(4, Some(Link::None), None, None),
            ],
        );
        sw.vlan = Some(vlan_fixture());

        let out = render_with(&[sw], false, TopoFormat::List);

        assert!(out.contains("vlans ( engine: 802.1Q advanced ):"), "{}", out);
        assert!(out.contains("pvid"), "{}", out);
        // The header line carries the column names of the table.
        let head = out.lines().find(|l| l.trim_start().starts_with("port")).unwrap();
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
                port(2, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("uplink")),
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

        let out = render_with(&[sw], false, TopoFormat::List);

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
        let grid = out.lines().find(|l| l.contains("down")).expect("a grid line");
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

        let out = render_with(&[sw], false, TopoFormat::List);
        assert!(out.contains("vlans: engine disabled ( no VLAN data )"), "{}", out);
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
        let out = render_with(&[failed], false, TopoFormat::List);
        assert!(out.contains("vlans: probe failed ( see the log )"), "{}", out);
        assert!(out.contains("1G/f"), "{}", out);

        // No VLAN data and no probe error ( e.g. the probe is disabled or
        // the switch is down ): no VLAN section at all.
        let absent = switch_map(
            "b",
            "10.0.0.2",
            true,
            vec![port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None)],
        );
        let out = render_with(&[absent], false, TopoFormat::List);
        assert!(!out.contains("vlans"), "{}", out);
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
