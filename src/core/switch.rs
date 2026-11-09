//! The client for a Netgear ProSAFE switch: sends the NSDP requests
//! through a network interface, matches the responses by sequence number
//! and retries the request once when the switch does not answer. At the
//! debug log level every request sent and every response received is
//! logged in a human readable form.

use crate::core::protocol::{
    QueryRequest, QueryResponse, ResponseParser, TAG_PORT_STATISTICS, TAG_PORT_STATUS,
    TAG_VLAN_802_1Q_CONF, TAG_VLAN_PORT_CONF, TAG_VLAN_PVID, TAG_VLAN_TYPE,
};
use crate::core::stats::{bitmap_ports, engine_text, PortStats, SpeedStats, VlanStats};
use anyhow::{anyhow, Error};
use combine::{any, Parser};
use interfaces::{HardwareAddr, Interface};
use log::debug;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

/// The number of times each NSDP request is sent. The switches ( and the
/// links in between ) drop requests and replies now and then, so a
/// missing reply is retried before the request is given up on.
const REQUEST_ATTEMPTS: u32 = 2;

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
// Tests
// ---------------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::protocol::TAG_PORT_STATUS;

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
}
