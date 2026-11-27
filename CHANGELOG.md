# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- `?theme=dark` / `?theme=light` query parameters for the web pages ( the default follows the `prefers-color-scheme` setting of the browser )
- Golden test of the `/metrics` text output ( metric names, label sets, HELP / TYPE lines )
- NET_RAW capability check at startup with clear error message
- `--default-interface` CLI option and `DEFAULT_INTERFACE` environment variable
- HTTP GET fallback for interface detection when NSDP fails
- `prosafe_vlan_segments` metric for VLAN connectivity monitoring
- VLAN topology section in `--map` output and web UI
- Docker startup documentation with `--cap-add=NET_RAW` requirement
- Semantic release workflow with conventional commits

### Changed
- The per-port metrics ( `prosafe_receive_bytes_total`, `prosafe_transmit_bytes_total`, `prosafe_error_packets_total`, `prosafe_link_speed`, `prosafe_link_duplex`, `prosafe_port_pvid` and the config-file expectations ) carry a `pvid` label: the port VLAN ID of the port as reported by the switch ( empty while the VLAN probe is disabled or the switch does not report one; the last observed PVID is kept while the switch is down ), so the port traffic can be aggregated per VLAN ( e.g. `sum by (pvid) (rate(prosafe_receive_bytes_total[5m]))` )
- Interface auto-detection now orders its candidates: interfaces that already reached another switch ( first success order ) are tried first, then common physical / management names ( `eth*`, `eno*`, other `en*`, `bond*` / `br*`, `wl*` ) before the rest ( e.g. veth / lxc / Cilium interfaces ); speeds up startup on nodes with many virtual interfaces ( e.g. Kubernetes nodes )
- VLAN probe enabled by default (`--probe.vlan` on by default)
- Log level default changed from `warn` to `info`
- README updated to reflect fork (runningman84) and current features
- Dockerfile updated to non-root user with musl build
- Core/output refactor for better modularity
- Ports marked `unused` without a name are listed in the port list of the `--map` output and the port table of the web page with an empty name and the `unused` note ( the port table notes the expectation: unused, expected to be down ), so their number is not missing from the list
- The CSS of the web pages moved from string constants to a static `style.css` file ( embedded at build time )
- The `target` query parameter is parsed by a small percent-decoding query parser; the `url` crate dependency ( and its icu / idna crate tree ) is gone
- The NSDP client state ( interface cache, detected interfaces, default interface, NSDP listen port, shared HTTP runtime ) moved from process-wide statics into a `ProbeContext` that is created in `main` and shared with the probes, so the " one process, one exporter " assumption is explicit
- The repository links of the web footer and the landing page point at the runningman84 fork
- The HTML pages ( `/` and the landing page ) carry `Cache-Control: no-store` and a minimal Content-Security-Policy
- README: documented the platform behavior ( interface binding and the `NET_RAW` check are Linux only; loopback / virtual targets need an explicit interface; the `_total` counters restart after a switch reboot, so `rate()` can dip negative; all probe work is serialized by one process-wide lock )

### Fixed
- Short, malformed NSDP response entries ( port statistics, link speed ) decode as an error instead of panicking on an out-of-range read
- The startup interface scan of auto-detected targets is bounded by a per-target time budget, so a dead target cannot stall the startup on a host with many interfaces
- Spurious `target '...' does not specify a network interface` warning for targets without an explicit interface when `--default-interface` ( or `DEFAULT_INTERFACE` ) is configured: the configured interface is now used directly and the warning is only emitted when the interface is really auto-detected
- Interface auto-detection caching for subsequent scrapes
- Various clippy warnings and formatting issues

## [0.3.0] - 2026-11-09

### Added
- Initial release with Prometheus exporter for NETGEAR ProSAFE switches
- Port statistics, link speed, duplex metrics
- VLAN engine mode, PVID, untagged/tagged membership metrics
- Configuration file with expected speeds, duplex, VLAN config
- Port map (`--map`) with ASCII, Mermaid, DOT output formats
- Link topology and VLAN topology visualization
- Kubernetes deployment manifests
- Docker support
