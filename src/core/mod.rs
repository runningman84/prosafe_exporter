//! The core of the exporter: everything that is specific to the Netgear
//! ProSAFE switches, independent of how the results are presented.
//!
//! - `protocol`: the wire format of NSDP, the proprietary query protocol
//!   of the switches ( request encoding, response decoding ).
//! - `stats`: the data types decoded from the responses ( per-port
//!   statistics, link status, VLAN configuration ).
//! - `switch`: the client of one switch ( sending the NSDP requests
//!   through a network interface, auto-detecting the interface that
//!   reaches the switch, the human readable debug logging ) and the
//!   shared probe state of the process ( `ProbeContext`: the UDP talk
//!   back port, the interface caches, the configured default interface,
//!   the HTTP diagnostics runtime ).
//! - `map`: the probe result of one target ( the "port map" of the
//!   switch: the link state of every port plus the expectations of the
//!   config file and the VLAN configuration ) and the probe itself; the
//!   common data model of every output.
//! - `link_topology`: the interconnect links of the switches ( the
//!   "link topology", derived from the `uplink` annotations of the
//!   config file ) and the graph descriptions of them ( Mermaid,
//!   Graphviz DOT ).
//! - `vlan_topology`: the VLANs of the switch set ( the member ports of
//!   every VLAN on every switch, with the connectivity of every VLAN
//!   over the uplinks that carry the VLAN ) and the graph descriptions
//!   of them ( Mermaid, Graphviz DOT ).

pub mod link_topology;
pub mod map;
pub mod protocol;
pub mod stats;
pub mod switch;
pub mod vlan_topology;

#[cfg(test)]
pub mod testutil;

pub use stats::*;
pub use switch::{ProSafeSwitch, ProbeContext};
