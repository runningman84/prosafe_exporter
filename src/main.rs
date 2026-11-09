mod config;
mod core;
mod exporter;
mod map;
mod output;

use crate::config::{dedupe_targets, Target};
use crate::exporter::Exporter;
use clap::Parser;
use clap::ValueEnum;
use std::collections::BTreeSet;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// -------------------------------------------------------------------------------------------------
// Log level
// -------------------------------------------------------------------------------------------------

/// The log level of the process ( see `--log-level` ).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, ValueEnum)]
pub enum LogLevel {
    /// Log errors only.
    Error,
    /// Log errors and warnings ( the default ).
    Warn,
    /// Log errors, warnings and the startup / probe status messages.
    Info,
    /// Log everything, including every NSDP request sent to the switches
    /// and every response received from them ( human readable ).
    Debug,
}

/// The color mode of the `--map` output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, ValueEnum)]
pub enum MapColor {
    /// Colorize the output when stdout is a terminal and the NO_COLOR
    /// environment variable is not set ( the default ).
    Auto,
    /// Always colorize the output ( even when it is piped or redirected ).
    Always,
    /// Never colorize the output.
    Never,
}

impl LogLevel {
    fn filter(self) -> log::LevelFilter {
        match self {
            LogLevel::Error => log::LevelFilter::Error,
            LogLevel::Warn => log::LevelFilter::Warn,
            LogLevel::Info => log::LevelFilter::Info,
            LogLevel::Debug => log::LevelFilter::Debug,
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Opt
// -------------------------------------------------------------------------------------------------

#[derive(Debug, Parser)]
#[command(name = "prosafe_exporter")]
#[command(long_version = option_env!("LONG_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")))]
pub struct Opt {
    /// Address on which to expose metrics and web interface.
    #[arg(long = "web.listen-address", default_value = ":9493", env = "WEB_LISTEN_ADDRESS")]
    pub listen_address: String,

    /// Static target(s) probed through /metrics. Accepts "host",
    /// "host:if_name" or "host:*"; a bare host has its network interface
    /// auto-detected. Repeat the flag, pass multiple values or use a
    /// comma-separated list to probe several switches.
    #[arg(long = "target", num_args = 1.., value_delimiter = ',', env = "TARGET")]
    pub target: Vec<String>,

    /// Whether the /probe endpoint is enabled. Enabled by default when no
    /// static target is configured, disabled by default otherwise.
    #[arg(
        long = "web.enable-probe",
        num_args = 0..=1,
        default_missing_value = "true",
        value_parser = clap::builder::BoolishValueParser::new(),
        env = "WEB_ENABLE_PROBE"
    )]
    pub enable_probe: Option<bool>,

    /// Path to a TOML config file that names switches and ports and
    /// defines the expected link speed and duplex mode of each port.
    #[arg(long = "config", env = "CONFIG")]
    pub config: Option<PathBuf>,

    /// The log level ( error, warn, info, debug ). Warnings and errors
    /// are logged at every level; info adds the startup and probe status
    /// messages; debug additionally logs every NSDP request sent to the
    /// switches and every response received from them in a human readable
    /// form. `RUST_LOG` can be used for finer ( but only quieter )
    /// control.
    #[arg(long = "log-level", default_value = "warn", env = "LOG_LEVEL")]
    pub log_level: LogLevel,

    #[arg(long = "nsdp.listen-port", default_value = "63321", env = "NSDP_LISTEN_PORT")]
    pub nsdp_listen_port: u16,

    /// Probe the VLAN configuration ( engine mode, PVID, untagged /
    /// tagged port membership ) of the switches in addition to the port
    /// statistics and the link speed. Off by default, so that each target
    /// only needs the two
    /// standard NSDP requests per scrape. The VLAN probe sends two extra
    /// requests ( engine mode and PVIDs, then the membership tag matching
    /// the engine mode ) and is cached per target ( see
    /// --probe.vlan-ttl ), so the extra traffic is one probe per cache
    /// expiration instead of one per scrape.
    #[arg(
        long = "probe.vlan",
        num_args = 0..=1,
        default_missing_value = "true",
        value_parser = clap::builder::BoolishValueParser::new(),
        env = "PROBE_VLAN"
    )]
    pub probe_vlan: Option<bool>,

    /// Timeout in seconds for a single NSDP request ( the port statistics
    /// query, the link speed query, each VLAN request and each
    /// auto-detection probe ). Every request is sent at most twice ( one
    /// retransmission on a missing reply ), so the probe of one target
    /// takes at most 2 * ( number_of_interfaces + 2, +2 with --probe.vlan
    /// ) * timeout.
    #[arg(long = "probe.timeout", default_value = "1.0", env = "PROBE_TIMEOUT")]
    pub probe_timeout: f64,

    /// How long ( in seconds ) a successfully probed VLAN configuration
    /// is cached before it is probed again. The VLAN setup of a switch is
    /// effectively static, so caching keeps the per-scrape NSDP traffic
    /// low.
    #[arg(long = "probe.vlan-ttl", default_value = "900", env = "PROBE_VLAN_TTL")]
    pub vlan_ttl: f64,

    /// Probe every target ( from --target and the config file ) once,
    /// print an ASCII art map of the ports ( which port is connected and
    /// at which speed, plus the port names from the config file ) to
    /// stdout and exit. The VLAN configuration of the switches ( the
    /// engine mode and, for every port, the PVID and the untagged / tagged
    /// VLANs ) is shown in a VLAN table per switch ( --map.vlan=false
    /// skips the VLAN probe ). Ports that carry an `uplink` annotation in
    /// the config file are additionally shown as a topology section ( the
    /// interconnect links between the switches and to external devices,
    /// with the link state of every end; the format of the section is
    /// given by --map.topo: an ASCII art map ( the default ), the link
    /// list, a Mermaid flowchart or a Graphviz DOT graph ). The exit code
    /// is 0 when every switch answered and 1 when at least one is down.
    /// The web server is not started.
    #[arg(
        long = "map",
        num_args = 0..=1,
        default_missing_value = "true",
        value_parser = clap::builder::BoolishValueParser::new(),
        env = "PROBE_MAP"
    )]
    pub map: Option<bool>,

    /// The color mode of the --map output ( auto, always, never ). Auto
    /// colorizes when stdout is a terminal and the NO_COLOR environment
    /// variable is not set; always forces colors even for piped or
    /// redirected output.
    #[arg(long = "map.color", default_value = "auto", env = "MAP_COLOR")]
    pub map_color: MapColor,

    /// The format of the --map topology section ( ascii, list, mermaid,
    /// dot, all ): ascii renders the topology as an ASCII art map ( the
    /// default; the Mermaid description is rendered by selkie ), list
    /// the plain link list, mermaid the Mermaid flowchart ( rendered by
    /// GitHub, GitLab, mermaid.live and similar viewers ), dot a
    /// Graphviz DOT graph ( render with `dot -Tsvg` ) and all the link
    /// list plus both graph descriptions.
    #[arg(long = "map.topo", default_value = "ascii", env = "MAP_TOPO")]
    pub map_topo: output::cli::TopoFormat,

    /// Probe the VLAN configuration of the switches for the --map output
    /// ( the engine mode and, for every port, the PVID and the untagged /
    /// tagged VLANs ) and show it in a VLAN table per switch. On by
    /// default; each switch sends two extra NSDP requests per map run
    /// ( 0/1, true/false ).
    #[arg(
        long = "map.vlan",
        num_args = 0..=1,
        default_missing_value = "true",
        value_parser = clap::builder::BoolishValueParser::new(),
        env = "MAP_VLAN"
    )]
    pub map_vlan: Option<bool>,
}

// -------------------------------------------------------------------------------------------------
// Target validation
// -------------------------------------------------------------------------------------------------

/// Validate the static targets at startup so that a misconfigured
/// interface name fails fast instead of at the first scrape.
fn validate_targets(targets: &[Target]) -> Result<(), String> {
    let ifaces = interfaces::Interface::get_all()
        .map_err(|e| format!("failed to get network interfaces: {}", e))?;
    let available: BTreeSet<&str> = ifaces.iter().map(|i| i.name.as_str()).collect();

    for target in targets {
        let Some((_, if_name)) = target.address.split_once(':') else {
            continue;
        };
        if if_name.is_empty() || if_name == "*" {
            continue;
        }
        if !available.contains(if_name) {
            return Err(format!(
                "target '{}' specifies interface '{}' which does not exist; available interfaces: {}",
                target.address,
                if_name,
                available.iter().copied().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    Ok(())
}

// -------------------------------------------------------------------------------------------------
// Main
// -------------------------------------------------------------------------------------------------

/// Initialize the logger: the level of `--log-level` applies and
/// `RUST_LOG` may still lower it per target. All lines are written to
/// stderr with a UTC timestamp, in the form
/// `[2025-01-02T03:04:05Z] INFO: message`.
fn init_logging(log_level: LogLevel) {
    env_logger::Builder::from_env(env_logger::Env::default())
        .filter_level(log_level.filter())
        .format(|buf, record| {
            writeln!(buf, "[{}] {} {}", timestamp(), record.level(), record.args())
        })
        .init();
}

/// Format the current UTC time as "YYYY-MM-DDTHH:MM:SSZ" ( no external
/// time library: the days since the epoch are converted to a civil date
/// with Howard Hinnant's civil_from_days algorithm ).
fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let (hour, min, second) = (rem / 3_600, (rem % 3_600) / 60, rem % 60);

    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hour, min, second
    )
}

/// Convert the days since 1970-01-01 ( may be negative ) to a civil
/// date ( year, month, day ).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [ 0, 146096 ]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [ 0, 399 ]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [ 0, 365 ]
    let mp = (5 * doy + 2) / 153; // [ 0, 11 ]
    let day = doy - (153 * mp + 2) / 5 + 1; // [ 1, 31 ]
    let month = if mp < 10 { mp + 3 } else { mp - 9 }; // [ 1, 12 ]
    let year = if month <= 2 { y + 1 } else { y };
    (year, month as u32, day as u32)
}

fn main() {
    let opt = Opt::parse();
    init_logging(opt.log_level);
    let probe_vlan = opt.probe_vlan.unwrap_or(false);

    if !opt.probe_timeout.is_finite() || opt.probe_timeout <= 0.0 {
        log::error!("Failed to start: --probe.timeout must be a positive number of seconds");
        std::process::exit(1);
    }
    let probe_timeout = Duration::from_secs_f64(opt.probe_timeout);

    if !opt.vlan_ttl.is_finite() || opt.vlan_ttl < 0.0 {
        log::error!("Failed to start: --probe.vlan-ttl must be a non-negative number of seconds");
        std::process::exit(1);
    }
    let vlan_ttl = Duration::from_secs_f64(opt.vlan_ttl);

    let config = match &opt.config {
        Some(path) => match config::load(path) {
            Ok(config) => config,
            Err(x) => {
                log::error!("Failed to start: {}", x);
                std::process::exit(1);
            }
        },
        None => config::Config::default(),
    };
    if !config.switches.is_empty() {
        log::info!(
            "Config file: {} ( {} switch(es) )",
            opt.config.as_ref().unwrap().display(),
            config.switches.len()
        );
        for sw in &config.switches {
            log::info!(
                "  switch '{}' -> {} ( {} port(s) configured )",
                sw.name,
                sw.target,
                sw.ports.len()
            );
        }
    }

    let targets = config::build_targets(dedupe_targets(opt.target), &config);
    if let Err(x) = validate_targets(&targets) {
        log::error!("Failed to start: {}", x);
        std::process::exit(1);
    }

    // The one-shot port map: probe the targets, print the ASCII art to
    // stdout and exit ( the web server is not started ).
    if opt.map.unwrap_or(false) {
        if targets.is_empty() {
            log::error!(
                "Failed to start: --map needs at least one target ( --target or a switch in the config file )"
            );
            std::process::exit(1);
        }
        log::info!("Probing {} target(s) for the port map ...", targets.len());
        let colored = match opt.map_color {
            MapColor::Auto => {
                std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
            }
            MapColor::Always => true,
            MapColor::Never => false,
        };
        std::process::exit(output::cli::run(
            &targets,
            opt.nsdp_listen_port,
            probe_timeout,
            colored,
            opt.map_topo,
            opt.map_vlan.unwrap_or(true),
        ));
    }

    match Exporter::start(
        &opt.listen_address,
        targets,
        opt.enable_probe,
        opt.nsdp_listen_port,
        probe_vlan,
        probe_timeout,
        vlan_ttl,
    ) {
        Ok((addr, done)) => {
            log::info!("Server started: {:?}", addr);
            // Wait until the server thread has finished ( i.e. after the
            // graceful shutdown triggered by SIGTERM/SIGINT ).
            let _ = done.recv();
        }
        Err(x) => {
            log::error!("Failed to start: {}", x);
            std::process::exit(1);
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_options_from_env() {
        // SAFETY: the only test touching the process environment; no other
        // thread reads these variables.
        unsafe {
            std::env::set_var("WEB_LISTEN_ADDRESS", ":9999");
            std::env::set_var("TARGET", "1.2.3.4:eth0,5.6.7.8:eth1");
            std::env::set_var("WEB_ENABLE_PROBE", "0");
            std::env::set_var("NSDP_LISTEN_PORT", "64321");
            std::env::set_var("PROBE_TIMEOUT", "2.5");
            std::env::set_var("PROBE_VLAN", "1");
            std::env::set_var("LOG_LEVEL", "debug");
            std::env::set_var("CONFIG", "prosafe_exporter.toml");
        }

        let opt = Opt::parse_from(["prosafe_exporter"]);
        assert_eq!(opt.listen_address, ":9999");
        assert_eq!(opt.log_level, LogLevel::Debug);
        assert_eq!(
            opt.target,
            vec!["1.2.3.4:eth0".to_string(), "5.6.7.8:eth1".to_string()]
        );
        assert_eq!(opt.enable_probe, Some(false));
        assert_eq!(opt.nsdp_listen_port, 64321);
        assert!((opt.probe_timeout - 2.5).abs() < f64::EPSILON);
        assert_eq!(opt.probe_vlan, Some(true));
        assert_eq!(opt.config, Some(PathBuf::from("prosafe_exporter.toml")));

        // Command line options take precedence over environment variables.
        let opt = Opt::parse_from(["prosafe_exporter", "--target", "9.9.9.9"]);
        assert_eq!(opt.target, vec!["9.9.9.9".to_string()]);

        unsafe {
            std::env::remove_var("WEB_LISTEN_ADDRESS");
            std::env::remove_var("TARGET");
            std::env::remove_var("WEB_ENABLE_PROBE");
            std::env::remove_var("NSDP_LISTEN_PORT");
            std::env::remove_var("PROBE_TIMEOUT");
            std::env::remove_var("PROBE_VLAN");
            std::env::remove_var("LOG_LEVEL");
            std::env::remove_var("CONFIG");
        }
    }

    #[test]
    fn test_log_level_from_args() {
        // The command line takes precedence over the LOG_LEVEL environment
        // variable, so these assertions are deterministic even while
        // test_options_from_env runs in parallel ( and mutates the env ).
        for (arg, expected) in [
            ("error", LogLevel::Error),
            ("warn", LogLevel::Warn),
            ("info", LogLevel::Info),
            ("debug", LogLevel::Debug),
        ] {
            let opt = Opt::parse_from(["prosafe_exporter", "--log-level", arg]);
            assert_eq!(opt.log_level, expected, "arg {}", arg);
        }

        assert!(Opt::try_parse_from(["prosafe_exporter", "--log-level", "bogus"]).is_err());
    }

    #[test]
    fn test_map_color_from_args() {
        // The default is auto; the command line takes precedence over the
        // MAP_COLOR environment variable ( which test_options_from_env
        // does not set, so this test is deterministic ).
        assert_eq!(Opt::parse_from(["prosafe_exporter", "--map"]).map_color, MapColor::Auto);
        for (arg, expected) in [
            ("auto", MapColor::Auto),
            ("always", MapColor::Always),
            ("never", MapColor::Never),
        ] {
            let opt = Opt::parse_from(["prosafe_exporter", "--map", "--map.color", arg]);
            assert_eq!(opt.map_color, expected, "arg {}", arg);
        }
        assert!(Opt::try_parse_from(["prosafe_exporter", "--map.color", "rainbow"]).is_err());
    }

    #[test]
    fn test_map_vlan_from_args() {
        // The VLAN probe of the --map output is on by default ( the
        // default is applied in main() with unwrap_or(true) ); the
        // command line takes precedence over the MAP_VLAN environment
        // variable.
        assert_eq!(Opt::parse_from(["prosafe_exporter", "--map"]).map_vlan, None);
        assert_eq!(
            Opt::parse_from(["prosafe_exporter", "--map", "--map.vlan"]).map_vlan,
            Some(true)
        );
        assert_eq!(
            Opt::parse_from(["prosafe_exporter", "--map", "--map.vlan=false"]).map_vlan,
            Some(false)
        );
        assert_eq!(
            Opt::parse_from(["prosafe_exporter", "--map", "--map.vlan", "0"]).map_vlan,
            Some(false)
        );
        assert!(Opt::try_parse_from(["prosafe_exporter", "--map.vlan", "bogus"]).is_err());
    }

    #[test]
    fn test_map_topo_from_args() {
        assert_eq!(
            Opt::parse_from(["prosafe_exporter", "--map"]).map_topo,
            output::cli::TopoFormat::Ascii
        );
        for (arg, expected) in [
            ("ascii", output::cli::TopoFormat::Ascii),
            ("list", output::cli::TopoFormat::List),
            ("mermaid", output::cli::TopoFormat::Mermaid),
            ("dot", output::cli::TopoFormat::Dot),
            ("all", output::cli::TopoFormat::All),
        ] {
            let opt = Opt::parse_from(["prosafe_exporter", "--map", "--map.topo", arg]);
            assert_eq!(opt.map_topo, expected, "arg {arg}");
        }
        assert!(Opt::try_parse_from(["prosafe_exporter", "--map.topo", "svg"]).is_err());
    }

    #[test]
    fn test_civil_from_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        // 2100 is not a leap year ( divisible by 100, not by 400 ).
        assert_eq!(civil_from_days(47_541), (2100, 3, 1));
    }

    #[test]
    fn test_dedupe_targets() {
        let deduped = dedupe_targets(vec![
            "192.168.88.11:eth0".to_string(),
            "192.168.88.11:eth0".to_string(),
            "192.168.88.12".to_string(),
            "192.168.88.11:eth0".to_string(),
        ]);
        assert_eq!(
            deduped,
            vec!["192.168.88.11:eth0".to_string(), "192.168.88.12".to_string()]
        );
    }

    #[test]
    fn test_validate_targets() {
        assert!(validate_targets(&[]).is_ok());
        // Bare hosts ( auto-detected interface ) are always accepted.
        assert!(validate_targets(&[Target::from_address("192.168.88.11")]).is_ok());
        assert!(validate_targets(&[Target::from_address("192.168.88.11:*")]).is_ok());
        assert!(validate_targets(&[Target::from_address("192.168.88.11:lo")]).is_ok());

        let err = validate_targets(&[Target::from_address(
            "192.168.88.11:definitely_not_an_iface",
        )])
        .unwrap_err();
        assert!(err.contains("definitely_not_an_iface"), "{err}");
        assert!(err.contains("target '192.168.88.11:definitely_not_an_iface'"), "{err}");
    }
}
