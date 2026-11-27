//! The text rendering of the port map: the ANSI colors, the port grid
//! ( one column per port, the port number in the first row and the
//! link state in the second ), the legend and the text layout
//! helpers.

pub mod ansi {
    pub const GREEN: &str = "\u{1b}[38;5;42m"; // #00d700
    pub const BRIGHT_GREEN: &str = "\u{1b}[38;5;46m"; // #00ff00
    pub const YELLOW: &str = "\u{1b}[38;5;220m"; // #d7d700
    pub const BRIGHT_YELLOW: &str = "\u{1b}[38;5;226m"; // #ffff00
    pub const RED: &str = "\u{1b}[38;5;196m"; // #ff0000
    pub const RESET: &str = "\u{1b}[0m";
}

use crate::core::map::{PortMap, state_text};
use crate::core::stats::Link;

/// The ANSI color of a port state ( None: no color, e.g. unknown ).
pub fn state_color(link: Option<Link>) -> Option<&'static str> {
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
pub fn paint(color: Option<&str>, text: &str) -> String {
    match color {
        Some(c) => format!("{c}{text}{}", ansi::RESET),
        None => text.to_string(),
    }
}

/// A one line summary of the port states ( e.g. "15/16 ports up (
/// 12x1G, 3x10G ) " ).
pub fn summary(ports: &[PortMap]) -> String {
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
pub fn grid(ports: &[PortMap], switch_up: bool, colored: bool) -> String {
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
                let mut text = state_text(p.link, p.duplex);
                if p.is_mismatch(switch_up) {
                    text.insert(0, '!');
                }
                paint(
                    if colored { state_color(p.link) } else { None },
                    &fit(&text, W),
                )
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

/// The legend below the table: the configured port names ( a port
/// marked unused without a name keeps an empty name and only the
/// ` ( unused )` note, so its number is not missing from the list ),
/// wrapped into a few columns ( column-major, so the port numbers
/// ascend from top to bottom ).
pub fn legend(ports: &[PortMap]) -> Vec<String> {
    let entries: Vec<String> = ports
        .iter()
        .filter(|p| p.name.is_some() || p.unused)
        .map(|p| {
            // An unused port without a name keeps an empty name; the
            // notes ( allow_down / unused ) carry the information.
            let mut text = p.name.clone().unwrap_or_default();
            if p.allow_down {
                text.push_str(" ( allow_down )");
            }
            if p.unused {
                text.push_str(" ( unused )");
            }
            format!("{:>2}  {}", p.port, text)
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
pub fn fit(text: &str, width: usize) -> String {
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
pub fn pad_left(text: &str, width: usize) -> String {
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
pub fn pad_right(text: &str, width: usize) -> String {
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
pub fn truncate(text: &str, max: usize) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::map::{PortMap, SwitchMap};
    use crate::core::stats::{Duplex, Link};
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
    fn test_summary() {
        let ports = vec![
            port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), None),
            port(2, Some(Link::Speed10Gbps), Some(Duplex::Full), None),
            port(3, Some(Link::Speed10Gbps), Some(Duplex::Full), None),
            port(4, Some(Link::None), None, None),
            port(5, None, None, None),
        ];
        assert_eq!(summary(&ports), "3/5 ports up ( 1x1G, 2x10G )");
        assert_eq!(
            summary(&[port(1, Some(Link::None), None, None)]),
            "0/1 ports up"
        );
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
    fn test_state_color() {
        assert_eq!(state_color(None), None);
        assert_eq!(state_color(Some(Link::Unknown)), None);
        assert_eq!(state_color(Some(Link::None)), Some(ansi::RED));
        assert_eq!(
            state_color(Some(Link::Speed10Mbps)),
            Some(ansi::BRIGHT_YELLOW)
        );
        assert_eq!(state_color(Some(Link::Speed100Mbps)), Some(ansi::YELLOW));
        assert_eq!(state_color(Some(Link::Speed1Gbps)), Some(ansi::GREEN));
        assert_eq!(
            state_color(Some(Link::Speed10Gbps)),
            Some(ansi::BRIGHT_GREEN)
        );
    }

    #[test]
    fn test_grid_mismatch_marker() {
        let ports = vec![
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

        let colored = render_with(
            std::slice::from_ref(&sw),
            &BTreeMap::new(),
            true,
            TopoFormat::List,
            TopoFormat::List,
        );
        // The cells carry the color of their state ( centered text
        // between the escape sequences ).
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
        // The color legend is only part of the colored output.
        assert!(colored.contains("colors: "), "{}", colored);

        // The uncolored output carries no ANSI escapes.
        let plain = render_with(
            &[sw],
            &BTreeMap::new(),
            false,
            TopoFormat::List,
            TopoFormat::List,
        );
        assert!(!plain.contains('\u{1b}'), "{}", plain);
        assert!(!plain.contains("colors: "), "{}", plain);
    }

    #[test]
    fn test_legend_wraps_into_columns() {
        // 16 named ports: the legend wraps ( column-major ) and no line
        // exceeds the target width.
        let ports: Vec<PortMap> = (1..=16)
            .map(|p| {
                port(
                    p,
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                    Some(&format!("port {p}")),
                )
            })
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

    #[test]
    fn test_legend_lists_unused_ports_without_name() {
        // The unused port 2 carries no name: it is listed with an empty
        // name and the " ( unused )" note, so its number is not missing
        // from the legend.
        let mut ports = vec![
            port(1, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("a")),
            port(2, Some(Link::None), None, None),
            port(3, Some(Link::Speed1Gbps), Some(Duplex::Full), Some("c")),
        ];
        ports[1].unused = true;
        let joined = legend(&ports).join("\n");
        assert!(joined.contains("1  a"), "{joined}");
        assert!(joined.contains("2   ( unused )"), "{joined}");
        assert!(joined.contains("3  c"), "{joined}");

        // A named unused port keeps the " ( unused )" note.
        let mut named = vec![port(4, Some(Link::None), None, Some("spare"))];
        named[0].unused = true;
        let joined = legend(&named).join("\n");
        assert!(joined.contains("4  spare ( unused )"), "{joined}");
    }
}
