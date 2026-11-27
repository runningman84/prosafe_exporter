//! The wire format of NSDP, the proprietary protocol the Netgear
//! ProSAFE switches use to answer the queries of the ProSAFE Plus
//! utility: a 32-byte big-endian header followed by a list of
//! ( tag, value ) attributes, each 4 bytes of tag and length plus the
//! value, terminated by the 0xFFFF 0x0000 marker.

use anyhow::{Error, anyhow};
use combine::parser::byte::bytes;
use combine::parser::byte::num::{be_u16, be_u64};
use combine::{Parser, any, count, skip_count};
use interfaces::HardwareAddr;

// ---------------------------------------------------------------------------------------------------------------------
// Tags
// ---------------------------------------------------------------------------------------------------------------------

/// The NSDP attribute tags requested from the switch. Only tags whose
/// value layout is documented are requested; unknown response fields are
/// not parsed and not stored.
pub const TAG_PORT_STATISTICS: u16 = 0x1000; // per-port statistics
pub const TAG_PORT_STATUS: u16 = 0x0c00; // per-port link status ( speed + duplex )
pub const TAG_VLAN_TYPE: u16 = 0x2000; // VLAN engine mode
pub const TAG_VLAN_PORT_CONF: u16 = 0x2400; // port-based ( non-802.1Q ) VLAN membership
pub const TAG_VLAN_802_1Q_CONF: u16 = 0x2800; // 802.1Q VLAN membership
pub const TAG_VLAN_PVID: u16 = 0x3000; // per-port VLAN ID
pub const TAG_END: u16 = 0xffff;

// ---------------------------------------------------------------------------------------------------------------------
// QueryRequest
// ---------------------------------------------------------------------------------------------------------------------

pub struct QueryRequest {
    pub(crate) ctype: u16,
    pub(crate) padding1: [u8; 6],
    pub(crate) src_mac: [u8; 6],
    pub(crate) dst_mac: [u8; 6],
    pub(crate) padding2: [u8; 2],
    pub(crate) seq: u16,
    pub(crate) fix: [u8; 8],
    pub(crate) tags: Vec<u16>,
}

impl QueryRequest {
    pub fn new(tags: &[u16], src_mac: HardwareAddr, dst_mac: HardwareAddr) -> Self {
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
    pub fn encode(&self) -> Vec<u8> {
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

pub struct ResponseParser;

impl ResponseParser {
    pub fn header<'a>() -> impl Parser<&'a [u8], Output = (u16, u16)> {
        bytes(&[0x01, 0x02])
            .and(be_u16())
            .and(be_u16())
            .and(skip_count(26, any()))
            .map(|(((_a, b), c), _d)| (b, c))
    }

    pub fn payload_header<'a>() -> impl Parser<&'a [u8], Output = (u16, u16)> {
        be_u16().and(be_u16())
    }

    pub fn payload_body<'a>(len: u16) -> impl Parser<&'a [u8], Output = Vec<u8>> {
        count::<Vec<u8>, _, _>(len as usize, any())
    }

    pub fn port_stats<'a>() -> impl Parser<&'a [u8], Output = (u8, Vec<u64>)> {
        any().and(count::<Vec<u64>, _, _>(6, be_u64()))
    }

    pub fn speed_stats<'a>() -> impl Parser<&'a [u8], Output = (u8, Vec<u8>)> {
        any().and(count::<Vec<u8>, _, _>(2, any()))
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// QueryResponse
// ---------------------------------------------------------------------------------------------------------------------

pub struct QueryResponse;

impl QueryResponse {
    /// Sequence number carried in the NSDP response header ( bytes 22..24 ),
    /// if the packet looks like an NSDP response at all.
    pub fn seq(dat: &[u8]) -> Option<u16> {
        if dat.len() >= 24 && dat[0] == 0x01 && dat[1] == 0x02 {
            Some(u16::from_be_bytes([dat[22], dat[23]]))
        } else {
            None
        }
    }

    /// Decode the response into the list of ( tag, value ) pairs.
    pub fn decode(dat: &[u8]) -> Result<Vec<(u16, Vec<u8>)>, Error> {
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
// Tests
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
}
