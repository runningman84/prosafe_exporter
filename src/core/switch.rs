//! The client for a Netgear ProSAFE switch: sends the NSDP requests
//! through a network interface, matches the responses by sequence number
//! and retries the request once when the switch does not answer. At the
//! debug log level every request sent and every response received is
//! logged in a human readable form.

use crate::core::protocol::{
    QueryRequest, QueryResponse, ResponseParser, TAG_PORT_STATISTICS, TAG_PORT_STATUS,
    TAG_VLAN_802_1Q_CONF, TAG_VLAN_PORT_CONF, TAG_VLAN_PVID, TAG_VLAN_TYPE,
};
use crate::core::stats::{PortStats, SpeedStats, VlanStats, bitmap_ports, engine_text};
use anyhow::{Error, anyhow};
use combine::Parser;
use http_body_util::Full;
use hyper::Request;
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use interfaces::{HardwareAddr, Interface, Kind};
use log::{debug, info};
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The shared state of the probe ( one instance per exporter process,
/// created in `main` and shared with the web server and the one-shot
/// map ): the UDP port the switch replies are received on ( the "talk
/// back" port ), the interface that successfully reached each
/// auto-detected switch ( cached for the lifetime of the process so
/// scrapes do not rescan all network interfaces ), the interfaces that
/// successfully reached a switch during auto-detection ( in the order of
/// their first success, so the auto-detection of the next switch tries
/// them before the rest, because a typical setup reaches all switches
/// over the same network interface ) and the interface configured for
/// targets without an explicit interface ( --default-interface ).
///
/// Keeping this state in an explicit struct ( instead of process-wide
/// statics ) makes the probe testable in isolation ( a fresh context per
/// test ) and makes the " one process, one exporter " assumption
/// explicit: two exporter instances in one process ( e.g. in a test )
/// get their own, independent state.
pub struct ProbeContext {
    /// The local UDP port the switch replies to ( the "talk back" port,
    /// 63321 by default; see --nsdp.listen-port ).
    nsdp_listen_port: u16,
    /// The interface that successfully reached each auto-detected switch.
    iface_cache: Mutex<HashMap<String, String>>,
    /// The interfaces that successfully reached a switch during
    /// auto-detection, in the order of their first success.
    detected_ifaces: Mutex<Vec<String>>,
    /// The interface configured for targets without an explicit
    /// interface ( via `set_default_interface` ), or None when the
    /// interface is auto-detected.
    default_iface: Option<String>,
    /// A dedicated current-thread runtime for the HTTP reachability
    /// checks ( `block_on` cannot be called from inside the web
    /// server's asynchronous context ).
    http_runtime: tokio::runtime::Runtime,
}

impl ProbeContext {
    pub fn new(nsdp_listen_port: u16) -> Self {
        ProbeContext {
            nsdp_listen_port,
            iface_cache: Mutex::new(HashMap::new()),
            detected_ifaces: Mutex::new(Vec::new()),
            default_iface: None,
            http_runtime: tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .expect("failed to create HTTP runtime"),
        }
    }

    /// The local UDP port the switch replies to ( the "talk back" port ).
    pub fn nsdp_listen_port(&self) -> u16 {
        self.nsdp_listen_port
    }

    /// Set the interface used for targets without an explicit interface.
    /// When configured, auto-detection is bypassed entirely. ( Called
    /// once at startup, before the context is shared. )
    pub fn set_default_interface(&mut self, if_name: &str) {
        self.default_iface = Some(if_name.to_string());
    }

    /// The interface configured for targets without an explicit interface
    /// ( via `set_default_interface` ), or None when the interface is
    /// auto-detected.
    pub fn default_interface(&self) -> Option<&str> {
        self.default_iface.as_deref()
    }

    /// The guard on the interface cache. Held through discovery as well
    /// as lookup so concurrent probes of the same target cannot each
    /// scan every interface.
    pub(crate) fn iface_cache_lock(
        &self,
    ) -> Result<MutexGuard<'_, HashMap<String, String>>, Error> {
        self.iface_cache
            .lock()
            .map_err(|_| anyhow!("interface cache lock poisoned"))
    }

    /// Cache the interface that reached `host` ( by an NSDP probe or a
    /// non-NSDP check, such as the startup HTTP GET ), so that the
    /// probes of `host` use it without re-detecting. The interface is
    /// recorded as a detected interface as well, so the auto-detection
    /// of the next switch tries it first.
    pub fn cache_iface(&self, host: &str, if_name: &str) -> Result<(), Error> {
        let mut cache = self.iface_cache_lock()?;
        cache
            .entry(host.to_string())
            .or_insert_with(|| if_name.to_string());
        self.record_detected_iface(if_name);
        Ok(())
    }

    /// Record the interface that successfully reached a switch during the
    /// auto-detection ( order of first success, no duplicates ), so that
    /// the auto-detection of the next switch tries it before the other
    /// interfaces.
    pub fn record_detected_iface(&self, if_name: &str) {
        let Ok(mut list) = self.detected_ifaces.lock() else {
            return;
        };
        if !list.iter().any(|name| name == if_name) {
            list.push(if_name.to_string());
        }
    }

    /// The candidate network interfaces for the auto-detection, in probe
    /// order: the interfaces that already reached a switch ( in the order
    /// of their first success ) first, then the remaining active
    /// interfaces, common physical / management names ( eth0, eno1, ... )
    /// before the rest. Loopback, down and carrier-less interfaces are
    /// excluded. The order is stable: interfaces with the same rank keep
    /// their kernel order.
    pub fn candidate_ifaces(&self) -> Result<Vec<Interface>, Error> {
        let detected = self
            .detected_ifaces
            .lock()
            .map_err(|_| anyhow!("detected interface list lock poisoned"))?
            .clone();

        let mut ifaces: Vec<Interface> = Interface::get_all()
            .map_err(|_| anyhow!("failed to get network interfaces"))?
            .into_iter()
            .filter(|iface| !iface.is_loopback() && iface.is_up() && iface.is_running())
            .collect();

        ifaces.sort_by_key(|iface| candidate_order(&iface.name, &detected));
        Ok(ifaces)
    }

    /// The runtime the HTTP GET diagnostics run on.
    pub(crate) fn http_runtime(&self) -> &tokio::runtime::Runtime {
        &self.http_runtime
    }
}

/// The rank of a network interface name in the auto-detection: common
/// physical and management names ( eth0, eno1, ... ) are tried first so
/// that the detection stays fast on nodes with many virtual interfaces
/// ( e.g. Kubernetes nodes full of veth pairs, container and Cilium
/// interfaces ).
fn iface_priority(name: &str) -> u8 {
    if name.starts_with("eth") {
        0
    } else if name.starts_with("eno") {
        1
    } else if name.starts_with("en") {
        2
    } else if name.starts_with("bond") || name.starts_with("br") {
        3
    } else if name.starts_with("wl") {
        4
    } else {
        5
    }
}

/// The sort key of one interface name in the auto-detection order:
/// the interfaces that already reached a switch ( in the order of their
/// first success ) come first, then the remaining interfaces by
/// `iface_priority`.
fn candidate_order(name: &str, detected: &[String]) -> (u8, u32) {
    match detected.iter().position(|d| d == name) {
        Some(pos) => (0, pos as u32),
        None => (1, iface_priority(name) as u32),
    }
}

/// The candidate network interfaces for the auto-detection, in probe
/// order: the interfaces that already reached a switch ( in the order of
/// their first success ) first, then the remaining active interfaces,
/// common physical / management names ( eth0, eno1, ... ) before the
/// The number of times each NSDP request is sent. The switches ( and the
/// links in between ) drop requests and replies now and then, so a
/// missing reply is retried before the request is given up on.
const REQUEST_ATTEMPTS: u32 = 2;

pub struct ProSafeSwitch {
    hostname: String,
    if_name: String,
    timeout: Duration,
}

impl ProSafeSwitch {
    /// `timeout` bounds each NSDP request. The local UDP port the switch
    /// replies to ( the "talk back" port ) comes from the `ProbeContext`
    /// the request is sent through ( --nsdp.listen-port ).
    pub fn new(hostname: &str, if_name: &str, timeout: Duration) -> Self {
        ProSafeSwitch {
            hostname: String::from(hostname),
            if_name: String::from(if_name),
            timeout,
        }
    }

    /// Send an NSDP request with the given tags through the interface
    /// `if_name` and wait for the response carrying the request's
    /// sequence number. Responses to other requests ( e.g. retransmissions
    /// from another target that was probed just before ) are ignored.
    ///
    /// The request is sent `attempts` times: the switches drop queries ( and
    /// replies ) now and then, more often right after a response they cannot
    /// build, so a missing reply is retried before the request fails.
    ///
    /// At the debug log level every sent request, every received response
    /// and every timeout is logged in a human readable form ( see
    /// describe_request / describe_response ).
    fn request_on(
        &self,
        ctx: &ProbeContext,
        if_name: &str,
        timeout: Duration,
        tags: &[u16],
        attempts: u32,
    ) -> Result<Vec<u8>, Error> {
        let iface = Interface::get_by_name(if_name)?
            .ok_or_else(|| anyhow!("failed to get network interface '{}'", if_name))?;

        let req = QueryRequest::new(tags, iface.hardware_addr()?, HardwareAddr::zero());
        let seq = req.seq;
        let raw = req.encode();

        let sw_addr = format!("{}:{}", self.hostname, 63322)
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| anyhow!("failed to resolve '{}'", self.hostname))?;

        let attempts = attempts.max(1);
        let mut last_err = anyhow!("no response from {}", self.hostname);
        for attempt in 1..=attempts {
            debug!(
                "{}",
                describe_request(&self.hostname, if_name, attempt, attempts, &req, &raw)
            );

            // Bind the device to keep both the request and reply on the
            // selected interface. Keep the local address wildcard: some
            // switches reply to the talk-back port with a UDP broadcast,
            // which a socket bound to the interface's unicast IPv4 address
            // cannot receive ( the kernel matches replies on the
            // destination address, so a 255.255.255.255 reply is only
            // delivered to a socket bound to 0.0.0.0:port ).
            let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
            // Receiving broadcast replies needs no special option, but the
            // query itself is sent to the broadcast address when the target
            // is one ( e.g. 255.255.255.255, the classic NSDP discovery
            // address ), and send_to to a broadcast destination fails with
            // EACCES unless SO_BROADCAST is set.
            socket.set_broadcast(true)?;
            #[cfg(target_os = "linux")]
            socket.bind_device(Some(if_name.as_bytes()))?;
            socket.bind(
                &SocketAddr::new(
                    IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
                    ctx.nsdp_listen_port(),
                )
                .into(),
            )?;
            let socket: UdpSocket = socket.into();
            socket.send_to(&raw, sw_addr)?;

            let mut buf = [0; 1308];
            let deadline = Instant::now() + timeout;
            loop {
                let _ = socket
                    .set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())));
                match socket.recv_from(&mut buf) {
                    // The reply of this request ( same sequence number ).
                    Ok((len, src_addr)) if QueryResponse::seq(&buf[..len]) == Some(seq) => {
                        debug!("{}", describe_response(&src_addr, if_name, &buf[..len]));
                        return Ok(Vec::from(&buf[..len]));
                    }
                    // An unrelated packet ( e.g. a periodic status
                    // broadcast ): keep waiting for the reply.
                    Ok((len, src_addr)) => {
                        debug!(
                            "ignoring unrelated NSDP packet from {} ( {} bytes, seq {} ) via {}",
                            src_addr,
                            len,
                            seq_text(&buf[..len]),
                            if_name
                        );
                    }
                    // The attempt timed out ( or the socket failed );
                    // retransmit below.
                    Err(e) => {
                        last_err = anyhow!("no response from {} ( {} )", self.hostname, e);
                        debug!(
                            "no response from {} through {} ( attempt {}/{}: {} )",
                            self.hostname, if_name, attempt, attempts, e
                        );
                        break;
                    }
                }
            }
        }
        Err(last_err)
    }

    fn request(&self, ctx: &ProbeContext, tags: &[u16]) -> Result<Vec<u8>, Error> {
        self.request_on(ctx, &self.if_name, self.timeout, tags, REQUEST_ATTEMPTS)
    }

    /// Send an HTTP GET request to the switch's web interface via `if_name`.
    /// This is a reachability diagnostic; a successful HTTP GET does not imply
    /// that NSDP/UDP is available.
    pub fn http_get(
        &self,
        ctx: &ProbeContext,
        if_name: &str,
        timeout: Duration,
    ) -> Result<(), Error> {
        let iface = Interface::get_by_name(if_name)?
            .ok_or_else(|| anyhow!("failed to get network interface '{}'", if_name))?;

        let local_ip = iface
            .addresses
            .iter()
            .find(|address| address.kind == Kind::Ipv4)
            .and_then(|address| address.addr)
            .map(|address| address.ip())
            .filter(IpAddr::is_ipv4)
            .ok_or_else(|| anyhow!("network interface '{}' has no IPv4 address", if_name))?;

        // Resolve the switch hostname to an IPv4 address ( the socket
        // below is IPv4-only ).
        let sw_addr = format!("{}:80", self.hostname)
            .to_socket_addrs()?
            .find(|addr| addr.is_ipv4())
            .ok_or_else(|| anyhow!("failed to resolve '{}'", self.hostname))?;

        // Bind the TCP socket to the specific interface and connect it
        // ( the connect is bounded by `timeout` as well ), then hand the
        // connected stream to the hyper HTTP client.
        let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
        socket.bind(&SocketAddr::new(local_ip, 0).into())?;
        #[cfg(target_os = "linux")]
        socket.bind_device(Some(if_name.as_bytes()))?;
        socket.connect_timeout(&sw_addr.into(), timeout)?;

        ctx.http_runtime().block_on(async move {
            tokio::time::timeout(timeout, async {
                // Tokio takes the connected socket over, which requires
                // non-blocking mode and a running runtime.
                socket.set_nonblocking(true)?;
                let stream = tokio::net::TcpStream::from_std(socket.into())?;

                // A real HTTP/1.1 client connection ( hyper ) instead of a
                // hand-built request string: the GET is only successful
                // when the switch answers with a valid HTTP response.
                let io = TokioIo::new(stream);
                let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await?;
                // Drive the connection so the request and response are
                // actually exchanged over the socket.
                tokio::spawn(async move {
                    let _ = conn.await;
                });
                let request = Request::builder()
                    .method(hyper::Method::GET)
                    .uri("/")
                    .header("host", self.hostname.clone())
                    .body(Full::new(Bytes::new()))?;
                let response = sender.send_request(request).await?;
                debug!(
                    "HTTP GET to {} via {} responded with {}",
                    self.hostname,
                    if_name,
                    response.status()
                );
                Ok::<(), Error>(())
            })
            .await
            .map_err(|_| {
                anyhow!(
                    "HTTP GET to {} via {} timed out after {:?}",
                    self.hostname,
                    if_name,
                    timeout
                )
            })?
        })
    }

    /// Search for a non-loopback interface that reaches the switch. Each
    /// probe request is bounded by `timeout` and, if `deadline` is given,
    /// the whole scan stops once the deadline has passed, so that a probe
    /// always stays within its per-target time budget.
    pub fn find_iface(
        &self,
        ctx: &ProbeContext,
        timeout: Duration,
        deadline: Option<Instant>,
    ) -> Result<String, Error> {
        if let Some(iface) = ctx.default_interface() {
            return Ok(iface.to_string());
        }

        // Hold the lock through discovery as well as lookup so concurrent
        // probes of the same target cannot each scan every interface.
        let mut cache = ctx.iface_cache_lock()?;
        if let Some(iface) = cache.get(&self.hostname) {
            return Ok(iface.clone());
        }

        // Interfaces that already reached another switch are tried
        // first, then the active interfaces in the common-name order ( see
        // ProbeContext::candidate_ifaces ).
        let ifaces = ctx.candidate_ifaces()?;

        for iface in ifaces {
            if let Some(deadline) = deadline
                && Instant::now() >= deadline
            {
                return Err(anyhow!(
                    "time budget exhausted while searching for an interface to reach {}",
                    self.hostname
                ));
            }

            // A failed request (timeout, no route, no MAC, ...) or a
            // non-NSDP reply just means this interface does not reach the
            // switch; keep looking.
            let Ok(ret) = self.request_on(
                ctx,
                &iface.name,
                timeout,
                &[TAG_PORT_STATISTICS],
                REQUEST_ATTEMPTS,
            ) else {
                continue;
            };
            let Ok(stat) = PortStats::decode(&ret) else {
                continue;
            };
            if !stat.stats.is_empty() {
                let name = iface.name.clone();
                cache.insert(self.hostname.clone(), name.clone());
                ctx.record_detected_iface(&name);
                info!(
                    "auto-detected network interface '{}' for switch {} (cached for subsequent probes)",
                    name, self.hostname
                );
                return Ok(name);
            }
        }

        Err(anyhow!(
            "failed to find accessible network interface to {}",
            self.hostname
        ))
    }

    pub fn port_stat(&self, ctx: &ProbeContext) -> Result<PortStats, Error> {
        PortStats::decode(&self.request(ctx, &[TAG_PORT_STATISTICS])?)
    }

    pub fn speed_stat(&self, ctx: &ProbeContext) -> Result<SpeedStats, Error> {
        SpeedStats::decode(&self.request(ctx, &[TAG_PORT_STATUS])?)
    }

    /// Request the VLAN configuration ( engine mode, per-port VLAN ID,
    /// port-based or 802.1Q membership ).
    ///
    /// The switch answers a multi-tag request in the order the tags
    /// were requested, but stops at the first tag the VLAN engine does
    /// not use ( e.g. the port-based membership tag on an 802.1Q
    /// switch ) and drops everything from that point on. The engine
    /// mode is only known from the answer itself, so the membership
    /// tag has to be requested in a second query:
    ///
    /// 1. the VLAN engine mode and the per-port VLAN ID ( answered
    ///    fully by all observed firmware versions ), then
    /// 2. the membership tag matching the engine mode.
    ///
    /// A failed membership query degrades to missing membership data;
    /// the probe only fails when the engine/PVID query fails.
    pub fn vlan_stat(&self, ctx: &ProbeContext) -> Result<VlanStats, Error> {
        let mut stat = self.vlan_tag(ctx, &[TAG_VLAN_TYPE, TAG_VLAN_PVID])?;
        let membership_tag = match stat.engine {
            Some(1) | Some(2) => Some(TAG_VLAN_PORT_CONF),
            Some(3) | Some(4) => Some(TAG_VLAN_802_1Q_CONF),
            _ => None,
        };
        // Missing membership data is reported as such; the
        // engine mode and the PVIDs are kept.
        if let Some(tag) = membership_tag
            && let Ok(v) = self.vlan_tag(ctx, std::slice::from_ref(&tag))
        {
            stat.memberships = v.memberships;
        }
        Ok(stat)
    }

    /// Request VLAN tags and decode the answer.
    fn vlan_tag(&self, ctx: &ProbeContext, tags: &[u16]) -> Result<VlanStats, Error> {
        VlanStats::decode(&self.request(ctx, tags)?)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Human readable request / response logging ( debug level )
// ---------------------------------------------------------------------------------------------------------------------

/// Format a MAC address as "aa:bb:cc:dd:ee:ff".
fn mac_text(mac: [u8; 6]) -> String {
    mac.iter()
        .map(|b| format!("{:02x}", b))
        .collect::<Vec<_>>()
        .join(":")
}

/// Format the bytes as a space separated hex dump.
fn hex_text(data: &[u8]) -> String {
    data.iter()
        .map(|b| format!("{:02x}", b))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Format the bytes as a space separated hex dump, truncated to `max`
/// bytes ( large packets, e.g. the per-port statistics of a 16-port
/// switch, would otherwise span a huge single log line ).
fn hex_text_truncated(data: &[u8], max: usize) -> String {
    if data.len() <= max {
        hex_text(data)
    } else {
        format!(
            "{} ... ( {} bytes total )",
            hex_text(&data[..max]),
            data.len()
        )
    }
}

/// The sequence number of the packet as text ( "( none )" when the
/// packet does not carry an NSDP header at all ).
fn seq_text(dat: &[u8]) -> String {
    match QueryResponse::seq(dat) {
        Some(seq) => format!("{:04x}", seq),
        None => "( none )".to_string(),
    }
}

/// The human readable name of an NSDP attribute tag.
fn tag_name(tag: u16) -> &'static str {
    match tag {
        TAG_PORT_STATISTICS => "port statistics",
        TAG_PORT_STATUS => "port status ( link speed / duplex )",
        TAG_VLAN_TYPE => "VLAN engine mode",
        TAG_VLAN_PORT_CONF => "VLAN port membership ( port-based )",
        TAG_VLAN_802_1Q_CONF => "VLAN 802.1Q membership",
        TAG_VLAN_PVID => "VLAN PVID",
        _ => "unknown tag",
    }
}

/// The human readable form of a port status byte.
fn link_text(status: u8) -> &'static str {
    match status {
        0 => "link down",
        1 => "10Mbps half-duplex",
        2 => "10Mbps full-duplex",
        3 => "100Mbps half-duplex",
        4 => "100Mbps full-duplex",
        5 => "1Gbps full-duplex",
        6 | 0xff => "10Gbps full-duplex",
        _ => "unknown status",
    }
}

/// Format a list of ports as "[ 1, 2, 3 ]" ( "( none )" when empty ).
fn ports_text(ports: &[u8]) -> String {
    if ports.is_empty() {
        "( none )".to_string()
    } else {
        format!(
            "[ {} ]",
            ports
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

/// Describe an outgoing NSDP query in a human readable form ( one line
/// per field, the raw packet as a hex dump at the end ).
fn describe_request(
    host: &str,
    if_name: &str,
    attempt: u32,
    attempts: u32,
    req: &QueryRequest,
    raw: &[u8],
) -> String {
    let tags = req
        .tags
        .iter()
        .map(|t| format!("{:04x} ( {} )", t, tag_name(*t)))
        .collect::<Vec<_>>()
        .join(", ");
    [
        format!(
            "NSDP query to {}:{} via {} ( attempt {}/{} )",
            host, 63322, if_name, attempt, attempts
        ),
        format!(
            "  seq={:04x} src={} dst={}",
            req.seq,
            mac_text(req.src_mac),
            mac_text(req.dst_mac)
        ),
        format!("  tags: {}", tags),
        format!("  raw: {}", hex_text(raw)),
    ]
    .join("\n")
}

/// Describe the value of a single ( tag, value ) pair of an NSDP
/// response in a human readable form.
fn describe_tlv(tag: u16, val: &[u8]) -> String {
    match tag {
        // The parsers are lenient about the entry length ( the firmware
        // may truncate the response ), so a short entry is reported as
        // unparseable instead of being indexed out of bounds.
        TAG_PORT_STATISTICS => match ResponseParser::port_stats().parse(val) {
            Ok(((port_no, metrics), _)) if metrics.len() >= 6 => format!(
                "port {}: rx={} tx={} errors={}",
                port_no, metrics[0], metrics[1], metrics[5]
            ),
            _ => format!("unparseable ( raw: {} )", hex_text(val)),
        },
        TAG_PORT_STATUS => match ResponseParser::speed_stats().parse(val) {
            Ok(((port_no, metrics), _)) if !metrics.is_empty() => {
                format!("port {}: {}", port_no, link_text(metrics[0]))
            }
            _ => format!("unparseable ( raw: {} )", hex_text(val)),
        },
        TAG_VLAN_TYPE => match val.first() {
            Some(&mode) => format!("engine: {}", engine_text(mode)),
            None => format!("unparseable ( raw: {} )", hex_text(val)),
        },
        TAG_VLAN_PORT_CONF => {
            if val.len() < 3 {
                format!("unparseable ( raw: {} )", hex_text(val))
            } else {
                let vlan = u16::from_be_bytes([val[0], val[1]]);
                format!(
                    "vlan {}: members {}",
                    vlan,
                    ports_text(&bitmap_ports(&val[2..]))
                )
            }
        }
        TAG_VLAN_802_1Q_CONF => {
            if val.len() < 4 || !(val.len() - 2).is_multiple_of(2) {
                format!("unparseable ( raw: {} )", hex_text(val))
            } else {
                let vlan = u16::from_be_bytes([val[0], val[1]]);
                let half = (val.len() - 2) / 2;
                format!(
                    "vlan {}: members {}, tagged {}",
                    vlan,
                    ports_text(&bitmap_ports(&val[2..2 + half])),
                    ports_text(&bitmap_ports(&val[2 + half..]))
                )
            }
        }
        TAG_VLAN_PVID => {
            if val.len() < 3 {
                format!("unparseable ( raw: {} )", hex_text(val))
            } else {
                format!(
                    "port {}: pvid {}",
                    val[0],
                    u16::from_be_bytes([val[1], val[2]])
                )
            }
        }
        _ => hex_text(val),
    }
}

/// Describe a received NSDP response in a human readable form: the
/// sequence number, each ( tag, value ) pair decoded to plain text and
/// the raw packet as a hex dump.
fn describe_response(from: &SocketAddr, if_name: &str, raw: &[u8]) -> String {
    let mut lines = vec![format!(
        "NSDP response from {} via {} ( {} bytes )",
        from,
        if_name,
        raw.len()
    )];
    match QueryResponse::seq(raw) {
        Some(seq) => lines.push(format!("  seq={:04x}", seq)),
        None => lines.push("  ( not a valid NSDP response )".to_string()),
    }
    match QueryResponse::decode(raw) {
        Ok(tlvs) if !tlvs.is_empty() => {
            for (tag, val) in tlvs {
                lines.push(format!(
                    "  {:04x} {} ( {} bytes ): {}",
                    tag,
                    tag_name(tag),
                    val.len(),
                    describe_tlv(tag, &val)
                ));
            }
        }
        Ok(_) => lines.push("  ( no data in the response )".to_string()),
        Err(e) => lines.push(format!("  failed to decode: {}", e)),
    }
    lines.push(format!("  raw: {}", hex_text_truncated(raw, 128)));
    lines.join("\n")
}

// ---------------------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::protocol::TAG_PORT_STATUS;
    use crate::core::testutil::nsdp_response;

    #[test]
    fn test_iface_priority_common_names_first() {
        // Common physical / management names rank before the virtual
        // interfaces of container runtimes and network plugins.
        assert!(iface_priority("eth0") < iface_priority("cilium_net"));
        assert!(iface_priority("eth0") < iface_priority("lxc1d966e2ab760"));
        assert!(iface_priority("eno1") < iface_priority("veth0"));
        assert!(iface_priority("eth0") < iface_priority("eno1"));
        assert!(iface_priority("eno1") < iface_priority("enp1s0"));
        assert!(iface_priority("enp1s0") < iface_priority("bond0"));
        assert!(iface_priority("bond0") < iface_priority("wlan0"));
        assert!(iface_priority("wlan0") < iface_priority("tun0"));
        assert_eq!(iface_priority("br0"), iface_priority("bond0"));
    }

    #[test]
    fn test_candidate_order_detected_first() {
        // The interfaces that already reached a switch ( in the order of
        // their first success ) come before everything else.
        let detected = vec![String::from("eno1"), String::from("eth0")];
        let eth0 = candidate_order("eth0", &detected);
        let eno1 = candidate_order("eno1", &detected);
        let enp1 = candidate_order("enp1s0", &detected);
        let other = candidate_order("cilium_net", &detected);
        assert!(eno1 < eth0, "first success stays ahead of later ones");
        assert!(eth0 < enp1, "detected interfaces come before the rest");
        assert!(enp1 < other, "common names come before the rest");

        // Without any detected interface the order is the plain
        // common-name order.
        let empty: Vec<String> = Vec::new();
        assert!(candidate_order("eth0", &empty) < candidate_order("eno1", &empty));
        assert!(candidate_order("eno1", &empty) < candidate_order("cilium_net", &empty));
    }

    #[test]
    fn test_describe_response_human_readable() {
        // Port 1: rx=1 tx=2 errors=3, 1G full-duplex, VLAN 100 tagged.
        let mut stats_body = vec![1u8];
        stats_body.extend_from_slice(&1u64.to_be_bytes());
        stats_body.extend_from_slice(&2u64.to_be_bytes());
        stats_body.extend_from_slice(&[0u8; 24]);
        stats_body.extend_from_slice(&3u64.to_be_bytes());
        let dat = nsdp_response(
            0x1234,
            &[
                (0x1000, &stats_body),
                (0x0c00, &[1, 5, 1]),
                (0x2000, &[3]),
                (0x2800, &[0, 100, 0x80, 0x80]),
                (0x3000, &[1, 0, 100]),
                (0x9999, &[0xab, 0xcd]),
            ],
        );

        let text = describe_response(&"192.168.0.1:63322".parse().unwrap(), "eth0", &dat);

        assert!(
            text.contains("NSDP response from 192.168.0.1:63322 via eth0"),
            "{}",
            text
        );
        assert!(text.contains("  seq=1234"), "{}", text);
        for expected in [
            "1000 port statistics ( 49 bytes ): port 1: rx=1 tx=2 errors=3",
            "0c00 port status ( link speed / duplex ) ( 3 bytes ): port 1: 1Gbps full-duplex",
            "2000 VLAN engine mode ( 1 bytes ): engine: 802.1Q basic",
            "2800 VLAN 802.1Q membership ( 4 bytes ): vlan 100: members [ 1 ], tagged [ 1 ]",
            "3000 VLAN PVID ( 3 bytes ): port 1: pvid 100",
            "9999 unknown tag ( 2 bytes ): ab cd",
            "  raw: 01 02",
        ] {
            assert!(text.contains(expected), "missing '{}':\n{}", expected, text);
        }
    }

    #[test]
    fn test_describe_request_human_readable() {
        // HardwareAddr has no public constructor for non-zero MACs, so
        // both addresses are the all-zero default here.
        let req = QueryRequest::new(
            &[TAG_PORT_STATISTICS, TAG_PORT_STATUS],
            HardwareAddr::zero(),
            HardwareAddr::zero(),
        );
        let raw = req.encode();

        let text = describe_request("192.168.0.1", "eth0", 2, 2, &req, &raw);

        assert!(
            text.contains("NSDP query to 192.168.0.1:63322 via eth0 ( attempt 2/2 )"),
            "{}",
            text
        );
        assert!(
            text.contains("src=00:00:00:00:00:00 dst=00:00:00:00:00:00"),
            "{}",
            text
        );
        assert!(
            text.contains(
                "tags: 1000 ( port statistics ), 0c00 ( port status ( link speed / duplex ) )"
            ),
            "{}",
            text
        );
        assert!(text.contains("  raw: 01 01"), "{}", text);
    }
}
