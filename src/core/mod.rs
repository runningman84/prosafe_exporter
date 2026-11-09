//! The core of the exporter: everything that is specific to the Netgear
//! ProSAFE switches, independent of how the results are presented.
//!
//! - `protocol`: the wire format of NSDP, the proprietary query protocol
//!   of the switches ( request encoding, response decoding ).
//! - `stats`: the data types decoded from the responses ( per-port
//!   statistics, link status, VLAN configuration ).
//! - `switch`: the client of one switch ( sending the NSDP requests
//!   through a network interface, auto-detecting the interface that
//!   reaches the switch, the human readable debug logging ).

pub mod protocol;
pub mod stats;
pub mod switch;

pub use stats::{
    Duplex, Link, PortStat, PortStats, SpeedStat, SpeedStats, VlanMembership, VlanPvid,
    VlanStats, engine_text,
};
pub use switch::ProSafeSwitch;
