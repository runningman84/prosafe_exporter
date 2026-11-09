//! The outputs of the exporter ( how the probe results are presented ).
//!
//! - `cli`: the one-shot ASCII port map ( the `--map` option );
//! - `prometheus`: the Prometheus metrics ( the `prosafe_*` gauges of the
//!   probe of the targets and the process metrics of the exporter );
//! - `web`: the web server ( the `/`, `/metrics`, `/probe` and `/healthz`
//!   endpoints ).

pub mod cli;
pub mod prometheus;
pub mod web;
