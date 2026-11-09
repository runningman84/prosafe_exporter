//! The Prometheus output of the exporter: the probe of the targets ( the
//! per-port / per-VLAN link state, speed and VLAN metrics, the
//! `prosafe_*` gauges ), the process metrics of the exporter itself and
//! the rendering of the /metrics endpoint in the OpenMetrics format.
//! ( Served by the web server of `crate::output::web`. )

use crate::config::Target;
use crate::core::{Duplex, Link, ProSafeSwitch, VlanStats};
use anyhow::{anyhow, Error as AnyhowError, Result};
use log::{info, warn};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::Response;
use prometheus::{Encoder, GaugeVec, Opts, Registry, TextEncoder};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------------------------------------------------
// Build info
// ---------------------------------------------------------------------------------------------------------------------

static VERSION: &str = env!("CARGO_PKG_VERSION");
static GIT_REVISION: Option<&str> = option_env!("GIT_REVISION");
static RUST_VERSION: Option<&str> = option_env!("RUST_VERSION");

/// Targets that already produced the "missing interface" warning, so that
/// repeated probes of the same target do not spam the log.
static MISSING_IFACE_WARNINGS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();

fn warn_missing_iface_once(target: &str) {
    let warned = MISSING_IFACE_WARNINGS.get_or_init(Default::default);
    if let Ok(mut warned) = warned.lock() {
        if warned.insert(target.to_string()) {
            warn!(
                "target '{}' does not specify a network interface; auto-detecting an interface that reaches it (use '{}:<if_name>' to be explicit)",
                target, target
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------------------------------------------------

/// The per-instance / per-port gauges filled in while probing targets.
struct ProbeMetrics {
    up: GaugeVec,
    probe_duration: GaugeVec,
    receive_bytes: GaugeVec,
    transmit_bytes: GaugeVec,
    error_packets: GaugeVec,
    link_speed: GaugeVec,
    expected_link_speed: GaugeVec,
    link_duplex: GaugeVec,
    expected_link_duplex: GaugeVec,
    port_allow_down: GaugeVec,
    port_unused: GaugeVec,
    expected_port_pvid: GaugeVec,
    expected_vlan_untagged: GaugeVec,
    expected_vlan_tagged: GaugeVec,
    vlan_engine: GaugeVec,
    port_pvid: GaugeVec,
    vlan_untagged: GaugeVec,
    vlan_tagged: GaugeVec,
}

impl ProbeMetrics {
    fn new(instance_label: bool, registry: &Registry) -> Result<Self, AnyhowError> {
        // The "switch" label carries the name of the switch from the
        // config file ( empty when the target is not named ) and the
        // "port_name" label the name of a port ( empty when unnamed ).
        let up_label_names = if instance_label {
            vec!["instance", "switch"]
        } else {
            vec!["switch"]
        };
        let label_names = if instance_label {
            vec!["instance", "switch", "port", "port_name"]
        } else {
            vec!["switch", "port", "port_name"]
        };
        let vlan_label_names = if instance_label {
            vec!["instance", "switch", "port", "port_name", "vlan"]
        } else {
            vec!["switch", "port", "port_name", "vlan"]
        };

        let up = GaugeVec::new(
            Opts::new("prosafe_up", "The last query is successful."),
            &up_label_names,
        )?;
        let probe_duration = GaugeVec::new(
            Opts::new(
                "prosafe_probe_duration_seconds",
                "Duration of the last NSDP probe of this target in seconds.",
            ),
            &up_label_names,
        )?;
        let receive_bytes = GaugeVec::new(
            Opts::new("prosafe_receive_bytes_total", "Incoming transfer in bytes."),
            &label_names,
        )?;
        let transmit_bytes = GaugeVec::new(
            Opts::new("prosafe_transmit_bytes_total", "Outgoing transfer in bytes."),
            &label_names,
        )?;
        let error_packets = GaugeVec::new(
            Opts::new("prosafe_error_packets_total", "Transfer error in packets."),
            &label_names,
        )?;
        let link_speed = GaugeVec::new(
            Opts::new("prosafe_link_speed", "Link speed in Mbps."),
            &label_names,
        )?;
        let expected_link_speed = GaugeVec::new(
            Opts::new(
                "prosafe_expected_link_speed",
                "Expected link speed of the port in Mbps, from the config file.",
            ),
            &label_names,
        )?;
        let link_duplex = GaugeVec::new(
            Opts::new(
                "prosafe_link_duplex",
                "Duplex mode of the link ( 1: full-duplex, 0: half-duplex ).",
            ),
            &label_names,
        )?;
        let expected_link_duplex = GaugeVec::new(
            Opts::new(
                "prosafe_expected_link_duplex",
                "Expected duplex mode of the port ( 1: full-duplex, 0: half-duplex ), from the config file.",
            ),
            &label_names,
        )?;
        let port_allow_down = GaugeVec::new(
            Opts::new(
                "prosafe_port_allow_down",
                "The port is marked allow_down in the config file ( a down link is not unexpected, e.g. a device that is powered off at night ). One sample ( with value 1 ) per marked port.",
            ),
            &label_names,
        )?;
        let port_unused = GaugeVec::new(
            Opts::new(
                "prosafe_port_unused",
                "The port is marked unused in the config file ( a free port: a down link is the expected state, an up link is unexpected ). One sample ( with value 1 ) per marked port.",
            ),
            &label_names,
        )?;
        let expected_port_pvid = GaugeVec::new(
            Opts::new(
                "prosafe_expected_port_pvid",
                "The expected port VLAN ID ( PVID ) of the port ( from the config file ).",
            ),
            &label_names,
        )?;
        let expected_vlan_untagged = GaugeVec::new(
            Opts::new(
                "prosafe_expected_port_vlan_untagged",
                "1 if the port is expected to be an untagged member of the VLAN ( from the config file ).",
            ),
            &vlan_label_names,
        )?;
        let expected_vlan_tagged = GaugeVec::new(
            Opts::new(
                "prosafe_expected_port_vlan_tagged",
                "1 if the port is expected to be a tagged member of the VLAN ( from the config file ).",
            ),
            &vlan_label_names,
        )?;
        let vlan_engine = GaugeVec::new(
            Opts::new(
                "prosafe_vlan_engine",
                "VLAN engine mode of the switch ( 0: disabled, 1: port basic, 2: port advanced, 3: 802.1Q basic, 4: 802.1Q advanced ).",
            ),
            &up_label_names,
        )?;
        let port_pvid = GaugeVec::new(
            Opts::new("prosafe_port_pvid", "Port VLAN ID ( PVID ) of the port."),
            &label_names,
        )?;
        let vlan_untagged = GaugeVec::new(
            Opts::new(
                "prosafe_port_vlan_untagged",
                "1 if the port is an untagged member of the VLAN ( the VLAN is carried without an 802.1Q tag on the port ).",
            ),
            &vlan_label_names,
        )?;
        let vlan_tagged = GaugeVec::new(
            Opts::new(
                "prosafe_port_vlan_tagged",
                "1 if the port is a tagged member of the VLAN ( the VLAN is carried with an 802.1Q tag on the port ).",
            ),
            &vlan_label_names,
        )?;

        registry.register(Box::new(up.clone()))?;
        registry.register(Box::new(probe_duration.clone()))?;
        registry.register(Box::new(receive_bytes.clone()))?;
        registry.register(Box::new(transmit_bytes.clone()))?;
        registry.register(Box::new(error_packets.clone()))?;
        registry.register(Box::new(link_speed.clone()))?;
        registry.register(Box::new(expected_link_speed.clone()))?;
        registry.register(Box::new(link_duplex.clone()))?;
        registry.register(Box::new(expected_link_duplex.clone()))?;
        registry.register(Box::new(port_allow_down.clone()))?;
        registry.register(Box::new(port_unused.clone()))?;
        registry.register(Box::new(expected_port_pvid.clone()))?;
        registry.register(Box::new(expected_vlan_untagged.clone()))?;
        registry.register(Box::new(expected_vlan_tagged.clone()))?;
        registry.register(Box::new(vlan_engine.clone()))?;
        registry.register(Box::new(port_pvid.clone()))?;
        registry.register(Box::new(vlan_untagged.clone()))?;
        registry.register(Box::new(vlan_tagged.clone()))?;

        Ok(Self {
            up,
            probe_duration,
            receive_bytes,
            transmit_bytes,
            error_packets,
            link_speed,
            expected_link_speed,
            link_duplex,
            expected_link_duplex,
            port_allow_down,
            port_unused,
            expected_port_pvid,
            expected_vlan_untagged,
            expected_vlan_tagged,
            vlan_engine,
            port_pvid,
            vlan_untagged,
            vlan_tagged,
        })
    }
}

pub fn probe(
    targets: &[Target],
    instance_label: bool,
    probe_vlan: bool,
    mutex: Arc<Mutex<()>>,
    nsdp_listen_port: u16,
    probe_timeout: Duration,
    vlan_ttl: Duration,
) -> Result<Response<Full<Bytes>>, AnyhowError> {
    let registry = Registry::new();

    let build_info = GaugeVec::new(
        Opts::new(
            "prosafe_build_info",
            "A metric with a constant '1' value labeled by version, revision and rustversion.",
        ),
        &["version", "revision", "rustversion"],
    )?;
    registry.register(Box::new(build_info.clone()))?;

    let git_revision = GIT_REVISION.unwrap_or("");
    let rust_version = RUST_VERSION.unwrap_or("");
    build_info
        .with_label_values(&[VERSION, git_revision, rust_version])
        .set(1.0);

    let metrics = ProbeMetrics::new(instance_label, &registry)?;

    for target in targets {
        probe_target(
            target,
            instance_label,
            probe_vlan,
            &mutex,
            &metrics,
            nsdp_listen_port,
            probe_timeout,
            vlan_ttl,
        );
    }

    render_metrics_response(&registry)
}

/// The number of NSDP request attempts one target may trigger: auto-
/// detection may try every non-loopback interface once, plus the port
/// statistics and the link speed request, and up to two requests for
/// the VLAN probe ( engine mode and PVID, membership ). Every request
/// is sent at most twice ( one retransmission on a missing reply ).
/// Used to bound the total time a single target can take.
fn max_probe_attempts(auto_detect: bool, probe_vlan: bool) -> u32 {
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
    let requests = ifaces.saturating_add(2 + 2 * u32::from(probe_vlan));
    requests * REQUEST_ATTEMPTS
}

/// The gauge value of a duplex mode ( 1: full, 0: half ).
fn duplex_value(duplex: Duplex) -> f64 {
    match duplex {
        Duplex::Full => 1.0,
        Duplex::Half => 0.0,
    }
}

/// The label values of the per-port metrics of a target.
fn port_labels(
    instance_label: bool,
    address: &str,
    switch: &str,
    port: u8,
    target: &Target,
) -> Vec<String> {
    let port_name = target
        .ports
        .get(&port)
        .and_then(|p| p.name.as_deref())
        .unwrap_or("");
    let mut labels = Vec::with_capacity(if instance_label { 4 } else { 3 });
    if instance_label {
        labels.push(String::from(address));
    }
    labels.push(String::from(switch));
    labels.push(port.to_string());
    labels.push(String::from(port_name));
    labels
}

/// The label values of the per-port / per-VLAN metrics of a target.
fn vlan_labels(
    instance_label: bool,
    address: &str,
    switch: &str,
    port: u8,
    vlan: u16,
    target: &Target,
) -> Vec<String> {
    let mut labels = port_labels(instance_label, address, switch, port, target);
    labels.push(vlan.to_string());
    labels
}

fn probe_target(
    target: &Target,
    instance_label: bool,
    probe_vlan: bool,
    mutex: &Arc<Mutex<()>>,
    metrics: &ProbeMetrics,
    nsdp_listen_port: u16,
    probe_timeout: Duration,
    vlan_ttl: Duration,
) {
    let switch = target.name.as_deref().unwrap_or("");
    let up_labels = if instance_label {
        vec![target.address.as_str(), switch]
    } else {
        vec![switch]
    };

    // A target is "host" or "host:if_name". A missing or empty
    // interface name is auto-detected for this probe.
    let (host, if_name) = match target.address.split_once(':') {
        Some((h, i)) if !i.is_empty() => (h, Some(i)),
        Some((h, _)) => (h, None),
        None => (target.address.as_str(), None),
    };

    info!("Access to switch: {} through {}", host, if_name.unwrap_or("*"));

    // Bound the whole probe of this target so that /metrics always
    // completes in a predictable time ( see max_probe_attempts ).
    let auto_detect = matches!(if_name, None | Some("*"));
    let started = Instant::now();
    let deadline = started
        + probe_timeout
            .checked_mul(max_probe_attempts(auto_detect, probe_vlan))
            .unwrap_or(Duration::MAX);

    let _guard = mutex.lock();

    let if_name = match if_name {
        Some(name) if name != "*" => String::from(name),
        _ => {
            if if_name.is_none() {
                warn_missing_iface_once(&target.address);
            }
            let sw = ProSafeSwitch::new(host, "*", nsdp_listen_port, probe_timeout);
            match sw.find_iface(probe_timeout, Some(deadline)) {
                Ok(iface) => iface,
                Err(x) => {
                    warn!("Fail to access: {}", x);
                    String::from("*")
                }
            }
        }
    };

    let sw = ProSafeSwitch::new(host, &if_name, nsdp_listen_port, probe_timeout);

    // The expectations come from the config file, not from the probe;
    // report them even when the switch is unreachable.
    for (port, pc) in &target.ports {
        let labels = port_labels(instance_label, &target.address, switch, *port, target);
        if let Some(speed) = pc.expected_speed_mbps {
            metrics.expected_link_speed.with_label_values(&labels).set(speed);
        }
        if let Some(duplex) = pc.expected_duplex {
            metrics
                .expected_link_duplex
                .with_label_values(&labels)
                .set(duplex_value(duplex));
        }
        if let Some(pvid) = pc.expected_pvid {
            metrics
                .expected_port_pvid
                .with_label_values(&labels)
                .set(f64::from(pvid));
        }
        for vlan in &pc.expected_untagged_vlans {
            metrics.expected_vlan_untagged.with_label_values(&vlan_labels(
                instance_label,
                &target.address,
                switch,
                *port,
                *vlan,
                target,
            )).set(1.0);
        }
        for vlan in &pc.expected_tagged_vlans {
            metrics.expected_vlan_tagged.with_label_values(&vlan_labels(
                instance_label,
                &target.address,
                switch,
                *port,
                *vlan,
                target,
            )).set(1.0);
        }
        if pc.allow_down {
            metrics.port_allow_down.with_label_values(&labels).set(1.0);
        }
        if pc.unused {
            metrics.port_unused.with_label_values(&labels).set(1.0);
        }
    }

    let up = if Instant::now() >= deadline {
        metrics.up.with_label_values(&up_labels).set(0.0);
        warn!("Fail to access: {} ( time budget exhausted )", target.address);
        false
    } else {
        probe_port_stat(&sw, target, instance_label, &up_labels, metrics)
    };

    if Instant::now() < deadline {
        probe_speed_stat(&sw, target, instance_label, metrics);
    }

    // The VLAN query is opt-in and cached: the configuration is static,
    // so it is re-probed only when the cache entry is older than
    // vlan_ttl, and only while the switch is reachable at all.
    if probe_vlan && up && Instant::now() < deadline {
        probe_vlan_stat(&sw, target, instance_label, metrics, vlan_ttl);
    }

    metrics
        .probe_duration
        .with_label_values(&up_labels)
        .set(started.elapsed().as_secs_f64());
}

/// Probe the port statistics. Returns true when the switch answered ( in
/// which case `prosafe_up` is 1 ).
fn probe_port_stat(
    sw: &ProSafeSwitch,
    target: &Target,
    instance_label: bool,
    up_labels: &[&str],
    metrics: &ProbeMetrics,
) -> bool {
    let switch = target.name.as_deref().unwrap_or("");
    match sw.port_stat() {
        Ok(stats) => {
            for s in stats.stats {
                let labels =
                    port_labels(instance_label, &target.address, switch, s.port_no, target);

                metrics
                    .receive_bytes
                    .with_label_values(&labels)
                    .set(s.recv_bytes as f64);
                metrics
                    .transmit_bytes
                    .with_label_values(&labels)
                    .set(s.send_bytes as f64);
                metrics
                    .error_packets
                    .with_label_values(&labels)
                    .set(s.error_pkts as f64);
            }

            metrics.up.with_label_values(&up_labels).set(1.0);
            true
        }
        Err(x) => {
            metrics.up.with_label_values(&up_labels).set(0.0);
            warn!("Fail to access: {} ( {} )", target.address, x);
            false
        }
    }
}

fn probe_speed_stat(
    sw: &ProSafeSwitch,
    target: &Target,
    instance_label: bool,
    metrics: &ProbeMetrics,
) {
    let switch = target.name.as_deref().unwrap_or("");
    match sw.speed_stat() {
        Ok(stats) => {
            for s in stats.stats {
                let labels =
                    port_labels(instance_label, &target.address, switch, s.port_no, target);

                let speed = match s.link {
                    Link::None => 0,
                    Link::Speed10Mbps => 10,
                    Link::Speed100Mbps => 100,
                    Link::Speed1Gbps => 1000,
                    Link::Speed10Gbps => 10000,
                    Link::Unknown => 0,
                };
                metrics
                    .link_speed
                    .with_label_values(&labels)
                    .set(f64::from(speed));
                // Only reported when the link is up with a known status.
                if let Some(duplex) = s.duplex {
                    metrics
                        .link_duplex
                        .with_label_values(&labels)
                        .set(duplex_value(duplex));
                }
            }
        }
        Err(x) => {
            warn!("Fail to access: {} ( {} )", target.address, x);
        }
    }
}

/// The cached VLAN configuration per target ( keyed by the target
/// address ). The VLAN setup of a switch is effectively static, so it is
/// re-probed only after the TTL of --probe.vlan-ttl has elapsed.
#[derive(Clone)]
struct VlanCacheEntry {
    fetched_at: Instant,
    stats: VlanStats,
}

static VLAN_CACHE: OnceLock<Mutex<HashMap<String, VlanCacheEntry>>> = OnceLock::new();

fn vlan_cache() -> &'static Mutex<HashMap<String, VlanCacheEntry>> {
    VLAN_CACHE.get_or_init(Default::default)
}

fn probe_vlan_stat(
    sw: &ProSafeSwitch,
    target: &Target,
    instance_label: bool,
    metrics: &ProbeMetrics,
    vlan_ttl: Duration,
) {
    // A fresh cache entry is used as-is: no extra NSDP traffic, only the
    // port statistics and the link speed are re-probed on every scrape.
    let cache = vlan_cache();
    let cached = cache
        .lock()
        .unwrap()
        .get(&target.address)
        .filter(|entry| entry.fetched_at.elapsed() < vlan_ttl)
        .map(|entry| entry.stats.clone());

    let stats = match cached {
        Some(stats) => stats,
        None => {
            // Probe the VLAN configuration. Only a complete answer ( one
            // that reports the engine mode ) is cached; a failed probe or
            // a spurious empty answer ( some firmware returns a valid
            // response with no VLAN TLV ) serves the stale data instead
            // of dropping ( or caching an empty ) result.
            let probed = match sw.vlan_stat() {
                Ok(stats) if stats.engine.is_some() => {
                    cache.lock().unwrap().insert(
                        target.address.clone(),
                        VlanCacheEntry {
                            fetched_at: Instant::now(),
                            stats: stats.clone(),
                        },
                    );
                    Some(stats)
                }
                Ok(_) => {
                    warn!(
                        "Fail to access: {} ( the switch returned no VLAN data )",
                        target.address
                    );
                    None
                }
                Err(x) => {
                    warn!("Fail to access: {} ( {} )", target.address, x);
                    None
                }
            };
            match probed {
                Some(stats) => stats,
                None => match cache
                    .lock()
                    .unwrap()
                    .get(&target.address)
                    .map(|entry| entry.stats.clone())
                {
                    Some(stale) => stale,
                    None => return,
                },
            }
        }
    };

    let switch = target.name.as_deref().unwrap_or("");
    let up_labels = if instance_label {
        vec![target.address.as_str(), switch]
    } else {
        vec![switch]
    };
    if let Some(engine) = stats.engine {
        metrics
            .vlan_engine
            .with_label_values(&up_labels)
            .set(f64::from(engine));
    }
    for pvid in &stats.pvids {
        let labels = port_labels(instance_label, &target.address, switch, pvid.port_no, target);
        metrics.port_pvid.with_label_values(&labels).set(f64::from(pvid.pvid));
    }
    // The member VLANs of every port, split into the untagged and the
    // tagged ones ( a member of a VLAN is either untagged or tagged on a
    // port, the cell state of the Netgear UI ).
    for membership in &stats.memberships {
        for port_no in &membership.member_ports {
            let labels = vlan_labels(
                instance_label,
                &target.address,
                switch,
                *port_no,
                membership.vlan,
                target,
            );
            let gauge = if membership.tagged_ports.contains(port_no) {
                &metrics.vlan_tagged
            } else {
                &metrics.vlan_untagged
            };
            gauge.with_label_values(&labels).set(1.0);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Process self-metrics
// ---------------------------------------------------------------------------------------------------------------------

/// Process-level self metrics ( `process_*` ), in the style of the
/// Prometheus client libraries, read from /proc. Returns the encoded text
/// ( HELP/TYPE/samples ); on systems without /proc only the start-time
/// metric is available.
fn process_metrics() -> String {
    static START_TIME: LazyLock<f64> = LazyLock::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
    });

    let mut out = String::new();

    if let Some(cpu) = read_cpu_seconds() {
        out += "# HELP process_cpu_seconds_total Total user and system CPU time spent in seconds.\n";
        out += "# TYPE process_cpu_seconds_total counter\n";
        out += &format!("process_cpu_seconds_total {cpu:.3}\n");
    }
    if let Some(fds) = read_open_fds() {
        out += "# HELP process_open_fds Number of open file descriptors.\n";
        out += "# TYPE process_open_fds gauge\n";
        out += &format!("process_open_fds {fds}\n");
    }
    if let Some(max_fds) = read_max_fds() {
        out += "# HELP process_max_fds Maximum number of open file descriptors.\n";
        out += "# TYPE process_max_fds gauge\n";
        out += &format!("process_max_fds {max_fds}\n");
    }
    if let Some(vm) = read_vm_bytes("VmSize") {
        out += "# HELP process_virtual_memory_bytes Virtual memory size in bytes.\n";
        out += "# TYPE process_virtual_memory_bytes gauge\n";
        out += &format!("process_virtual_memory_bytes {vm}\n");
    }
    if let Some(rss) = read_vm_bytes("VmRSS") {
        out += "# HELP process_resident_memory_bytes Resident memory size in bytes.\n";
        out += "# TYPE process_resident_memory_bytes gauge\n";
        out += &format!("process_resident_memory_bytes {rss}\n");
    }
    out += "# HELP process_start_time_seconds Start time of the process since unix epoch in seconds.\n";
    out += "# TYPE process_start_time_seconds gauge\n";
    out += &format!("process_start_time_seconds {:.3}\n", *START_TIME);

    out
}

/// utime + stime from /proc/self/stat, converted from clock ticks to
/// seconds ( USER_HZ is 100 on Linux x86_64/aarch64 ).
fn read_cpu_seconds() -> Option<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // The comm field may contain spaces and parentheses; the numeric
    // fields start after the last ')'. Fields after comm: state(3),
    // pgrp(4), session(5), tty_nr(6), tpgid(7), flags(8), minflt(9),
    // cminflt(10), majflt(11), cmajflt(12), utime(13), stime(14).
    let close = stat.rfind(')')?;
    let fields: Vec<&str> = stat[close + 2..].split_whitespace().collect();
    let utime: u64 = fields.get(10)?.parse().ok()?;
    let stime: u64 = fields.get(11)?.parse().ok()?;
    Some((utime + stime) as f64 / 100.0)
}

fn read_open_fds() -> Option<u64> {
    let count = std::fs::read_dir("/proc/self/fd").ok()?.filter_map(|e| e.ok()).count();
    Some(count as u64)
}

fn read_max_fds() -> Option<u64> {
    let limits = std::fs::read_to_string("/proc/self/limits").ok()?;
    for line in limits.lines() {
        if let Some(rest) = line.strip_prefix("Max open files") {
            let soft: u64 = rest.trim_start().split_whitespace().next()?.parse().ok()?;
            return Some(soft);
        }
    }
    None
}

fn read_vm_bytes(field: &str) -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(field) {
            let kb: u64 = rest
                .trim_start_matches(':')
                .split_whitespace()
                .next()?
                .parse()
                .ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

/// Encode the registry in the new Prometheus text format (version 2.0,
/// OpenMetrics compatible): the payload is terminated by a `# EOF` line and
/// served as `text/plain; version=2.0.0; charset=utf-8`.
pub fn render_metrics_response(registry: &Registry) -> Result<Response<Full<Bytes>>, AnyhowError> {
    let mut metric_families = registry.gather();
    // Drop families that received no samples (e.g. because the switch was
    // unreachable); the text encoder rejects metric families without metrics.
    metric_families.retain(|mf| !mf.get_metric().is_empty());

    let mut buffer = Vec::new();
    TextEncoder::new().encode(&metric_families, &mut buffer)?;
    buffer.extend_from_slice(process_metrics().as_bytes());
    buffer.extend_from_slice(b"# EOF\n");

    Response::builder()
        .header("Content-Type", "text/plain; version=2.0.0; charset=utf-8")
        .header("Cache-Control", "no-store")
        .body(Full::new(Bytes::from(buffer)))
        .map_err(|e| anyhow!("failed to build response: {}", e))
}

// ---------------------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_process_metrics_on_linux() {
        let metrics = process_metrics();

        assert!(metrics.contains("# TYPE process_start_time_seconds gauge"));
        assert!(metrics.contains("process_start_time_seconds "));
        if std::path::Path::new("/proc/self/stat").exists() {
            assert!(metrics.contains("process_cpu_seconds_total "));
            assert!(metrics.contains("process_open_fds "));
            assert!(metrics.contains("process_max_fds "));
            assert!(metrics.contains("process_virtual_memory_bytes "));
            assert!(metrics.contains("process_resident_memory_bytes "));
            }
        }
}
