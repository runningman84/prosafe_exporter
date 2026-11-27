//! The data types decoded from the NSDP responses: the per-port
//! statistics, the per-port link status ( speed + duplex ) and the VLAN
//! configuration ( engine mode, per-port VLAN ID, VLAN memberships ).

use crate::core::protocol::{
    QueryResponse, ResponseParser, TAG_PORT_STATISTICS, TAG_PORT_STATUS, TAG_VLAN_802_1Q_CONF,
    TAG_VLAN_PORT_CONF, TAG_VLAN_PVID, TAG_VLAN_TYPE,
};
use anyhow::{Error, anyhow};
use combine::{Parser, any};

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
    pub(crate) fn decode(dat: &[u8]) -> Result<Self, Error> {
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
            // The parser is lenient about the number of counters the entry
            // carries ( the firmware may truncate the response ), so a
            // short entry is rejected instead of indexed out of bounds.
            if metrics.len() < 6 {
                return Err(anyhow!(
                    "failed to parse: port statistics entry for port {} too short ( {} counter(s), need 6 )",
                    port_no,
                    metrics.len()
                ));
            }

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
    pub(crate) fn decode(dat: &[u8]) -> Result<Self, Error> {
        let mut stats = Vec::new();
        for (tag, d) in QueryResponse::decode(dat)? {
            if tag != TAG_PORT_STATUS {
                continue;
            }
            let ((port_no, metrics), _rest) = ResponseParser::speed_stats()
                .parse(d.as_slice())
                .map_err(|x| anyhow!("failed to parse: {:?}", x))?;
            // The parser is lenient about the number of bytes the entry
            // carries ( the firmware may truncate the response ), so a
            // short entry is rejected instead of indexed out of bounds.
            if metrics.is_empty() {
                return Err(anyhow!(
                    "failed to parse: port status entry for port {} too short ( missing the link status byte )",
                    port_no
                ));
            }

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
pub(crate) fn bitmap_ports(bitmap: &[u8]) -> Vec<u8> {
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
    pub(crate) fn decode(dat: &[u8]) -> Result<Self, Error> {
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
// Display
// ---------------------------------------------------------------------------------------------------------------------

/// The human readable form of the VLAN engine mode.
pub fn engine_text(mode: u8) -> &'static str {
    match mode {
        0 => "disabled",
        1 => "port basic",
        2 => "port advanced",
        3 => "802.1Q basic",
        4 => "802.1Q advanced",
        _ => "unknown mode",
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::testutil::nsdp_response;
    use hex_literal::*;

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

    #[test]
    fn test_port_stat_decode_short_body_is_an_error() {
        // A 0x1000 entry with too few counters used to panic the decoder
        // ( index out of bounds ): the lenient parser accepts a short
        // entry ( the firmware truncation ), so the decoder has to reject
        // it. A one-byte body and a five-counter body are both errors; a
        // complete entry still decodes.
        let short = nsdp_response(0x1234, &[(0x1000, &[1u8])]);
        assert!(PortStats::decode(&short).is_err());

        let mut five_counters = vec![1u8];
        for _ in 0..5 {
            five_counters.extend_from_slice(&1u64.to_be_bytes());
        }
        assert!(PortStats::decode(&nsdp_response(0x1234, &[(0x1000, &five_counters)])).is_err());

        let mut full = vec![1u8];
        for value in [1u64, 2, 3, 4, 5, 6] {
            full.extend_from_slice(&value.to_be_bytes());
        }
        let stat = PortStats::decode(&nsdp_response(0x1234, &[(0x1000, &full)])).unwrap();
        assert_eq!(
            stat.stats,
            vec![PortStat {
                port_no: 1,
                recv_bytes: 1,
                send_bytes: 2,
                error_pkts: 6,
            }]
        );
    }

    #[test]
    fn test_speed_stat_decode_short_body_is_an_error() {
        // A 0x0c00 entry without the status byte used to panic the
        // decoder ( index out of bounds ); it must be an error. The
        // third ( undocumented ) byte may be missing or present.
        let short = nsdp_response(0x1234, &[(0x0c00, &[1u8])]);
        assert!(SpeedStats::decode(&short).is_err());

        let stat = SpeedStats::decode(&nsdp_response(0x1234, &[(0x0c00, &[1, 5])])).unwrap();
        assert_eq!(
            stat.stats,
            vec![SpeedStat {
                port_no: 1,
                link: Link::Speed1Gbps,
                duplex: Some(Duplex::Full),
            }]
        );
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
