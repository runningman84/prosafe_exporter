//! The Prometheus output of the exporter: the probe of the targets ( the
//! per-port / per-VLAN link state, speed and VLAN metrics, the
//! `prosafe_*` gauges ), the process metrics of the exporter itself and
//! the rendering of the /metrics endpoint in the OpenMetrics format.
//! ( Served by the web server of `crate::output::web`. )

use crate::config::Target;
use crate::core::map::{PortMap, SwitchMap};
use crate::core::vlan_topology;
use crate::core::{
    Duplex, Link, PortStats, ProSafeSwitch, ProbeContext, SpeedStats, VlanStats,
};
use anyhow::{Error as AnyhowError, Result, anyhow};
use http_body_util::Full;
use hyper::Response;
use hyper::body::Bytes;
use log::{debug, warn};
use prometheus::{Encoder, GaugeVec, Opts, Registry, TextEncoder};
use std::collections::{BTreeMap, BTreeSet, HashMap};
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
    if let Ok(mut warned) = warned.lock()
        && warned.insert(target.to_string())
    {
        warn!(
            "target '{}' does not specify a network interface; auto-detecting an interface that reaches it (use '{}:<if_name>' to be explicit)",
            target, target
        );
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
    vlan_segments: GaugeVec,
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
        let vlan_topo_label_names = if instance_label {
            vec!["instance", "switch", "vlan", "vlan_name"]
        } else {
            vec!["switch", "vlan", "vlan_name"]
        };
        // The "pvid" label carries the port VLAN ID ( PVID ) of the port
        // as reported by the switch ( empty while the VLAN probe is
        // disabled or the switch does not report one ), so the traffic
        // of the ports can be aggregated per VLAN.
        let label_names = if instance_label {
            vec!["instance", "switch", "port", "port_name", "pvid"]
        } else {
            vec!["switch", "port", "port_name", "pvid"]
        };
        let vlan_label_names = if instance_label {
            vec!["instance", "switch", "port", "port_name", "pvid", "vlan"]
        } else {
            vec!["switch", "port", "port_name", "pvid", "vlan"]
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
            Opts::new(
                "prosafe_transmit_bytes_total",
                "Outgoing transfer in bytes.",
            ),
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
        let vlan_segments = GaugeVec::new(
            Opts::new(
                "prosafe_vlan_segments",
                "The number of connected segments of the VLAN over the uplinks that carry the VLAN ( an uplink carries the VLAN when both of its ends are member ports of the VLAN ); 1 means the VLAN is connected. One sample per VLAN and member switch ( named switches only ); vlan_name carries the name of the VLAN from the config file ( empty when the VLAN is unnamed ). Reported while --probe.vlan is enabled and the switches carry a VLAN table.",
            ),
            &vlan_topo_label_names,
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
        registry.register(Box::new(vlan_segments.clone()))?;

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
            vlan_segments,
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub fn probe(
    targets: &[Target],
    instance_label: bool,
    probe_vlan: bool,
    mutex: Arc<Mutex<()>>,
    probe_timeout: Duration,
    vlan_ttl: Duration,
    vlan_names: BTreeMap<u16, String>,
    ctx: &ProbeContext,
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

    // The VLAN configuration of the targets ( when probed ), as switch
    // maps, for the VLAN topology of the switch set below.
    let mut vlan_maps: Vec<SwitchMap> = Vec::new();
    for target in targets {
        let vlan_stats = probe_target(
            target,
            instance_label,
            probe_vlan,
            &mutex,
            &metrics,
            probe_timeout,
            vlan_ttl,
            ctx,
        );
        if let Some(stats) = vlan_stats {
            vlan_maps.push(switch_map_for_vlan(target, stats));
        }
    }

    // The number of connected segments of every VLAN ( the VLAN
    // topology of the switch set, the same view as the --map.vlan-topo
    // output ): one sample per VLAN and member switch, 1 when the VLAN
    // is connected into a single segment.
    let vlans = vlan_topology::collect(&vlan_maps, &vlan_names);
    for sw in &vlan_maps {
        let Some(name) = &sw.name else {
            continue;
        };
        for v in &vlans {
            if v.sites.iter().any(|s| s.switch == *name) {
                let vlan_name = v.name.as_deref().unwrap_or("").to_string();
                let labels = if instance_label {
                    vec![
                        sw.address.clone(),
                        name.clone(),
                        v.vlan.to_string(),
                        vlan_name,
                    ]
                } else {
                    vec![name.clone(), v.vlan.to_string(), vlan_name]
                };
                metrics
                    .vlan_segments
                    .with_label_values(&labels)
                    .set(v.segments.len() as f64);
            }
        }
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

/// The label values of the per-port metrics of a target ( `pvid` is the
/// port VLAN ID of the port from the switch, empty when unknown ).
fn port_labels(
    instance_label: bool,
    address: &str,
    switch: &str,
    port: u8,
    target: &Target,
    pvid: Option<u16>,
) -> Vec<String> {
    let port_name = target
        .ports
        .get(&port)
        .and_then(|p| p.name.as_deref())
        .unwrap_or("");
    let mut labels = Vec::with_capacity(if instance_label { 5 } else { 4 });
    if instance_label {
        labels.push(String::from(address));
    }
    labels.push(String::from(switch));
    labels.push(port.to_string());
    labels.push(String::from(port_name));
    labels.push(pvid.map(|p| p.to_string()).unwrap_or_default());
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
    pvid: Option<u16>,
) -> Vec<String> {
    let mut labels = port_labels(instance_label, address, switch, port, target, pvid);
    labels.push(vlan.to_string());
    labels
}

/// Probe one target and fill the per-target metrics. Returns the VLAN
/// configuration of the switch ( when the VLAN probe ran and answered )
/// for the VLAN topology metric of the probe.
#[allow(clippy::too_many_arguments)]
fn probe_target(
    target: &Target,
    instance_label: bool,
    probe_vlan: bool,
    mutex: &Arc<Mutex<()>>,
    metrics: &ProbeMetrics,
    probe_timeout: Duration,
    vlan_ttl: Duration,
    ctx: &ProbeContext,
) -> Option<VlanStats> {
    let switch = target.name.as_deref().unwrap_or("");
    let up_labels = if instance_label {
        vec![target.address.as_str(), switch]
    } else {
        vec![switch]
    };

    // A target is "host" or "host:if_name". A missing or empty
    // interface name is auto-detected for this probe, unless a default
    // interface is configured ( --default-interface ).
    let (host, if_name) = match target.address.split_once(':') {
        Some((h, i)) if !i.is_empty() => (h, Some(i)),
        Some((h, _)) => (h, None),
        None => (target.address.as_str(), None),
    };
    let default_iface = ctx.default_interface();

    debug!(
        "Access to switch: {} through {}",
        host,
        if_name.unwrap_or("*")
    );

    // Bound the whole probe of this target so that /metrics always
    // completes in a predictable time ( see max_probe_attempts ). A
    // configured default interface is not auto-detected, so the
    // interface scan does not count against the time budget.
    let auto_detect = matches!(if_name, None | Some("*")) && default_iface.is_none();
    let started = Instant::now();
    let deadline = started
        + probe_timeout
            .checked_mul(max_probe_attempts(auto_detect, probe_vlan))
            .unwrap_or(Duration::MAX);

    let _guard = mutex.lock();

    let if_name = match if_name {
        Some(name) if name != "*" => String::from(name),
        _ => {
            if if_name.is_none() && default_iface.is_none() {
                warn_missing_iface_once(&target.address);
            }
            match default_iface {
                Some(name) => String::from(name),
                None => {
                    let sw = ProSafeSwitch::new(host, "*", probe_timeout);
                    match sw.find_iface(ctx, probe_timeout, Some(deadline)) {
                        Ok(iface) => iface,
                        Err(x) => {
                            warn!("Fail to access: {}", x);
                            String::from("*")
                        }
                    }
                }
            }
        }
    };

    let sw = ProSafeSwitch::new(host, &if_name, probe_timeout);

    let port_stats = if Instant::now() >= deadline {
        metrics.up.with_label_values(&up_labels).set(0.0);
        warn!(
            "Fail to access: {} ( time budget exhausted )",
            target.address
        );
        None
    } else {
        probe_port_stat(&sw, ctx, &target.address, &up_labels, metrics)
    };
    let up = port_stats.is_some();

    let speed_stats = if Instant::now() < deadline {
        probe_speed_stat(&sw, ctx, &target.address)
    } else {
        None
    };

    // The VLAN query is opt-in and cached: the configuration is static,
    // so it is re-probed only when the cache entry is older than
    // vlan_ttl, and only while the switch is reachable at all.
    let vlan_stats = if probe_vlan && up && Instant::now() < deadline {
        probe_vlan_stat(&sw, ctx, target, instance_label, metrics, vlan_ttl)
    } else {
        None
    };

    // The port VLAN IDs ( PVID ) of the switch, as the `pvid` label of
    // the per-port metrics, so the traffic of the ports can be
    // aggregated per VLAN. Served by the VLAN probe ( fresh or cached );
    // when the VLAN probe did not run ( disabled, switch down, no data
    // reported ) the last cached PVIDs are used, and a port without a
    // PVID carries the empty label.
    let pvids: BTreeMap<u8, u16> = match &vlan_stats {
        Some(stats) => stats.pvids.iter().map(|p| (p.port_no, p.pvid)).collect(),
        None => vlan_cache()
            .lock()
            .unwrap()
            .get(&target.address)
            .map(|entry| {
                entry
                    .stats
                    .pvids
                    .iter()
                    .map(|p| (p.port_no, p.pvid))
                    .collect()
            })
            .unwrap_or_default(),
    };
    let pvid_of = |port: u8| pvids.get(&port).copied();

    // The expectations come from the config file, not from the probe;
    // report them even when the switch is unreachable.
    for (port, pc) in &target.ports {
        let labels = port_labels(
            instance_label,
            &target.address,
            switch,
            *port,
            target,
            pvid_of(*port),
        );
        if let Some(speed) = pc.expected_speed_mbps {
            metrics
                .expected_link_speed
                .with_label_values(&labels)
                .set(speed);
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
            metrics
                .expected_vlan_untagged
                .with_label_values(&vlan_labels(
                    instance_label,
                    &target.address,
                    switch,
                    *port,
                    *vlan,
                    target,
                    pvid_of(*port),
                ))
                .set(1.0);
        }
        for vlan in &pc.expected_tagged_vlans {
            metrics
                .expected_vlan_tagged
                .with_label_values(&vlan_labels(
                    instance_label,
                    &target.address,
                    switch,
                    *port,
                    *vlan,
                    target,
                    pvid_of(*port),
                ))
                .set(1.0);
        }
        if pc.allow_down {
            metrics.port_allow_down.with_label_values(&labels).set(1.0);
        }
        if pc.unused {
            metrics.port_unused.with_label_values(&labels).set(1.0);
        }
    }

    // The per-port metrics, filled from the collected statistics ( the
    // probes ran above, before the PVID label was known ).
    if let Some(stats) = &port_stats {
        for s in &stats.stats {
            let labels = port_labels(
                instance_label,
                &target.address,
                switch,
                s.port_no,
                target,
                pvid_of(s.port_no),
            );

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
    }

    if let Some(stats) = &speed_stats {
        for s in &stats.stats {
            let labels = port_labels(
                instance_label,
                &target.address,
                switch,
                s.port_no,
                target,
                pvid_of(s.port_no),
            );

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

    metrics
        .probe_duration
        .with_label_values(&up_labels)
        .set(started.elapsed().as_secs_f64());
    vlan_stats
}

/// The switch map of a target with the given VLAN configuration ( the
/// link states are not part of the VLAN topology view; the segment
/// computation uses the port membership of the VLAN configuration and
/// the uplink annotations of the config file ). The port list carries
/// the ports of the config file plus the ports of the VLAN
/// configuration ( so that the membership of an unconfigured port is
/// not lost ).
fn switch_map_for_vlan(target: &Target, stats: VlanStats) -> SwitchMap {
    let mut port_nos: BTreeSet<u8> = target.ports.keys().copied().collect();
    for pvid in &stats.pvids {
        port_nos.insert(pvid.port_no);
    }
    for m in &stats.memberships {
        for port_no in &m.member_ports {
            port_nos.insert(*port_no);
        }
    }
    let ports: Vec<PortMap> = port_nos
        .iter()
        .map(|port| {
            let pc = target.ports.get(port);
            PortMap {
                port: *port,
                link: None,
                duplex: None,
                name: pc.and_then(|c| c.name.clone()),
                expected_speed_mbps: pc.and_then(|c| c.expected_speed_mbps),
                expected_duplex: pc.and_then(|c| c.expected_duplex),
                expected_pvid: pc.and_then(|c| c.expected_pvid),
                expected_untagged_vlans: pc
                    .map(|c| c.expected_untagged_vlans.clone())
                    .unwrap_or_default(),
                expected_tagged_vlans: pc
                    .map(|c| c.expected_tagged_vlans.clone())
                    .unwrap_or_default(),
                uplink: pc.and_then(|c| c.uplink.clone()),
                allow_down: pc.is_some_and(|c| c.allow_down),
                unused: pc.is_some_and(|c| c.unused),
            }
        })
        .collect();
    SwitchMap {
        name: target.name.clone(),
        address: target.address.clone(),
        up: true,
        error: None,
        ports,
        vlan: Some(stats),
        vlan_error: None,
    }
}

/// Probe the port statistics. Returns the statistics when the switch
/// answered ( in which case `prosafe_up` is 1 ); the per-port metrics
/// are filled in by the caller ( the `pvid` label is only known after
/// the VLAN probe of the same target has run ).
fn probe_port_stat(
    sw: &ProSafeSwitch,
    ctx: &ProbeContext,
    address: &str,
    up_labels: &[&str],
    metrics: &ProbeMetrics,
) -> Option<PortStats> {
    match sw.port_stat(ctx) {
        Ok(stats) => {
            metrics.up.with_label_values(up_labels).set(1.0);
            Some(stats)
        }
        Err(x) => {
            metrics.up.with_label_values(up_labels).set(0.0);
            warn!("Fail to access: {} ( {} )", address, x);
            None
        }
    }
}

/// Probe the link speed ( and duplex ) of the ports. Returns the
/// statistics when the switch answered; the per-port metrics are filled
/// in by the caller ( see `probe_port_stat` ).
fn probe_speed_stat(sw: &ProSafeSwitch, ctx: &ProbeContext, address: &str) -> Option<SpeedStats> {
    match sw.speed_stat(ctx) {
        Ok(stats) => Some(stats),
        Err(x) => {
            warn!("Fail to access: {} ( {} )", address, x);
            None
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

/// Drop the cached VLAN configuration of one target ( test hook: the
/// cache is process-wide and shared between the tests of the other
/// modules ).
#[cfg(test)]
pub(crate) fn drop_cached_vlan(address: &str) {
    vlan_cache().lock().unwrap().remove(address);
}

/// Probe the VLAN configuration ( from the cache, or fresh when the
/// cache entry is stale ) and fill the VLAN metrics. Returns the VLAN
/// configuration that was served ( for the VLAN topology metric of the
/// probe ); None when neither a fresh probe nor a stale cache entry is
/// available.
fn probe_vlan_stat(
    sw: &ProSafeSwitch,
    ctx: &ProbeContext,
    target: &Target,
    instance_label: bool,
    metrics: &ProbeMetrics,
    vlan_ttl: Duration,
) -> Option<VlanStats> {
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
            let probed = match sw.vlan_stat(ctx) {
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
            // The re-probe failed: serve the previous ( stale ) VLAN data
            // instead of dropping the result.
            match probed {
                Some(stats) => stats,
                None => cache
                    .lock()
                    .unwrap()
                    .get(&target.address)
                    .map(|entry| entry.stats.clone())?,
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
    let pvid_of = |port_no: u8| {
        stats.pvids.iter().find(|p| p.port_no == port_no).map(|p| p.pvid)
    };
    for pvid in &stats.pvids {
        let labels = port_labels(
            instance_label,
            &target.address,
            switch,
            pvid.port_no,
            target,
            Some(pvid.pvid),
        );
        metrics
            .port_pvid
            .with_label_values(&labels)
            .set(f64::from(pvid.pvid));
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
                pvid_of(*port_no),
            );
            let gauge = if membership.tagged_ports.contains(port_no) {
                &metrics.vlan_tagged
            } else {
                &metrics.vlan_untagged
            };
            gauge.with_label_values(&labels).set(1.0);
        }
    }
    Some(stats)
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
        out +=
            "# HELP process_cpu_seconds_total Total user and system CPU time spent in seconds.\n";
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
    let count = std::fs::read_dir("/proc/self/fd")
        .ok()?
        .filter_map(|e| e.ok())
        .count();
    Some(count as u64)
}

fn read_max_fds() -> Option<u64> {
    let limits = std::fs::read_to_string("/proc/self/limits").ok()?;
    for line in limits.lines() {
        if let Some(rest) = line.strip_prefix("Max open files") {
            let soft: u64 = rest.split_whitespace().next()?.parse().ok()?;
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

    /// The golden test of the Prometheus output: a probe of one switch
    /// ( a fake switch answering with fixed data ) must render exactly
    /// the metric families, metric names, label sets and HELP / TYPE
    /// lines below. The metric order of the text encoder is not stable
    /// ( the families and the samples within a family come from hash
    /// maps ), so the lines are sorted before the comparison. The
    /// duration metric ( the probe time varies between runs ) and the
    /// process self metrics ( the /proc values vary ) are excluded.
    #[test]
    fn test_prometheus_output_golden() {
        use crate::config::{PortConfig, Uplink};
        use crate::core::Duplex;
        use crate::core::testutil::{FAKE_SWITCH_LOCK, FAKE_SWITCH_PORT, nsdp_response};
        use std::net::UdpSocket;
        use std::sync::atomic::{AtomicBool, Ordering};

        // Serialized with the tests that run their own fake switch ( all
        // of them bind the same UDP port, and the tests run in parallel
        // threads ).
        let _lock = FAKE_SWITCH_LOCK.lock().unwrap();

        // The talk back port of the probe ( the local UDP port the
        // fake switch replies to ); the fake switch answers only
        // requests from this port.
        const TALK_BACK_PORT: u16 = 63450;

        // The fixed data of the fake switch ( the real switches carry
        // one TLV per entry ): the entries of the port statistics
        // ( 0x1000, 6 u64 counters each; rx, tx, ..., errors ), the
        // entries of the port status ( 0x0c00; port 1 1G full duplex,
        // port 2 100M half duplex ), the VLAN engine ( 0x2000, 802.1Q
        // basic ), the PVIDs ( 0x3000; port 1 -> 10, port 2 -> 20 )
        // and the 802.1Q memberships ( 0x2800; VLAN 10 ports 1+2
        // untagged, VLAN 20 port 1 tagged ).
        let mut stats1 = vec![1u8];
        for v in [1000u64, 2000, 0, 0, 0, 7] {
            stats1.extend_from_slice(&v.to_be_bytes());
        }
        let mut stats2 = vec![2u8];
        for v in [50u64, 60, 0, 0, 0, 0] {
            stats2.extend_from_slice(&v.to_be_bytes());
        }
        let speed1: [u8; 3] = [1, 5, 0];
        let speed2: [u8; 3] = [2, 3, 0];
        let engine: [u8; 1] = [3];
        let pvid1: [u8; 3] = [1, 0, 10];
        let pvid2: [u8; 3] = [2, 0, 20];
        let q10: [u8; 4] = [0, 10, 0xc0, 0x00];
        let q20: [u8; 4] = [0, 20, 0x80, 0x80];

        // The fake switch ( all interfaces, the NSDP port ): answers
        // every request from the talk back port with the data for the
        // requested tags. It runs on a dedicated thread ( the probe is
        // blocking ) and is stopped deterministically ( stop flag +
        // join ), so that the NSDP port is released before the test
        // ends and the next test can bind it.
        let stop = Arc::new(AtomicBool::new(false));
        let stop_in_thread = Arc::clone(&stop);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
        let switch_thread = std::thread::spawn(move || {
            let Ok(socket) = UdpSocket::bind((
                std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
                FAKE_SWITCH_PORT,
            )) else {
                return;
            };
            // A short read timeout, so the loop notices the stop flag
            // quickly ( the probe itself takes only a few ms on the
            // loopback interface ).
            let _ = socket.set_read_timeout(Some(Duration::from_millis(20)));
            let _ = ready_tx.send(());
            let mut buf = [0u8; 8192];
            loop {
                if stop_in_thread.load(Ordering::SeqCst) {
                    break;
                }
                let Ok((len, from)) = socket.recv_from(&mut buf) else {
                    continue;
                };
                if from.port() != TALK_BACK_PORT {
                    continue;
                }
                let seq = u16::from_be_bytes([buf[22], buf[23]]);
                // The requested tags: the 4-byte TLV headers after the
                // 32-byte header, terminated by 0xffff.
                let mut tags: Vec<u16> = Vec::new();
                let mut i = 32usize;
                while i + 4 <= len {
                    let tag = u16::from_be_bytes([buf[i], buf[i + 1]]);
                    if tag == 0xffff {
                        break;
                    }
                    tags.push(tag);
                    i += 4;
                }
                let mut tlvs: Vec<(u16, &[u8])> = Vec::new();
                for tag in tags {
                    match tag {
                        0x1000 => {
                            tlvs.push((tag, &stats1));
                            tlvs.push((tag, &stats2));
                        }
                        0x0c00 => {
                            tlvs.push((tag, &speed1));
                            tlvs.push((tag, &speed2));
                        }
                        0x2000 => tlvs.push((tag, &engine)),
                        0x3000 => {
                            tlvs.push((tag, &pvid1));
                            tlvs.push((tag, &pvid2));
                        }
                        0x2800 => {
                            tlvs.push((tag, &q10));
                            tlvs.push((tag, &q20));
                        }
                        _ => {}
                    }
                }
                let resp = nsdp_response(seq, &tlvs);
                let _ = socket.send_to(&resp, from);
            }
        });
        assert!(ready_rx.recv_timeout(Duration::from_secs(5)).is_ok());

        // The probe target: the switch "golden" with two configured
        // ports ( port 1 with the full set of expectations and an
        // uplink to an external device, port 2 plain ).
        let mut ports = BTreeMap::new();
        ports.insert(
            1,
            PortConfig {
                name: Some("uplink".to_string()),
                expected_speed_mbps: Some(1000.0),
                expected_duplex: Some(Duplex::Full),
                expected_pvid: Some(10),
                expected_untagged_vlans: vec![10],
                expected_tagged_vlans: vec![20],
                uplink: Some(Uplink::External {
                    device: "router".to_string(),
                }),
                allow_down: false,
                unused: false,
            },
        );
        ports.insert(
            2,
            PortConfig {
                name: None,
                expected_speed_mbps: None,
                expected_duplex: None,
                expected_pvid: None,
                expected_untagged_vlans: Vec::new(),
                expected_tagged_vlans: Vec::new(),
                uplink: None,
                allow_down: false,
                unused: false,
            },
        );
        let target = Target {
            address: "127.9.8.7:lo".to_string(),
            name: Some("golden".to_string()),
            ports,
        };
        let mut vlan_names = BTreeMap::new();
        vlan_names.insert(10, "ten".to_string());
        vlan_names.insert(20, "twenty".to_string());

        let ctx = ProbeContext::new(TALK_BACK_PORT);
        let response = probe(
            &[target],
            true,
            true,
            Arc::new(Mutex::new(())),
            Duration::from_secs(1),
            Duration::from_secs(900),
            vlan_names,
            &ctx,
        )
        .unwrap();

        // Stop the fake switch and wait for it to release the NSDP port
        // ( the other tests that run a fake switch bind the same port
        // and are serialized by FAKE_SWITCH_LOCK, but the port must be
        // free while this test still holds the lock ).
        stop.store(true, Ordering::SeqCst);
        let _ = switch_thread.join();

        let bytes = response.into_body().into_inner().unwrap_or_default();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let mut lines: Vec<&str> = text
            .lines()
            .filter(|line| {
                line.starts_with("prosafe_")
                    || line.starts_with("# HELP prosafe_")
                    || line.starts_with("# TYPE prosafe_")
            })
            .filter(|line| !line.contains("prosafe_probe_duration_seconds"))
            .collect();
        lines.sort_unstable();

        let golden = [
            // build info ( the labels in alphabetical order, the value
            // 1, the version from Cargo.toml, the revision and the rust
            // version empty in a normal build )
            "# HELP prosafe_build_info A metric with a constant '1' value labeled by version, revision and rustversion.",
            "# TYPE prosafe_build_info gauge",
            "prosafe_build_info{revision=\"\",rustversion=\"\",version=\"0.3.0\"} 1",
            // the expectations of the config file ( reported even when
            // the switch is unreachable )
            "# HELP prosafe_expected_link_duplex Expected duplex mode of the port ( 1: full-duplex, 0: half-duplex ), from the config file.",
            "# TYPE prosafe_expected_link_duplex gauge",
            "prosafe_expected_link_duplex{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\"} 1",
            "# HELP prosafe_expected_link_speed Expected link speed of the port in Mbps, from the config file.",
            "# TYPE prosafe_expected_link_speed gauge",
            "prosafe_expected_link_speed{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\"} 1000",
            "# HELP prosafe_expected_port_pvid The expected port VLAN ID ( PVID ) of the port ( from the config file ).",
            "# TYPE prosafe_expected_port_pvid gauge",
            "prosafe_expected_port_pvid{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\"} 10",
            "# HELP prosafe_expected_port_vlan_tagged 1 if the port is expected to be a tagged member of the VLAN ( from the config file ).",
            "# TYPE prosafe_expected_port_vlan_tagged gauge",
            "prosafe_expected_port_vlan_tagged{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\",vlan=\"20\"} 1",
            "# HELP prosafe_expected_port_vlan_untagged 1 if the port is expected to be an untagged member of the VLAN ( from the config file ).",
            "# TYPE prosafe_expected_port_vlan_untagged gauge",
            "prosafe_expected_port_vlan_untagged{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\",vlan=\"10\"} 1",
            // the port statistics ( rx / tx bytes, errors )
            "# HELP prosafe_error_packets_total Transfer error in packets.",
            "# TYPE prosafe_error_packets_total gauge",
            "prosafe_error_packets_total{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\"} 7",
            "prosafe_error_packets_total{instance=\"127.9.8.7:lo\",port=\"2\",port_name=\"\",pvid=\"20\",switch=\"golden\"} 0",
            "# HELP prosafe_link_duplex Duplex mode of the link ( 1: full-duplex, 0: half-duplex ).",
            "# TYPE prosafe_link_duplex gauge",
            "prosafe_link_duplex{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\"} 1",
            "prosafe_link_duplex{instance=\"127.9.8.7:lo\",port=\"2\",port_name=\"\",pvid=\"20\",switch=\"golden\"} 0",
            "# HELP prosafe_link_speed Link speed in Mbps.",
            "# TYPE prosafe_link_speed gauge",
            "prosafe_link_speed{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\"} 1000",
            "prosafe_link_speed{instance=\"127.9.8.7:lo\",port=\"2\",port_name=\"\",pvid=\"20\",switch=\"golden\"} 100",
            "# HELP prosafe_port_pvid Port VLAN ID ( PVID ) of the port.",
            "# TYPE prosafe_port_pvid gauge",
            "prosafe_port_pvid{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\"} 10",
            "prosafe_port_pvid{instance=\"127.9.8.7:lo\",port=\"2\",port_name=\"\",pvid=\"20\",switch=\"golden\"} 20",
            "# HELP prosafe_port_vlan_tagged 1 if the port is a tagged member of the VLAN ( the VLAN is carried with an 802.1Q tag on the port ).",
            "# TYPE prosafe_port_vlan_tagged gauge",
            "prosafe_port_vlan_tagged{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\",vlan=\"20\"} 1",
            "# HELP prosafe_port_vlan_untagged 1 if the port is an untagged member of the VLAN ( the VLAN is carried without an 802.1Q tag on the port ).",
            "# TYPE prosafe_port_vlan_untagged gauge",
            "prosafe_port_vlan_untagged{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\",vlan=\"10\"} 1",
            "prosafe_port_vlan_untagged{instance=\"127.9.8.7:lo\",port=\"2\",port_name=\"\",pvid=\"20\",switch=\"golden\",vlan=\"10\"} 1",
            "# HELP prosafe_receive_bytes_total Incoming transfer in bytes.",
            "# TYPE prosafe_receive_bytes_total gauge",
            "prosafe_receive_bytes_total{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\"} 1000",
            "prosafe_receive_bytes_total{instance=\"127.9.8.7:lo\",port=\"2\",port_name=\"\",pvid=\"20\",switch=\"golden\"} 50",
            "# HELP prosafe_transmit_bytes_total Outgoing transfer in bytes.",
            "# TYPE prosafe_transmit_bytes_total gauge",
            "prosafe_transmit_bytes_total{instance=\"127.9.8.7:lo\",port=\"1\",port_name=\"uplink\",pvid=\"10\",switch=\"golden\"} 2000",
            "prosafe_transmit_bytes_total{instance=\"127.9.8.7:lo\",port=\"2\",port_name=\"\",pvid=\"20\",switch=\"golden\"} 60",
            "# HELP prosafe_up The last query is successful.",
            "# TYPE prosafe_up gauge",
            "prosafe_up{instance=\"127.9.8.7:lo\",switch=\"golden\"} 1",
            // the VLAN configuration ( engine mode, PVIDs, memberships,
            // segments over the uplinks )
            "# HELP prosafe_vlan_engine VLAN engine mode of the switch ( 0: disabled, 1: port basic, 2: port advanced, 3: 802.1Q basic, 4: 802.1Q advanced ).",
            "# TYPE prosafe_vlan_engine gauge",
            "prosafe_vlan_engine{instance=\"127.9.8.7:lo\",switch=\"golden\"} 3",
            "# HELP prosafe_vlan_segments The number of connected segments of the VLAN over the uplinks that carry the VLAN ( an uplink carries the VLAN when both of its ends are member ports of the VLAN ); 1 means the VLAN is connected. One sample per VLAN and member switch ( named switches only ); vlan_name carries the name of the VLAN from the config file ( empty when the VLAN is unnamed ). Reported while --probe.vlan is enabled and the switches carry a VLAN table.",
            "# TYPE prosafe_vlan_segments gauge",
            "prosafe_vlan_segments{instance=\"127.9.8.7:lo\",switch=\"golden\",vlan=\"10\",vlan_name=\"ten\"} 1",
            "prosafe_vlan_segments{instance=\"127.9.8.7:lo\",switch=\"golden\",vlan=\"20\",vlan_name=\"twenty\"} 1",
        ];
        let mut golden: Vec<&str> = golden.to_vec();
        golden.sort_unstable();
        assert_eq!(lines, golden);
    }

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
