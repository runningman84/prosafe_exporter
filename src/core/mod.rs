use anyhow::{anyhow, Error};
use combine::parser::byte::bytes;
use combine::parser::byte::num::{be_u16, be_u64};
use combine::{any, count, skip_count, Parser};
use interfaces::{HardwareAddr, Interface};
use log::debug;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------------------------------------------------
// QueryRequest
// ---------------------------------------------------------------------------------------------------------------------

/// The NSDP attribute tags requested from the switch. Only tags whose
/// value layout is documented are requested; unknown response fields are
/// not parsed and not stored.
const TAG_PORT_STATISTICS: u16 = 0x1000; // per-port statistics
const TAG_PORT_STATUS: u16 = 0x0c00; // per-port link status ( speed + duplex )
const TAG_VLAN_TYPE: u16 = 0x2000; // VLAN engine mode
const TAG_VLAN_PORT_CONF: u16 = 0x2400; // port-based ( non-802.1Q ) VLAN membership
const TAG_VLAN_802_1Q_CONF: u16 = 0x2800; // 802.1Q VLAN membership
const TAG_VLAN_PVID: u16 = 0x3000; // per-port VLAN ID
const TAG_END: u16 = 0xffff;

/// The number of times each NSDP request is sent. The switches ( and the
/// links in between ) drop requests and replies now and then, so a
/// missing reply is retried before the request is given up on.
const REQUEST_ATTEMPTS: u32 = 2;

struct QueryRequest {
    ctype: u16,
    padding1: [u8; 6],
    src_mac: [u8; 6],
    dst_mac: [u8; 6],
    padding2: [u8; 2],
    seq: u16,
    fix: [u8; 8],
    tags: Vec<u16>,
}

impl QueryRequest {
    fn new(tags: &[u16], src_mac: HardwareAddr, dst_mac: HardwareAddr) -> Self {
        let mut src: [u8; 6] = Default::default();
        let mut dst: [u8; 6] = Default::default();
        src.copy_from_slice(src_mac.as_bytes());
        dst.copy_from_slice(dst_mac.as_bytes());
        QueryRequest {
            ctype: 0x0101u16,
            padding1: [0; 6],
            src_mac: src,
            dst_mac: dst,
            padding2: [0; 2],
            seq: rand::random(),
            fix: [b'N', b'S', b'D', b'P', 0, 0, 0, 0],
            tags: tags.to_vec(),
        }
    }

    /// Serialize the request: the 32-byte big-endian NSDP header, one
    /// empty TLV per requested tag and the 0xFFFF 0x0000 end marker.
    fn encode(&self) -> Vec<u8> {
        let mut buf = [0u8; 32];
        buf[0..2].copy_from_slice(&self.ctype.to_be_bytes());
        buf[2..8].copy_from_slice(&self.padding1);
        buf[8..14].copy_from_slice(&self.src_mac);
        buf[14..20].copy_from_slice(&self.dst_mac);
        buf[20..22].copy_from_slice(&self.padding2);
        buf[22..24].copy_from_slice(&self.seq.to_be_bytes());
        buf[24..32].copy_from_slice(&self.fix);
        let mut out = buf.to_vec();
        for tag in &self.tags {
            out.extend_from_slice(&tag.to_be_bytes());
            out.extend_from_slice(&0u16.to_be_bytes());
        }
        out.extend_from_slice(&TAG_END.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------------------------------------------------

struct ResponseParser;

impl ResponseParser {
    fn header<'a>() -> impl Parser<&'a [u8], Output = (u16, u16)> {
        bytes(&[0x01, 0x02])
            .and(be_u16())
            .and(be_u16())
            .and(skip_count(26, any()))
            .map(|(((_a, b), c), _d)| (b, c))
    }

    fn payload_header<'a>() -> impl Parser<&'a [u8], Output = (u16, u16)> {
        be_u16().and(be_u16())
    }

    fn payload_body<'a>(len: u16) -> impl Parser<&'a [u8], Output = Vec<u8>> {
        count::<Vec<u8>, _, _>(len as usize, any())
    }

    fn port_stats<'a>() -> impl Parser<&'a [u8], Output = (u8, Vec<u64>)> {
        any().and(count::<Vec<u64>, _, _>(6, be_u64()))
    }

    fn speed_stats<'a>() -> impl Parser<&'a [u8], Output = (u8, Vec<u8>)> {
        any().and(count::<Vec<u8>, _, _>(2, any()))
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// QueryResponse
// ---------------------------------------------------------------------------------------------------------------------

struct QueryResponse;

impl QueryResponse {
    /// Sequence number carried in the NSDP response header ( bytes 22..24 ),
    /// if the packet looks like an NSDP response at all.
    fn seq(dat: &[u8]) -> Option<u16> {
        if dat.len() >= 24 && dat[0] == 0x01 && dat[1] == 0x02 {
            Some(u16::from_be_bytes([dat[22], dat[23]]))
        } else {
            None
        }
    }

    /// Decode the response into the list of ( tag, value ) pairs.
    fn decode(dat: &[u8]) -> Result<Vec<(u16, Vec<u8>)>, Error> {
        let (_, rest) = ResponseParser::header()
            .parse(dat)
            .map_err(|x| anyhow!("failed to parse: {:?}", x))?;
        let mut ret = Vec::new();
        let mut buf = rest;
        while !buf.is_empty() {
            let ((tag, len), rest) = ResponseParser::payload_header()
                .parse(buf)
                .map_err(|x| anyhow!("failed to parse: {:?}", x))?;
            buf = rest;

            if tag == TAG_END {
                break;
            }

            let (dat, rest) = ResponseParser::payload_body(len)
                .parse(buf)
                .map_err(|x| anyhow!("failed to parse: {:?}", x))?;
            buf = rest;

            ret.push((tag, dat));
        }

        Ok(ret)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// PortStats
// ---------------------------------------------------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub struct PortStats {
    pub stats: Vec<PortStat>,
}

#[derive(Debug, PartialEq)]
pub struct PortStat {
    pub port_no: u8,
    pub recv_bytes: u64,
    pub send_bytes: u64,
    pub error_pkts: u64,
}

impl PortStats {
    fn decode(dat: &[u8]) -> Result<Self, Error> {
        let mut stats = Vec::new();
        // The port statistics block carries 6 u64 counters; only the
        // received/sent byte counters ( first two ) and the CRC error
        // counter ( last one ) are documented, the rest is not stored.
        for (tag, d) in QueryResponse::decode(dat)? {
            if tag != TAG_PORT_STATISTICS {
                continue;
            }
            let ((port_no, metrics), _rest) = ResponseParser::port_stats()
                .parse(d.as_slice())
                .map_err(|x| anyhow!("failed to parse: {:?}", x))?;

            let stat = PortStat {
                port_no,
                recv_bytes: metrics[0],
                send_bytes: metrics[1],
                error_pkts: metrics[5],
            };
            stats.push(stat);
        }

        Ok(PortStats { stats })
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// SpeedStats
// ---------------------------------------------------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub struct SpeedStats {
    pub stats: Vec<SpeedStat>,
}

/// The duplex mode of a link.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Duplex {
    Half,
    Full,
}

#[derive(Debug, PartialEq)]
pub struct SpeedStat {
    pub port_no: u8,
    pub link: Link,
    /// The duplex mode ( None when the link is down or the status is
    /// unknown ).
    pub duplex: Option<Duplex>,
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Link {
    None,
    Speed10Mbps,
    Speed100Mbps,
    Speed1Gbps,
    Speed10Gbps,
    Unknown,
}

impl SpeedStats {
    fn decode(dat: &[u8]) -> Result<Self, Error> {
        let mut stats = Vec::new();
        for (tag, d) in QueryResponse::decode(dat)? {
            if tag != TAG_PORT_STATUS {
                continue;
            }
            let ((port_no, metrics), _rest) = ResponseParser::speed_stats()
                .parse(d.as_slice())
                .map_err(|x| anyhow!("failed to parse: {:?}", x))?;

            // The status byte encodes speed and duplex: 0 down, 1 10M
            // half, 2 10M full, 3 100M half, 4 100M full, 5 1G full,
            // 6/0xFF 10G full. The third byte of the block is not
            // documented for this switch generation and is ignored.
            let (link, duplex) = match metrics[0] {
                0 => (Link::None, None),
                1 => (Link::Speed10Mbps, Some(Duplex::Half)),
                2 => (Link::Speed10Mbps, Some(Duplex::Full)),
                3 => (Link::Speed100Mbps, Some(Duplex::Half)),
                4 => (Link::Speed100Mbps, Some(Duplex::Full)),
                5 => (Link::Speed1Gbps, Some(Duplex::Full)),
                6 | 0xff => (Link::Speed10Gbps, Some(Duplex::Full)),
                _ => (Link::Unknown, None),
            };

            let stat = SpeedStat {
                port_no,
                link,
                duplex,
            };
            stats.push(stat);
        }

        Ok(SpeedStats { stats })
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// VlanStats
// ---------------------------------------------------------------------------------------------------------------------

#[derive(Debug, PartialEq, Clone)]
pub struct VlanStats {
    /// The VLAN engine mode ( 0 disabled, 1 port basic, 2 port advanced,
    /// 3 802.1Q basic, 4 802.1Q advanced ).
    pub engine: Option<u8>,
    /// The per-port VLAN ID ( PVID ).
    pub pvids: Vec<VlanPvid>,
    /// The VLAN memberships: one entry per VLAN; port-based ( non-802.1Q
    /// ) and 802.1Q memberships are reported in the same list ( port-based
    /// memberships have no tagged ports ).
    pub memberships: Vec<VlanMembership>,
}

#[derive(Debug, PartialEq, Clone)]
pub struct VlanPvid {
    pub port_no: u8,
    pub pvid: u16,
}

#[derive(Debug, PartialEq, Clone)]
pub struct VlanMembership {
    pub vlan: u16,
    /// The ports that are members of the VLAN.
    pub member_ports: Vec<u8>,
    /// The tagged members of the VLAN ( a subset of `member_ports` for
    /// 802.1Q VLANs; empty for port-based VLANs ).
    pub tagged_ports: Vec<u8>,
}

/// Expand a port bitmap ( MSB-first, 1-based: bit 7 of byte 0 is port 1 )
/// into the list of set ports.
fn bitmap_ports(bitmap: &[u8]) -> Vec<u8> {
    let mut ports = Vec::new();
    for (byte_no, byte) in bitmap.iter().enumerate() {
        for bit in 0..8 {
            if byte & (0x80 >> bit) != 0 {
                ports.push(byte_no as u8 * 8 + bit as u8 + 1);
            }
        }
    }
    ports
}

impl VlanStats {
    fn decode(dat: &[u8]) -> Result<Self, Error> {
        let mut engine = None;
        let mut pvids = Vec::new();
        let mut memberships = Vec::new();

        for (tag, d) in QueryResponse::decode(dat)? {
            match tag {
                TAG_VLAN_TYPE => {
                    let (mode, _rest) = any()
                        .parse(d.as_slice())
                        .map_err(|x| anyhow!("failed to parse: {:?}", x))?;
                    engine = Some(mode);
                }
                TAG_VLAN_PORT_CONF => {
                    if d.len() < 3 {
                        return Err(anyhow!("failed to parse: VLAN port conf too short"));
                    }
                    let vlan = u16::from_be_bytes([d[0], d[1]]);
                    let member_ports = bitmap_ports(&d[2..]);
                    memberships.push(VlanMembership {
                        vlan,
                        member_ports,
                        tagged_ports: Vec::new(),
                    });
                }
                TAG_VLAN_802_1Q_CONF => {
                    // vlan(2) + member bitmap + tagged bitmap ( equal width )
                    if d.len() < 4 || (d.len() - 2) % 2 != 0 {
                        return Err(anyhow!("failed to parse: malformed VLAN 802.1Q conf"));
                    }
                    let vlan = u16::from_be_bytes([d[0], d[1]]);
                    let half = (d.len() - 2) / 2;
                    let member_ports = bitmap_ports(&d[2..2 + half]);
                    let tagged_ports = bitmap_ports(&d[2 + half..]);
                    memberships.push(VlanMembership {
                        vlan,
                        member_ports,
                        tagged_ports,
                    });
                }
                TAG_VLAN_PVID => {
                    if d.len() < 3 {
                        return Err(anyhow!("failed to parse: VLAN PVID too short"));
                    }
                    pvids.push(VlanPvid {
                        port_no: d[0],
                        pvid: u16::from_be_bytes([d[1], d[2]]),
                    });
                }
                // Tags the decoders do not handle ( e.g. a switch that only
                // answers some of a multi-tag request ) are ignored.
                _ => {}
            }
        }

        Ok(VlanStats {
            engine,
            pvids,
            memberships,
        })
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// ProSafeSwitch
// ---------------------------------------------------------------------------------------------------------------------

pub struct ProSafeSwitch {
    hostname: String,
    if_name: String,
    bind_port: u16,
    timeout: Duration,
}

impl ProSafeSwitch {
    /// `bind_port` is the local UDP port the switch replies to ( the
    /// "talk back" port ); it is 63321 by default. `timeout` bounds each
    /// NSDP request.
    pub fn new(hostname: &str, if_name: &str, bind_port: u16, timeout: Duration) -> Self {
        ProSafeSwitch {
            hostname: String::from(hostname),
            if_name: String::from(if_name),
            bind_port,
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

            let socket = UdpSocket::bind(("0.0.0.0", self.bind_port))?;
            socket.send_to(&raw, sw_addr)?;

            let mut buf = [0; 1308];
            let deadline = Instant::now() + timeout;
            loop {
                let _ = socket.set_read_timeout(Some(
                    deadline.saturating_duration_since(Instant::now()),
                ));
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

    fn request(&self, tags: &[u16]) -> Result<Vec<u8>, Error> {
        self.request_on(&self.if_name, self.timeout, tags, REQUEST_ATTEMPTS)
    }

    /// Search for a non-loopback interface that reaches the switch. Each
    /// probe request is bounded by `timeout` and, if `deadline` is given,
    /// the whole scan stops once the deadline has passed, so that a probe
    /// always stays within its per-target time budget.
    pub fn find_iface(&self, timeout: Duration, deadline: Option<Instant>) -> Result<String, Error> {
        let ifaces =
            Interface::get_all().map_err(|_| anyhow!("failed to get network interfaces"))?;

        for iface in ifaces {
            // The switch is never reachable over the loopback interface.
            if iface.is_loopback() {
                continue;
            }

            if let Some(deadline) = deadline {
                if Instant::now() >= deadline {
                    return Err(anyhow!(
                        "time budget exhausted while searching for an interface to reach {}",
                        self.hostname
                    ));
                }
            }

            // A failed request (timeout, no route, no MAC, ...) or a
            // non-NSDP reply just means this interface does not reach the
            // switch; keep looking.
            let Ok(ret) = self.request_on(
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
                return Ok(iface.name.clone());
            }
        }

        Err(anyhow!(
            "failed to find accessible network interface to {}",
            self.hostname
        ))
    }

    pub fn port_stat(&self) -> Result<PortStats, Error> {
        PortStats::decode(&self.request(&[TAG_PORT_STATISTICS])?)
    }

    pub fn speed_stat(&self) -> Result<SpeedStats, Error> {
        SpeedStats::decode(&self.request(&[TAG_PORT_STATUS])?)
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
    pub fn vlan_stat(&self) -> Result<VlanStats, Error> {
        let mut stat = self.vlan_tag(&[TAG_VLAN_TYPE, TAG_VLAN_PVID])?;
        let membership_tag = match stat.engine {
            Some(1) | Some(2) => Some(TAG_VLAN_PORT_CONF),
            Some(3) | Some(4) => Some(TAG_VLAN_802_1Q_CONF),
            _ => None,
        };
        if let Some(tag) = membership_tag {
            match self.vlan_tag(std::slice::from_ref(&tag)) {
                Ok(v) => stat.memberships = v.memberships,
                // Missing membership data is reported as such; the
                // engine mode and the PVIDs are kept.
                Err(_) => {}
            }
        }
        Ok(stat)
    }

    /// Request VLAN tags and decode the answer.
    fn vlan_tag(&self, tags: &[u16]) -> Result<VlanStats, Error> {
        VlanStats::decode(&self.request(tags)?)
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
        TAG_END => "end of list",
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

/// The human readable form of the VLAN engine mode.
pub(crate) fn engine_text(mode: u8) -> &'static str {
    match mode {
        0 => "disabled",
        1 => "port basic",
        2 => "port advanced",
        3 => "802.1Q basic",
        4 => "802.1Q advanced",
        _ => "unknown mode",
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
    vec![
        format!(
            "NSDP query to {}:{} via {} ( attempt {}/{} )",
            host,
            63322,
            if_name,
            attempt,
            attempts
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
        TAG_PORT_STATISTICS => match ResponseParser::port_stats().parse(val) {
            Ok(((port_no, metrics), _)) => format!(
                "port {}: rx={} tx={} errors={}",
                port_no, metrics[0], metrics[1], metrics[5]
            ),
            Err(_) => format!("unparseable ( raw: {} )", hex_text(val)),
        },
        TAG_PORT_STATUS => match ResponseParser::speed_stats().parse(val) {
            Ok(((port_no, metrics), _)) => {
                format!("port {}: {}", port_no, link_text(metrics[0]))
            }
            Err(_) => format!("unparseable ( raw: {} )", hex_text(val)),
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
            if val.len() < 4 || (val.len() - 2) % 2 != 0 {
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
        _ => format!("{}", hex_text(val)),
    }
}

/// Describe a received NSDP response in a human readable form: the
/// sequence number, each ( tag, value ) pair decoded to plain text and
/// the raw packet as a hex dump.
fn describe_response(from: &SocketAddr, if_name: &str, raw: &[u8]) -> String {
    let mut lines = vec![format!(
        "NSDP response from {} via {} ( {} bytes )",
        from, if_name, raw.len()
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
// Test
// ---------------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use hex_literal::*;

    #[test]
    fn test_query_encode() {
        let req = QueryRequest::new(&[0x1000u16], HardwareAddr::zero(), HardwareAddr::zero());
        let dat = req.encode();
        let expected = hex!(
            "010100000000000000000000000000000000000000000a0a4e5344500000000010000000ffff0000"
        );
        assert_eq!(dat[0..22], expected[0..22]);
        assert_eq!(dat[24..], expected[24..]);
    }

    #[test]
    fn test_port_stat_decode() {
        let dat = hex!(
            "01020000000000000cc47a3a39a808bd436a1596000000804e5344500000000010000031010000001c7e67379200000021fc85e1c40000000000000000000000000000000000000000000000000000000000000000100000310200000053ff78f7460000003581ed74c700000000000000000000000000000000000000000000000000000000000dce56100000310300000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000010000031040000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000001000003105000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000100000310600000177e8658769000001cae4c262b90000000000000000000000000000000000000000000000000000000000000000100000310700000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000010000031080000000027f5c6f700000000450e67bd0000000000000000000000000000000000000000000000000000000000000000ffff0000"
        );
        assert_eq!(QueryResponse::seq(&dat), Some(0x0080));
        let stat = PortStats::decode(&dat).unwrap();

        let expected = PortStats {
            stats: vec![
                PortStat {
                    port_no: 1,
                    recv_bytes: 122379777938,
                    send_bytes: 145970553284,
                    error_pkts: 0,
                },
                PortStat {
                    port_no: 2,
                    recv_bytes: 360768403270,
                    send_bytes: 229813089479,
                    error_pkts: 904790,
                },
                PortStat {
                    port_no: 3,
                    recv_bytes: 0,
                    send_bytes: 0,
                    error_pkts: 0,
                },
                PortStat {
                    port_no: 4,
                    recv_bytes: 0,
                    send_bytes: 0,
                    error_pkts: 0,
                },
                PortStat {
                    port_no: 5,
                    recv_bytes: 0,
                    send_bytes: 0,
                    error_pkts: 0,
                },
                PortStat {
                    port_no: 6,
                    recv_bytes: 1614511703913,
                    send_bytes: 1970932966073,
                    error_pkts: 0,
                },
                PortStat {
                    port_no: 7,
                    recv_bytes: 0,
                    send_bytes: 0,
                    error_pkts: 0,
                },
                PortStat {
                    port_no: 8,
                    recv_bytes: 670418679,
                    send_bytes: 1158571965,
                    error_pkts: 0,
                },
            ],
        };
        assert_eq!(stat, expected);
    }

    #[test]
    fn test_speed_stat_decode() {
        let dat = hex!(
            "01020000000000000cc47a3a39a828c68e6c2ebc000005ab4e534450000000000c0000030100010c0000030201010c0000030302010c0000030403010c0000030504010c0000030605010c0000030706010c000003080701ffff0000"
        );
        let stat = SpeedStats::decode(&dat).unwrap();

        let expected = SpeedStats {
            stats: vec![
                SpeedStat {
                    port_no: 1,
                    link: Link::None,
                    duplex: None,
                },
                SpeedStat {
                    port_no: 2,
                    link: Link::Speed10Mbps,
                    duplex: Some(Duplex::Half),
                },
                SpeedStat {
                    port_no: 3,
                    link: Link::Speed10Mbps,
                    duplex: Some(Duplex::Full),
                },
                SpeedStat {
                    port_no: 4,
                    link: Link::Speed100Mbps,
                    duplex: Some(Duplex::Half),
                },
                SpeedStat {
                    port_no: 5,
                    link: Link::Speed100Mbps,
                    duplex: Some(Duplex::Full),
                },
                SpeedStat {
                    port_no: 6,
                    link: Link::Speed1Gbps,
                    duplex: Some(Duplex::Full),
                },
                SpeedStat {
                    port_no: 7,
                    link: Link::Speed10Gbps,
                    duplex: Some(Duplex::Full),
                },
                SpeedStat {
                    port_no: 8,
                    link: Link::Unknown,
                    duplex: None,
                },
            ],
        };
        assert_eq!(stat, expected);
    }

    /// Build a minimal NSDP response carrying the given ( tag, value )
    /// pairs and sequence number.
    fn nsdp_response(seq: u16, tlvs: &[(u16, &[u8])]) -> Vec<u8> {
        let mut buf = vec![0u8; 32];
        buf[0] = 0x01;
        buf[1] = 0x02;
        buf[22..24].copy_from_slice(&seq.to_be_bytes());
        buf[24..28].copy_from_slice(b"NSDP");
        for (tag, body) in tlvs {
            buf.extend_from_slice(&tag.to_be_bytes());
            buf.extend_from_slice(&(body.len() as u16).to_be_bytes());
            buf.extend_from_slice(body);
        }
        buf.extend_from_slice(&[0xff, 0xff, 0x00, 0x00]);
        buf
    }

    #[test]
    fn test_query_encode_multi_tag() {
        let req = QueryRequest::new(
            &[0x2000, 0x2400, 0x2800, 0x3000],
            HardwareAddr::zero(),
            HardwareAddr::zero(),
        );
        let dat = req.encode();
        let expected = hex!(
            "010100000000000000000000000000000000000000000a0a4e5344500000000020000000240000002800000030000000ffff0000"
        );
        assert_eq!(dat[0..22], expected[0..22]);
        assert_eq!(dat[24..], expected[24..]);
    }

    #[test]
    fn test_bitmap_ports() {
        // MSB-first, 1-based: byte 0 bit 0x80 is port 1, bit 0x01 is port 8.
        assert_eq!(bitmap_ports(&[]), Vec::<u8>::new());
        assert_eq!(bitmap_ports(&[0x00]), Vec::<u8>::new());
        assert_eq!(bitmap_ports(&[0x81]), vec![1, 8]);
        assert_eq!(bitmap_ports(&[0xff, 0x00]), vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(bitmap_ports(&[0x00, 0x03]), vec![15, 16]);
        assert_eq!(bitmap_ports(&[0x06, 0x80]), vec![6, 7, 9]);
    }

    #[test]
    fn test_vlan_stat_decode() {
        let dat = nsdp_response(
            0x1234,
            &[
                (0x2000, &[0x03]),
                (0x2800, &[0x00, 0x01, 0xff, 0x00]),
                (0x2800, &[0x00, 0x64, 0x06, 0x02]),
                (0x2400, &[0x00, 0x0a, 0x81]),
                (0x3000, &[0x01, 0x00, 0x01]),
                (0x3000, &[0x03, 0x00, 0x64]),
                (0x3000, &[0x08, 0x00, 0x0a]),
                // Unknown tags ( e.g. from a multi-tag request the switch
                // does not answer ) are ignored.
                (0x9999, &[0x00]),
            ],
        );
        assert_eq!(QueryResponse::seq(&dat), Some(0x1234));
        let stat = VlanStats::decode(&dat).unwrap();

        let expected = VlanStats {
            engine: Some(3),
            pvids: vec![
                VlanPvid {
                    port_no: 1,
                    pvid: 1,
                },
                VlanPvid {
                    port_no: 3,
                    pvid: 100,
                },
                VlanPvid {
                    port_no: 8,
                    pvid: 10,
                },
            ],
            memberships: vec![
                VlanMembership {
                    vlan: 1,
                    member_ports: vec![1, 2, 3, 4, 5, 6, 7, 8],
                    tagged_ports: Vec::new(),
                },
                VlanMembership {
                    vlan: 100,
                    member_ports: vec![6, 7],
                    tagged_ports: vec![7],
                },
                VlanMembership {
                    vlan: 10,
                    member_ports: vec![1, 8],
                    tagged_ports: Vec::new(),
                },
            ],
        };
        assert_eq!(stat, expected);
    }

    #[test]
    fn test_vlan_8021q_conf_16_port_decode() {
        // A 16-port switch: the member and tagged bitmaps are two bytes
        // wide there ( one byte per 8 ports, MSB-first ).
        let dat = nsdp_response(
            0x1234,
            &[
                // vlan 1: all 16 ports untagged
                (0x2800, &[0x00, 0x01, 0xff, 0xff, 0x00, 0x00]),
                // vlan 10: ports 9, 10, 11 (byte 1 = 0b11100000 ) tagged
                (0x2800, &[0x00, 0x0a, 0x00, 0xe0, 0x00, 0xe0]),
                // vlan 80: ports 1, 11 members; port 1 tagged
                (0x2800, &[0x00, 0x50, 0x80, 0x20, 0x80, 0x00]),
            ],
        );
        let stat = VlanStats::decode(&dat).unwrap();

        let expected = VlanStats {
            engine: None,
            pvids: Vec::new(),
            memberships: vec![
                VlanMembership {
                    vlan: 1,
                    member_ports: (1..=16).collect(),
                    tagged_ports: Vec::new(),
                },
                VlanMembership {
                    vlan: 10,
                    member_ports: vec![9, 10, 11],
                    tagged_ports: vec![9, 10, 11],
                },
                VlanMembership {
                    vlan: 80,
                    member_ports: vec![1, 11],
                    tagged_ports: vec![1],
                },
            ],
        };
        assert_eq!(stat, expected);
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

        let text = describe_response(
            &"192.168.0.1:63322".parse().unwrap(),
            "eth0",
            &dat,
        );

        assert!(text.contains("NSDP response from 192.168.0.1:63322 via eth0"), "{}", text);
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
            text.contains("tags: 1000 ( port statistics ), 0c00 ( port status ( link speed / duplex ) )"),
            "{}",
            text
        );
        assert!(text.contains("  raw: 01 01"), "{}", text);
    }

    #[test]
    fn test_vlan_empty_response_with_truncation_marker() {
        // Older firmware aborts a VLAN request that contains the
        // port-based conf tag ( 0x2400 ) and answers with an empty TLV
        // list plus a marker in the header ( 02 00 24 00 00 00 ). That
        // must decode to " no data " rather than an error.
        let mut dat = vec![0u8; 32];
        dat[0] = 0x01;
        dat[1] = 0x02;
        dat[2..8].copy_from_slice(&[0x02, 0x00, 0x24, 0x00, 0x00, 0x00]);
        dat[22..24].copy_from_slice(&0x1234u16.to_be_bytes());
        dat[24..28].copy_from_slice(b"NSDP");
        dat.extend_from_slice(&[0xff, 0xff, 0x00, 0x00]);

        assert_eq!(QueryResponse::seq(&dat), Some(0x1234));
        let stat = VlanStats::decode(&dat).unwrap();
        assert_eq!(stat.engine, None);
        assert!(stat.pvids.is_empty());
        assert!(stat.memberships.is_empty());
    }
}
