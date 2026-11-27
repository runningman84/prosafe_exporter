//! Shared test helpers ( only compiled in the test build ): the
//! builder of NSDP responses and the state that serializes the tests
//! that run a fake switch.

use std::sync::Mutex;

/// The NSDP port a fake switch listens on ( the NSDP management port
/// of the real switches ).
pub const FAKE_SWITCH_PORT: u16 = 63322;

/// Serializes the tests that run a fake switch: they all listen on
/// the same UDP port ( which can be bound only once per process ),
/// and cargo runs the tests on parallel threads.
pub static FAKE_SWITCH_LOCK: Mutex<()> = Mutex::new(());

/// Build a minimal NSDP response with the given sequence number and
/// ( tag, body ) pairs: the 32-byte header ( the NSDP magic and the
/// sequence number at the offsets the decoders read ), the TLVs, the
/// 0xffff 0x0000 terminator.
pub fn nsdp_response(seq: u16, tlvs: &[(u16, &[u8])]) -> Vec<u8> {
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
