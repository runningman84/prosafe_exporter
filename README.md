# prosafe_exporter
[Prometheus](https://prometheus.io) exporter for NETGEAR switches supported by ProSAFE Plus utility.

[![Release](https://github.com/runningman84/prosafe_exporter/actions/workflows/release.yml/badge.svg)](https://github.com/runningman84/prosafe_exporter/actions/workflows/release.yml)
[![Test](https://github.com/runningman84/prosafe_exporter/actions/workflows/test.yml/badge.svg)](https://github.com/runningman84/prosafe_exporter/actions/workflows/test.yml)
[![Crates.io](https://img.shields.io/crates/v/prosafe_exporter.svg)](https://crates.io/crates/prosafe_exporter)
[![codecov](https://codecov.io/gh/runningman84/prosafe_exporter/branch/master/graph/badge.svg)](https://codecov.io/gh/runningman84/prosafe_exporter)

## Exported Metrics

| metric                         | description                                     | labels                         |
| ------------------------------ | ----------------------------------------------- | ------------------------------ |
| prosafe_up                     | The last query is successful                    | switch                         |
| prosafe_probe_duration_seconds | Duration of the last NSDP probe of the target   | switch                         |
| prosafe_receive_bytes_total    | Incoming transfer in bytes                      | switch, port, port_name, pvid  |
| prosafe_transmit_bytes_total   | Outgoing transfer in bytes                      | switch, port, port_name, pvid  |
| prosafe_error_packets_total    | Transfer error in packets                       | switch, port, port_name, pvid  |
| prosafe_link_speed             | Link speed in Mbps                              | switch, port, port_name, pvid  |
| prosafe_expected_link_speed    | Expected link speed of the port in Mbps ( from the config file ) | switch, port, port_name, pvid |
| prosafe_link_duplex            | Duplex mode of the link ( 1: full-duplex, 0: half-duplex ) | switch, port, port_name, pvid |
| prosafe_expected_link_duplex   | Expected duplex mode of the port ( 1: full-duplex, 0: half-duplex ), from the config file | switch, port, port_name, pvid |
| prosafe_port_allow_down        | The port is marked `allow_down` in the config file ( a down link is not unexpected, e.g. a device that is powered off at night ). One sample ( with value 1 ) per marked port | switch, port, port_name, pvid |
| prosafe_port_unused            | The port is marked `unused` in the config file ( a free port: a down link is the expected state, an up link is unexpected ). One sample ( with value 1 ) per marked port | switch, port, port_name, pvid |
| prosafe_vlan_engine            | VLAN engine mode of the switch ( 0: disabled, 1: port basic, 2: port advanced, 3: 802.1Q basic, 4: 802.1Q advanced ) ( only while the VLAN probe is enabled, on by default ) | switch |
| prosafe_port_pvid              | Port VLAN ID ( PVID ) of the port ( only while the VLAN probe is enabled, on by default ) | switch, port, port_name, pvid |
| prosafe_port_vlan_untagged     | 1 if the port is an untagged member of the VLAN ( only while the VLAN probe is enabled, on by default ) | switch, port, port_name, pvid, vlan |
| prosafe_port_vlan_tagged       | 1 if the port is a tagged member of the VLAN ( only while the VLAN probe is enabled, on by default ) | switch, port, port_name, pvid, vlan |
| prosafe_vlan_segments          | The number of connected segments of the VLAN over the uplinks that carry the VLAN ( 1: connected ); one sample per VLAN and member switch, named switches only ( only while the VLAN probe is enabled, on by default ) | switch, vlan, vlan_name |
| prosafe_expected_port_pvid     | Expected port VLAN ID ( PVID ) of the port ( from the config file ) | switch, port, port_name, pvid |
| prosafe_expected_port_vlan_untagged | 1 if the port is expected to be an untagged member of the VLAN ( from the config file ) | switch, port, port_name, pvid, vlan |
| prosafe_expected_port_vlan_tagged   | 1 if the port is expected to be a tagged member of the VLAN ( from the config file ) | switch, port, port_name, pvid, vlan |
| prosafe_build_info             | prosafe_exporter Build information              | version, revision, rustversion |
| process_*                      | Self metrics of the exporter process ( CPU, memory, file descriptors, start time ) |              |

A member of a VLAN is either untagged or tagged on a port ( the same cell states the Netgear UI uses ), so for every ( port, vlan ) pair at most one of `prosafe_port_vlan_untagged` and `prosafe_port_vlan_tagged` is 1; a port that is not a member of the VLAN carries neither sample. The expected counterparts from the [config file](#configuration-file) ( `prosafe_expected_port_pvid`, `prosafe_expected_port_vlan_untagged`, `prosafe_expected_port_vlan_tagged` ) use the same shape and are reported even when the switch is unreachable, so the observed and the expected state can be compared in PromQL ( see the [alerting examples](#configuration-file) ).

`switch`, `port_name` and `vlan_name` carry the names from the [config file](#configuration-file) ( empty when the target, port or VLAN is not named ).

The per-port metrics carry a `pvid` label: the port VLAN ID ( PVID ) of the port as reported by the switch ( while the [VLAN probe](#configuration-file) is enabled, on by default; empty while it is disabled, the switch does not report one, or the switch is down and no PVID was observed before ). Untagged ( PVID ) traffic of a port lands in the VLAN of its PVID, so the label lets you aggregate the port traffic per VLAN ( e.g. `sum by (pvid) (rate(prosafe_receive_bytes_total[5m]))` ). The `pvid` label of the config-file expectations ( `prosafe_expected_*` ) is the same observed PVID, so the observed and the expected state can be compared per VLAN.

`prosafe_receive_bytes_total`, `prosafe_transmit_bytes_total` and `prosafe_error_packets_total` carry the cumulative counters of the switch, exported as gauges with counter semantics. After a switch reboot ( or a port reset ) the counters restart from zero, so a `rate()` window that spans the reboot briefly goes negative: use `increase()` ( which treats a decreasing value as a counter reset ) or expect a single dip sample after every reboot.

## Tested Switches

- XS708E
- GS308E
- GS116Ev2
- GS108Ev3
- GS105Ev2
- GS108PEv3
- JGS524PE

## Install
Download from [release page](https://github.com/runningman84/prosafe_exporter/releases/latest), and extract to any directory ( e.g. `/usr/local/bin` ).
See the example files in `example` directory as below.

| File                             | Description                  |
| -------------------------------- | ---------------------------- |
| example/prosafe_exporter.service | systemd unit file            |
| example/prosafe_exporter.toml    | Example config file          |
| example/prosafe_exporter.map.toml| Example port allocation for `--map` ( three test switches, fictitious names and addresses ) |


If the release build doesn't fit your environment, you can build and install from source code.

```
cargo install prosafe_exporter
```

### Docker

A multi-stage `Dockerfile` (Alpine + musl, non-root user) is included.

```
docker build -t prosafe_exporter .
docker run --rm --network host --cap-add=NET_RAW \
  prosafe_exporter --web.listen-address=:9493 --target switch1:eth0
```

- `--network host` puts the container in the host network namespace so NSDP UDP traffic reaches the switches.
- `--cap-add=NET_RAW` is required to bind sockets to specific network interfaces (SO_BINDTODEVICE). The exporter checks for this capability at startup and exits with a clear error message if it is missing.
- Mount a config file with `-v /path/to/prosafe_exporter.toml:/etc/prosafe_exporter.toml:ro` and add `--config /etc/prosafe_exporter.toml`.

Without Docker, you can grant the capability to the binary directly:

```
sudo setcap cap_net_raw+ep /usr/local/bin/prosafe_exporter
```

## Usage

```
prosafe_exporter --web.listen-address=":9493"
```

The default listen port is 9493.
It can be changed by `--web.listen-address` option.

Static targets probed by `/metrics` are given with `--target` ( e.g. `--target switch1:eth0` ).
`--target` can be repeated or take multiple values ( also comma-separated ) to probe several switches:

```
prosafe_exporter --target switch1:eth0 --target switch2:eth1
```

A target is `host` or `host:if_name`; without `if_name` the network interface is auto-detected at startup and cached for subsequent scrapes ( see below ). Set `--default-interface` ( or `DEFAULT_INTERFACE` ) to use a chosen interface instead of auto-detection for targets without an explicit interface, including `/probe` targets. An explicit `host:if_name` always takes precedence. For example:

```
prosafe_exporter --default-interface eth0 --target switch1 --target switch2:eth1
```

Here `switch1` uses `eth0`, while `switch2` uses its explicitly specified `eth1`. At startup, the exporter also runs an HTTP GET to the switch's web interface via the selected interface ( a best-effort diagnostic; NSDP carries the actual probes ). The diagnostic uses the probe timeout, but never less than 3 seconds, and the check of the selected interface is retried once, because the first request after a boot meets a cold ARP cache and a web server that may still be starting up. If NSDP auto-detection fails but HTTP GET succeeds, it caches the HTTP-reachable interface as a fallback; this confirms IP reachability but does not guarantee NSDP/UDP is allowed.

The auto-detection only tests active ( up, with carrier ) non-loopback interfaces and tries them in a sensible order: the interfaces that already reached another switch ( in the order of their first success ), then the common physical / management names ( `eth*`, `eno*`, other `en*`, `bond*` / `br*`, `wl*` ) and finally the rest. This keeps the startup fast on nodes with many virtual interfaces ( e.g. Kubernetes nodes with veth pairs and Cilium interfaces ), and once one switch is reached through an interface, the same interface is tried for the remaining switches before any other interface.

The `/probe` endpoint (ad-hoc probing of arbitrary targets via `?target=host[:if_name]`) is **enabled by default when no static targets are configured**, and **disabled by default when static targets are configured** (via `--target` or a config file). This prevents arbitrary target probing in production deployments. Re-enable explicitly with `--web.enable-probe` (or `WEB_ENABLE_PROBE=1`).

The replies of the switches are received on a local UDP port ( the "talk back" port, 63321 by default ) that can be changed with `--nsdp.listen-port`.
Note that some ProSAFE switches only reply to requests that are sent from port 63321, so changing the port may keep the switch silent.

The timeout of a single NSDP request ( the port statistics query, the link speed query, the VLAN query and each auto-detection probe ) is 1.0 seconds by default and can be changed with `--probe.timeout`.
A probe of one target takes at most ` ( number_of_interfaces + 4 ) * timeout ` ( the two standard requests plus the two VLAN requests of the VLAN probe, on by default ), so the duration of a scrape stays bounded even if the switches are unreachable ( see [Behavior](#behavior) ).

The VLAN metrics ( engine mode, PVIDs, untagged / tagged port membership ) are extra NSDP requests per target and are only probed while the VLAN probe is enabled ( the single switch `--probe.vlan`, on by default; `--probe.vlan=false` keeps each scrape to the two standard NSDP requests, sends no VLAN query to the switches at all and drops the VLAN metrics from `/metrics`, the VLAN table and the VLAN topology section from the web page at `/` and from the `--map` output ). The switches answer a multi-tag query only up to the first tag their VLAN engine does not use, so the exporter sends two VLAN requests per target: the engine mode and the PVIDs, and then the membership tag matching the reported engine mode.

The VLAN configuration is static in practice, so the probe result is cached per target and reused for `--probe.vlan-ttl` seconds ( 900 by default, 0 disables the cache ). While the cache is fresh, a scrape only re-probes the port statistics and the link speed; if a re-probe after the TTL expires fails, the previous ( stale ) result is reported instead of no data.

The ProSAFE switches need to have the Switch Management Mode set to "Web browser and Plus Utility" for the exporter to work correctly.

### Logging

The log level is set with `--log-level` ( environment variable `LOG_LEVEL` ). All messages are written to stderr with a UTC timestamp ( `[2025-01-02T03:04:05Z] WARN: message` ).

| Level   | What is logged                                                                                          |
| ------- | ------------------------------------------------------------------------------------------------------- |
| error   | Errors ( e.g. a failed startup ).                                                                        |
| warn    | Errors and warnings: unreachable switches, duplicate targets, failed interface detection.            |
| info    | ( default ) Startup status, including the HTTP/UDP ports, selected interfaces, and HTTP GET results. |
| debug   | In addition: every NSDP request sent to the switches and every response received from them, human readable. |

`RUST_LOG` can be used for finer ( but only quieter ) control.

At the debug level each query shows the destination, the sequence number, the requested tags and the raw packet, and each response is decoded tag by tag ( raw dump truncated to the first 128 bytes ):

```
[2025-05-23T10:15:00Z] DEBUG NSDP query to 192.168.0.1:63322 via eth0 ( attempt 1/2 )
  seq=1a2b src=00:11:22:33:44:55 dst=00:00:00:00:00:00
  tags: 1000 ( port statistics )
  raw: 01 01 00 00 00 00 00 00 00 11 22 33 44 55 00 00 00 00 00 00 00 1a 2b 4e 53 44 50 00 00 00 00 10 00 00 00 ff ff 00 00
[2025-05-23T10:15:00Z] DEBUG NSDP response from 192.168.0.1:63322 via eth0 ( 884 bytes )
  seq=1a2b
  1000 port statistics ( 49 bytes ): port 1: rx=13832781 tx=691585799 errors=0
  1000 port statistics ( 49 bytes ): port 2: rx=0 tx=0 errors=0
  0c00 port status ( link speed / duplex ) ( 3 bytes ): port 1: 1Gbps full-duplex
  2000 VLAN engine mode ( 1 bytes ): engine: 802.1Q advanced
  3000 VLAN PVID ( 3 bytes ): port 1: pvid 30
  raw: 01 02 00 00 00 00 00 00 ... ( 884 bytes total )
```

### Configuration File

A TOML config file ( `--config`, environment variable `CONFIG` ) can name switches and ports, define the expected link speed of each port and the expected VLAN configuration of each port, and mark free ports. The switches in the file become probe targets, so you can pass just the file without any `--target`:

```toml
[switches.core]
target = "192.168.0.1:eth0"

[switches.core.ports.1]
name = "uplink"
expected_speed_mbps = 10000
expected_duplex = "full"

[switches.core.ports.2]
name = "rack-1"
expected_speed_mbps = 1000

[switches.core.ports.3]
name = "server"
expected_pvid = 10
expected_untagged_vlans = [ 10 ]
expected_tagged_vlans = [ 100 ]

[switches.core.ports.4]
name = "spare"
unused = true

[vlans]
10 = "servers"
100 = "VoIP"
```

- Each `[switches.<name>]` section names a switch; `target` ( required ) is the target that is probed for it, in the same format as `--target`. The switches are probed as static targets in addition to any `--target` targets.
- Each `[switches.<name>.ports.<port_no>]` section names a port ( `name` ), defines the link speed the port is expected to run at ( `expected_speed_mbps`, in Mbps ) and/or the duplex mode the port is expected to run at ( `expected_duplex`, `"full"` or `"half"` ) and/or the expected VLAN configuration of the port ( `expected_pvid`, `expected_untagged_vlans`, `expected_tagged_vlans`, see below ) and/or marks the port as an uplink ( `uplink`, see below ) and/or marks the port as allowed to be down ( `allow_down`, see below ) and/or unused ( `unused`, see below ). A port entry needs at least one of the fields.
- `uplink` marks a port that carries an interconnect link: `"<switch>:<port>"` links it to a port of another switch of the config file ( the switch is referenced by its name ), and `"external:<device>"` links it to a device outside the set of switches ( e.g. a router or a WLAN access point ). The `--map` output shows these links in the [link topology section](#port-map---map) with the link state of every end and uses them to compute the [segments of the VLAN topology section](#port-map---map) ( an uplink carries a VLAN when both of its ends are member ports of the VLAN ). An internal uplink must reference an existing switch, and the two annotated ends of a link must describe the same link; annotating only one end of a link is fine.
- `allow_down = true` marks a port that may be down on purpose ( e.g. a notebook or a computer that is powered off at night ). A down link of such a port is not marked as unexpected ( no `!` in the [port map](#port-map---map) ), while the expected speed / duplex still applies when the link is up. The flag is exposed as `prosafe_port_allow_down` ( one sample with value 1 per marked port, reported even when the switch is unreachable, like the expected speeds ), so the expectation-based alerts can exclude marked ports that are down ( see below ).
- `unused = true` marks a free port ( a spare port in the patch panel, a port reserved for a device that is not installed yet ). The expected state of such a port is a down link: an up link on an unused port is marked as unexpected ( `!` in the [port map](#port-map---map), and the port carries an `unused` note below the port table; an unused port without a name keeps an empty name and only the note, so its number is not missing from the port list ). The flag is exposed as `prosafe_port_unused` ( one sample with value 1 per marked port, reported even when the switch is unreachable ), so an alert can fire on any up link of a free port ( see below ). An unused port must not define `expected_speed_mbps` or `expected_duplex` ( the expected state is down, not a degraded link ); the other fields ( `name`, `uplink`, `allow_down`, the VLAN expectations ) can be combined with it.
- `expected_pvid`, `expected_untagged_vlans` and `expected_tagged_vlans` define the expected VLAN configuration of the port: the port VLAN ID ( PVID, 1-4094 ) the port should have and the VLANs ( lists of 1-4094 ) the port should be a member of untagged ( carried without an 802.1Q tag ) or tagged ( carried with the tag ) — the same cell states the Netgear UI and the VLAN table of the [port map](#port-map---map) use. Each list is compared as a whole: the observed membership of a port must be exactly the expected set. The expectations are exposed as `prosafe_expected_port_pvid` and one sample each of `prosafe_expected_port_vlan_untagged` / `prosafe_expected_port_vlan_tagged` per expected ( port, vlan ) pair ( reported even when the switch is unreachable ), so the observed `prosafe_port_pvid`, `prosafe_port_vlan_untagged` and `prosafe_port_vlan_tagged` metrics can be compared against them in PromQL ( see the [alerting examples](#configuration-file) ). In the VLAN table of the [port map](#port-map---map), a cell that deviates from the expectation is prefixed with `!`.
- The ( optional ) `[vlans]` section names the VLANs of the switch set: the key is the VLAN ID ( 1-4094 ), the value the name ( e.g. `100 = "VoIP"` ). The name of a VLAN is shown in the VLAN topology section of the [port map](#port-map---map) ( `vlan 100 (VoIP): ...` ), in the node label of the graph formats ( `VLAN 100 (VoIP)` ) and in the VLAN topology section of the web page, and is exposed as the `vlan_name` label of `prosafe_vlan_segments` ( empty when the VLAN is not named ). A VLAN that is not named in the file is shown without a name; the section does not need to list every VLAN.
- The switch name is exposed as the `switch` label and the port name as the `port_name` label of all `prosafe_*` metrics ( empty labels when the target or port is not named ).
- The expected link speed is exposed as `prosafe_expected_link_speed` and the expected duplex mode as `prosafe_expected_link_duplex` ( 1: full, 0: half; one sample per configured port ). They are reported even when the switch is unreachable, so they can also be used to detect a configured switch that went away.
- The file is parsed and validated at startup; a parse error, an unknown field, a port number outside 1-255, a non-positive expected speed, an invalid expected duplex, a VLAN ID outside 1-4094 ( in the `[vlans]` section or in a VLAN expectation ), an empty VLAN name in the `[vlans]` section, a VLAN that is listed more than once in the same list or in both the untagged and the tagged list of a port, an unused port with an expected speed or duplex, two switches probing the same target, an invalid uplink value or conflicting uplink annotations prevent the exporter from starting.

The names and the expected speeds make per-port alerting rules straightforward:

```yaml
- alert: PortSlowerThanExpected
  expr: >
    (prosafe_link_speed < prosafe_expected_link_speed)
    unless (prosafe_port_allow_down == 1 and prosafe_link_speed == 0)
  for: 5m
  labels:
    severity: warning
  annotations:
    summary: '{{ $labels.instance }} port {{ $labels.port }} ( {{ $labels.port_name }} ) runs slower than expected'

- alert: PortDuplexMismatch
  expr: prosafe_link_duplex != prosafe_expected_link_duplex
  for: 5m
  labels:
    severity: warning
  annotations:
    summary: '{{ $labels.instance }} port {{ $labels.port }} ( {{ $labels.port_name }} ) runs at an unexpected duplex mode'

- alert: PortPvidMismatch
  expr: prosafe_port_pvid != prosafe_expected_port_pvid
  for: 5m
  labels:
    severity: warning
  annotations:
    summary: '{{ $labels.instance }} port {{ $labels.port }} ( {{ $labels.port_name }} ) has an unexpected PVID'

- alert: PortVlanMembershipMismatch
  expr: >
    prosafe_port_vlan_untagged != prosafe_expected_port_vlan_untagged
    or
    prosafe_port_vlan_tagged != prosafe_expected_port_vlan_tagged
  for: 5m
  labels:
    severity: warning
  annotations:
    summary: '{{ $labels.instance }} port {{ $labels.port }} ( {{ $labels.port_name }} ) has an unexpected VLAN membership ( vlan {{ $labels.vlan }} )'

- alert: UnusedPortUp
  expr: prosafe_port_unused == 1 and on (switch, port) (prosafe_link_speed > 0)
  for: 5m
  labels:
    severity: warning
  annotations:
    summary: '{{ $labels.instance }} port {{ $labels.port }} ( {{ $labels.port_name }} ) is up, but it is marked unused'

- alert: VlanNotConnected
  expr: prosafe_vlan_segments > 1
  for: 5m
  labels:
    severity: warning
  annotations:
    summary: 'VLAN {{ $labels.vlan }} is not connected on {{ $labels.switch }} ( member ports are not connected over the uplinks that carry the VLAN )'
```

A down port is reported as `prosafe_link_speed = 0` ( the `prosafe_link_duplex` sample is only present for a link that is up with a known duplex ), so the speed rule above also fires for a port that is down although an expected speed is set ( 0 is slower than expected ). That is what you want for a server whose cable was pulled — and it is why ports that may be down on purpose are marked with `allow_down = true`: the `unless` part drops exactly the samples of marked ports that are currently down, while a marked port that is up and degraded still fires the alert. Without any `allow_down` ports the `unless` part matches nothing, so the plain `prosafe_link_speed < prosafe_expected_link_speed` rule works as well. ( Use `prosafe_up` to detect a switch that is down as a whole. ) The VLAN and unused rules work the same way: the expected metrics are reported even when the switch is unreachable, so the comparisons match ( and fire ) when the observed samples are missing — add `and on (switch, port) (prosafe_up == 1)` if you only want to alert while the switch answers.

### Port Map ( --map )

`--map` ( environment variable `PROBE_MAP` ) probes every target ( from `--target` and the config file ) once, prints an ASCII art map of the ports to stdout and exits. The web server is not started. The exit code is `0` when every switch answered and `1` when at least one is down, so the option can be used as a quick network check ( e.g. in a script or CI job ).

The same map is served by the web server at `/` ( see [Endpoints](#endpoints) ): each switch is a card with a UP/DOWN badge, the color-coded port grid ( the link states keep the colors of the `--map` output ), summary chips ( e.g. `9/16 ports up`, `3 unexpected` ), a table of the configured ports ( the port name — a port marked `unused` without a name keeps an empty name — and the expected vs. observed state ) and, while the VLAN probe is enabled ( `--probe.vlan`, on by default ) and the switch reports one, a VLAN table ( the PVID and the untagged / tagged VLANs of every port ). Ports with an `uplink` annotation add a link topology section: the interconnect diagram rendered by [mermaid.js](https://mermaid.js.org) from the embedded Mermaid source ( the source is shown as well, and a link opens the diagram in [mermaid.live](https://mermaid.live) ). Switches with a VLAN table additionally form a VLAN topology section: a table of every VLAN ( the member ports and the connected segments of the VLAN over the uplinks that carry it, marked `!` when the VLAN is not connected ) and the VLANs as a second Mermaid diagram. The page is probed fresh on every request and re-probed automatically in the background every 30 seconds; `?target=host[:if_name]` maps other target(s) instead of the static targets ( comma-separated for multiple, like `--target` ), and clicking a switch name maps that switch alone. When no static target is configured, `/` shows the landing page ( how to configure targets ) instead. The page is a static document ( no forms or buttons ) and works offline: the CSS is self-contained and the rendering libraries ( marked.js for the markdown legend, mermaid.js for the diagram ) load from a CDN with a graceful fallback ( the raw markdown and the embedded diagram source stay visible ). `--map.link-topo` and `--map.vlan-topo` only affect the command line output ( the web page uses the mermaid format ).

Each port cell shows the port number and the link state ( speed + duplex, `f`: full, `h`: half; `down`: link down, `???`: unknown or switch down ). The configured ports ( the port names from the config file; a port marked `unused` without a name keeps an empty name ) are listed below the table, so the map doubles as a check of the physical port allocation. `example/prosafe_exporter.map.toml` contains the port allocation of three test switches ( `192.168.77.11`, `192.168.77.12`, `192.168.77.13` ; the names and addresses are fictitious ):

```
$ prosafe_exporter --config example/prosafe_exporter.map.toml --map

switch-1 (192.168.77.11) — 9/16 ports up ( 9x1G )
┌────────┬────────┬────────┬────────┬────────┬────────┬────────┬────────┬────────┬────────┬────────┬────────┬────────┬────────┬────────┬────────┐
│   1    │   2    │   3    │   4    │   5    │   6    │   7    │   8    │   9    │   10   │   11   │   12   │   13   │   14   │   15   │   16   │
├────────┼────────┼────────┼────────┼────────┼────────┼────────┼────────┼────────┼────────┼────────┼────────┼────────┼────────┼────────┼────────┤
│  1G/f  │  down  │  down  │  down  │  down  │  1G/f  │  1G/f  │  down  │  down  │  down  │  1G/f  │  1G/f  │  1G/f  │  1G/f  │  1G/f  │  1G/f  │
└────────┴────────┴────────┴────────┴────────┴────────┴────────┴────────┴────────┴────────┴────────┴────────┴────────┴────────┴────────┴────────┘
   1  PC John Doe ( allow_down )         9  spare ( allow_down )
   2  Notebook John Doe ( allow_down )  10  Printer ( allow_down )
   3  PC Jane Doe ( allow_down )        11  server-1
   4  spare ( allow_down )              12  server-2
   5  wifi extender                     13  server-3
   6  mini-pc                           14  Uplink Switch 3
   7  nas                               15  Uplink Switch 2
   8  spare                             16  Uplink Router

switch-2 (192.168.77.12) — 6/8 ports up ( 3x100M, 3x1G ), 1 unexpected
┌────────┬────────┬────────┬────────┬────────┬────────┬────────┬────────┐
│   1    │   2    │   3    │   4    │   5    │   6    │   7    │   8    │
├────────┼────────┼────────┼────────┼────────┼────────┼────────┼────────┤
│  1G/f  │ !down  │  1G/f  │ 100M/f │ 100M/f │ 100M/f │  down  │  1G/f  │
└────────┴────────┴────────┴────────┴────────┴────────┴────────┴────────┘
   1  WLAN AP 1         3  spare             5  spare             7  spare
   2  WLAN AP 2         4  IP Camera         6  lighting hub      8  Uplink Switch 1

switch-3 (192.168.77.13) — 5/8 ports up ( 3x100M, 2x1G )
┌────────┬────────┬────────┬────────┬────────┬────────┬────────┬────────┐
│   1    │   2    │   3    │   4    │   5    │   6    │   7    │   8    │
├────────┼────────┼────────┼────────┼────────┼────────┼────────┼────────┤
│  down  │ 100M/f │  down  │  1G/f  │  down  │ 100M/f │ 100M/f │  1G/f  │
└────────┴────────┴────────┴────────┴────────┴────────┴────────┴────────┘
   1  Media                         4  game console ( allow_down )   7  IP Phone
   2  TV ( allow_down )             5  spare                         8  Uplink Switch 1
   3  AV receiver ( allow_down )    6  spare

link topology: 2 internal link(s), 3 external link(s)

  
                    ⢀⣀⣀⣀⣀┌────────────┐
                   ⡠⠃   ▶│  switch-3  │
                  ⡔⠁     └────────────┘
            1G/f (14↔8)
               ⡠⠃
             ⢀⠜                                  ┌──────────────┐
            ⢠⠊                          1G/f (1)▶│  *WLAN AP 1  │
           ⡰⠁   1G/f (15↔8)           ⢀⠤⠒⠉       └──────────────┘
  ┌────────────┐         ┌────────────┐
  │  switch-1  │⠤⠤⠤⠤⠤⠤⠤⠤▶│  switch-2  │
  └────────────┘         └────────────┘
           ⠱⡀                         ⠈⠒⠤⣀
            ⠘⢄                          !down (2)┌──────────────┐
             ⠈⢢                                 ▶│  *WLAN AP 2  │
               ⠱⡀                                └──────────────┘
                ⠑⡄
             1G/f (16)
                   ⠣⡀     ┌──────────┐
                    ⠑⠒⠒⠒⠒▶│ *router  │
                          └──────────┘

port cell: port number / speed + duplex ( f: full, h: half )
— down: link down, ??? : unknown or switch down
— ! : differs from the expected speed / duplex of the config file
— allow_down: a down link is not marked as unexpected ( the port may be powered off, e.g. a notebook at night )
— * : external link ( a device outside the switch set, e.g. a router or a WLAN access point )
— vlan topology: U = untagged member ( the VLAN of the untagged frames, i.e. the end devices of the port ), T = tagged member ( a trunk or uplink that carries the VLAN ), ( pvid ) = the VLAN is the port VLAN ID of the port
— ! : the member ports of the VLAN are not connected into one segment over the uplinks that carry the VLAN ( the segments are listed below the VLAN )
— vlans: pvid = the VLAN of the untagged frames ( the VLAN the port is connected to ), untagged = the member VLANs carried without an 802.1Q tag, tagged = the member VLANs carried with an 802.1Q tag```

A switch that does not answer is reported as `DOWN` with the reason; its configured ports are still listed ( with an unknown link state ). The example output above is abridged: with the default settings, every switch that answers additionally carries a VLAN table ( see below ) after the port names.

In addition to the link state, the VLAN configuration of every switch is probed by default ( the single switch `--probe.vlan`, environment variable `PROBE_VLAN`, is on; `--probe.vlan=false` skips the probe and drops the VLAN table and the VLAN topology section from the `--map` output and from the web page at `/` ) and shown as a **VLAN table** per switch: the engine mode and, for every port, the **PVID** ( the VLAN of the untagged frames, i.e. the VLAN the port is connected to ), the **untagged** VLANs ( the VLANs of which the port is a member, carried without an 802.1Q tag ) and the **tagged** VLANs ( carried with an 802.1Q tag ). That is the same per-VLAN, per-port cell state the Netgear UI uses ( a member VLAN of a port is either untagged or tagged ); the PVID is the additional per-port value that determines which VLAN the untagged frames the port receives are assigned to. Ports without a PVID or VLAN membership show `—`; a switch whose VLAN engine is disabled shows `vlans: engine disabled ( no VLAN data )`. The table shows the configured ( static ) VLAN setup of the switch, not the live per-link state ( the link state of the port is visible in the port grid above the table ):

```
  vlans ( engine: 802.1Q advanced ):
  port  name               pvid  untagged  tagged
  ────  ────────────────  ────  ──────  ───────────────────────
     1  PC John Doe          30  1, 30     —
     6  mini-pc              20  1, 20     —
    10  Printer              80  1, 80     —
    14  Uplink Switch 3       1  1         10, 20, 30, 40, 50, 60, 70
```

By default the link states are colored when the output goes to a terminal ( and `NO_COLOR` is not set ): green 1G, bright green 10G, yellow 100M, bright yellow 10M, red link down ( the footer then explains the colors ). `--map.color` ( environment variable `MAP_COLOR` ) overrides the auto-detection: `auto` ( default ), `always` ( force colors, e.g. for piped or redirected output ) or `never` ( plain output on a terminal ).

Ports that define `expected_speed_mbps` / `expected_duplex` in the config file are checked against the observed link state. A port that deviates from the expectation ( or is down although an expectation is set ) is prefixed with `!` in the port cell and counted as "unexpected" in the switch title ( e.g. `15/16 ports up ( ... ), 1 unexpected` ). This makes it easy to spot a cable that was pulled into the wrong port, a link that fell back to 100M or a half-duplex misconfiguration. Ports marked `allow_down` ( [config file](#configuration-file) ) are the exception to the down case: a down link of such a port is shown as `down` without the `!` marker and the port name carries an `allow_down` note below the port table, so a notebook that is powered off at night is not flagged while the expectation still applies when the link is up. Ports marked `unused` are free ports: a down link is the expected state, an up link is prefixed with `!` and the port name carries an `unused` note. When a port carries a VLAN expectation ( `expected_pvid` / `expected_untagged_vlans` / `expected_tagged_vlans` ), the VLAN table marks every cell that deviates from the expectation with a `!` as well.

Ports that carry an `uplink` annotation in the config file are additionally shown as a **link topology section** ( see [Configuration File](#configuration-file) ): the interconnect links of the switches — *internal links* ( between the switches of the config file ) and *external links* ( to a device outside the switch set, e.g. a router or a WLAN access point, marked with a leading `*` ). The link state of every end is shown with the same format, colors and `!` mismatch markers as the port cells, so a broken or degraded uplink stands out at a glance ( in the example above, the down link of switch-2:2 to "WLAN AP 2" is marked `!down (2)` in the map ).

The format of the section is set with `--map.link-topo` ( environment variable `MAP_LINK_TOPO` ):

- `ascii` ( the default ): the link topology as an ASCII art map, rendered by [selkie](https://github.com/btucker/selkie) from the Mermaid description ( the `mermaid` format below ): every switch and external device is a box, every link a line labeled with the state of the end(s) and the port number(s) ( `1G/f (15↔8)`: both ends 1G full duplex, on ports 15 and 8 ). Pipe friendly ( box-drawing and braille characters ), no external renderer needed.
- `list`: a plain list, one line per link:

    link topology: 2 internal link(s), 3 external link(s)
    internal links:
      switch-1:14 ── switch-3:8    1G/f     1G/f
      switch-1:15 ── switch-2:8    1G/f     1G/f
    external links:
      switch-1:16 ── *router       1G/f
      switch-2:1  ── *WLAN AP 1    1G/f
      switch-2:2  ── *WLAN AP 2   !down

- `mermaid`: the link topology as a Mermaid flowchart in a ` ```mermaid ` code block: paste it into a Markdown document and GitHub, GitLab, mermaid.live and similar viewers render it as a diagram ( the external devices are drawn with a dashed border ):

    ```mermaid
    graph LR
        sw0["switch-1"]
        sw1["switch-2"]
        sw2["switch-3"]
        ext0["*router"]
        ext1["*WLAN AP 1"]
        ext2["*WLAN AP 2"]
        sw0 -- "1G/f (14↔8)" --- sw2
        sw0 -- "1G/f (15↔8)" --- sw1
        sw0 -- "1G/f (16)" --> ext0
        sw1 -- "1G/f (1)" --> ext1
        sw1 -- "!down (2)" --> ext2
        classDef ext stroke-dasharray: 5 5;
        class ext0,ext1,ext2 ext
    ```

- `dot`: the link topology as a Graphviz DOT graph: save the output to `prosafe-link-topology.dot` and render it with `dot -Tsvg prosafe-link-topology.dot -o prosafe-link-topology.svg` ( the switches are filled boxes, the external devices dashed ellipses ):

    // prosafe link topology ( generated by prosafe_exporter --map )
    // Render with: dot -Tsvg prosafe-link-topology.dot -o prosafe-link-topology.svg
    graph prosafe_link_topology {
        rankdir=LR;
        node [shape=box, style="rounded,filled", fillcolor="#f7f7f7", fontname="DejaVu Sans"];
        "switch-1";
        "switch-2";
        "switch-3";
        node [shape=ellipse, style="rounded,dashed", fillcolor="#ffffff"];
        "*router";
        "*WLAN AP 1";
        "*WLAN AP 2";
        "switch-1" -- "switch-3" [label="1G/f (14↔8)"];
        "switch-1" -- "switch-2" [label="1G/f (15↔8)"];
        "switch-1" -- "*router" [label="1G/f (16)"];
        "switch-2" -- "*WLAN AP 1" [label="1G/f (1)"];
        "switch-2" -- "*WLAN AP 2" [label="!down (2)"];
    }

- `all`: the link list plus both graph descriptions ( Mermaid and DOT ) — convenient when the output is piped into a Markdown document.

In the graph formats the switches and the external devices are the nodes and the links the edges; the label of an edge is the state of the end(s) of the link ( the same text as the port cells; the two states of an internal link are joined with `↔` when they differ ) and the port number(s). The section is only shown when at least one port has an `uplink` annotation.

Switches that carry a VLAN table ( the VLAN probe, on by default ) additionally form a **VLAN topology section**: for every VLAN — the number of the VLAN and, when the VLAN is named in the config file ( `[vlans]` section ), its name in parentheses ( e.g. `vlan 100 (VoIP)` ) — the member ports of the VLAN on every switch — the port with the name of the switch, the link state ( the same format, colors and `!` mismatch markers as the port cells ), the membership state ( `U`: untagged member, i.e. the VLAN of the untagged frames and of the end devices of the port; `T`: tagged member, a trunk or uplink that carries the VLAN; `( pvid )`: the VLAN is the port VLAN ID of the port ) and the name of the port ( the end device ) — plus the **segments** of the VLAN: the switches and external devices the member ports form over the uplinks that carry the VLAN ( an uplink carries the VLAN when both of its ends are member ports of it; an external device joins the segment of its uplink port when that port is a member of the VLAN ). A VLAN is *connected* when its member ports form a single segment; a VLAN that is not connected is marked `!` and its segments are listed below the VLAN ( this is where a missing or misconfigured uplink VLAN membership shows up ). The section is only shown when the switches carry a VLAN table and at least one port is a member of a VLAN; it is computed per named switch ( the uplinks join the switches by name ), so unnamed targets are not part of it. A switch whose VLAN probe failed or that carries no membership data is noted below the section ( `( vlan probe failed on: ... )` / `( membership data missing on: ... )` ), and its VLANs are incomplete. The exposed `prosafe_vlan_segments` metric carries the same view for the `/metrics` endpoint ( with `--probe.vlan` ).

The format of the section is set with `--map.vlan-topo` ( environment variable `MAP_VLAN_TOPO` ):

- `list` ( the default ): one block per VLAN ( in VLAN ID order ) with the member ports and the segments ( the example is abridged with "..."; every VLAN of the example is connected into a single segment ):

    vlan topology: 9 vlan(s)

    vlan 1 (default): 25 port(s), 1 segment
      switch-1:1   1G/f      U           PC John Doe
      switch-1:6   1G/f      U           mini-pc
      switch-1:11  1G/f      U           server-1
      switch-1:14  1G/f      U ( pvid )  Uplink Switch 3
    ...
      switch-2:8   1G/f      U ( pvid )  Uplink Switch 1
      switch-3:8   1G/f      U ( pvid )  Uplink Switch 1

    vlan 10 (reserved): 5 port(s), 1 segment
      switch-1:14  1G/f      T           Uplink Switch 3
      switch-1:15  1G/f      T           Uplink Switch 2
      switch-1:16  1G/f      T           Uplink Router
      switch-2:8   1G/f      T           Uplink Switch 1
      switch-3:8   1G/f      T           Uplink Switch 1

    vlan 20 (servers): 13 port(s), 1 segment
      switch-1:6   1G/f      U ( pvid )  mini-pc
      switch-1:7   1G/f      U ( pvid )  nas
      switch-1:11  1G/f      U ( pvid )  server-1
      switch-1:12  1G/f      U ( pvid )  server-2
      switch-1:13  1G/f      U ( pvid )  server-3
      switch-1:14  1G/f      T           Uplink Switch 3
      switch-1:15  1G/f      T           Uplink Switch 2
      switch-1:16  1G/f      T           Uplink Router
      switch-2:1   1G/f      T           WLAN AP 1
      switch-2:2   down      T           WLAN AP 2
      switch-2:3   1G/f      T           spare
      switch-2:8   1G/f      T           Uplink Switch 1
      switch-3:8   1G/f      T           Uplink Switch 1

    vlan 30 (clients): 19 port(s), 1 segment
      switch-1:1   1G/f      U ( pvid )  PC John Doe
      switch-1:2   down      U ( pvid )  Notebook John Doe
      switch-1:3   down      U ( pvid )  PC Jane Doe
      switch-1:14  1G/f      T           Uplink Switch 3
      switch-1:15  1G/f      T           Uplink Switch 2
      switch-1:16  1G/f      T           Uplink Router
    ...
      switch-3:1   down      U ( pvid )  Media
      switch-3:2   100M/f    U ( pvid )  TV
      switch-3:8   1G/f      T           Uplink Switch 1

    vlan 40 (guests): 8 port(s), 1 segment
      switch-1:14  1G/f      T           Uplink Switch 3
      switch-1:15  1G/f      T           Uplink Switch 2
      switch-1:16  1G/f      T           Uplink Router
      switch-2:1   1G/f      T           WLAN AP 1
      switch-2:2   down      T           WLAN AP 2
      switch-2:3   1G/f      T           spare
      switch-2:8   1G/f      T           Uplink Switch 1
      switch-3:8   1G/f      T           Uplink Switch 1

    vlan 50 (iot): 13 port(s), 1 segment
      switch-1:14  1G/f      T           Uplink Switch 3
      switch-1:15  1G/f      T           Uplink Switch 2
      switch-1:16  1G/f      T           Uplink Router
      switch-2:1   1G/f      T           WLAN AP 1
    ...
      switch-2:6   100M/f    U ( pvid )  lighting hub
      switch-2:8   1G/f      T           Uplink Switch 1
      switch-3:6   100M/f    U ( pvid )  spare
      switch-3:8   1G/f      T           Uplink Switch 1

    vlan 60 (VoIP): 6 port(s), 1 segment
      switch-1:14  1G/f      T           Uplink Switch 3
      switch-1:15  1G/f      T           Uplink Switch 2
      switch-1:16  1G/f      T           Uplink Router
      switch-2:8   1G/f      T           Uplink Switch 1
      switch-3:7   100M/f    U ( pvid )  IP Phone
      switch-3:8   1G/f      T           Uplink Switch 1

    vlan 70 (cameras): 6 port(s), 1 segment
      switch-1:14  1G/f      T           Uplink Switch 3
      switch-1:15  1G/f      T           Uplink Switch 2
      switch-1:16  1G/f      T           Uplink Router
      switch-2:4   100M/f    U ( pvid )  IP Camera
      switch-2:8   1G/f      T           Uplink Switch 1
      switch-3:8   1G/f      T           Uplink Switch 1

    vlan 80 (printers): 2 port(s), 1 segment
      switch-1:10  down      U ( pvid )  Printer
      switch-1:16  1G/f      T           Uplink Router

- `ascii`: the VLAN topology as an ASCII art map, rendered by [selkie](https://github.com/btucker/selkie) from the Mermaid description ( the `mermaid` format below ): every switch is a box with its member ports, every VLAN a node connected to its member ports ( labeled `U` / `T` ), and the external devices of the uplink ports leaf nodes with a dashed border. Pipe friendly, no external renderer needed.
- `mermaid`: the VLAN topology as a Mermaid flowchart in a ` ```mermaid ` code block ( the same viewers as the link topology; the example is abridged to a few of the VLANs and their member ports ):

    ```mermaid
    graph LR
        subgraph s0["switch-1"]
            s0_1["1: PC John Doe"]
            s0_2["2: Notebook John Doe"]
            s0_3["3: PC Jane Doe"]
            s0_6["6: mini-pc"]
            s0_7["7: nas"]
            s0_10["10: Printer"]
            s0_11["11: server-1"]
            s0_12["12: server-2"]
            s0_13["13: server-3"]
            s0_14["14: Uplink Switch 3"]
            s0_15["15: Uplink Switch 2"]
            s0_16["16: Uplink Router"]
        end
        subgraph s1["switch-2"]
            s1_4["4: IP Camera"]
            s1_8["8: Uplink Switch 1"]
        end
        subgraph s2["switch-3"]
            s2_7["7: IP Phone"]
            s2_8["8: Uplink Switch 1"]
        end
        v20["VLAN 20 (servers)"]
        v30["VLAN 30 (clients)"]
        v60["VLAN 60 (VoIP)"]
        v70["VLAN 70 (cameras)"]
        v80["VLAN 80 (printers)"]
        d0["*router"]
        v20 -- "U" --- s0_6
        v20 -- "U" --- s0_7
        v20 -- "U" --- s0_11
        v20 -- "U" --- s0_12
        v20 -- "U" --- s0_13
        v20 -- "T" --- s0_14
        v20 -- "T" --- s0_15
        v20 -- "T" --- s0_16
        v20 -- "T" --- s1_8
        v20 -- "T" --- s2_8
        v30 -- "U" --- s0_1
        v30 -- "U" --- s0_2
        v30 -- "U" --- s0_3
        v30 -- "T" --- s0_14
        v30 -- "T" --- s0_15
        v30 -- "T" --- s0_16
        v30 -- "T" --- s1_8
        v30 -- "T" --- s2_8
        v60 -- "T" --- s0_14
        v60 -- "T" --- s0_15
        v60 -- "T" --- s0_16
        v60 -- "T" --- s1_8
        v60 -- "U" --- s2_7
        v60 -- "T" --- s2_8
        v70 -- "T" --- s0_14
        v70 -- "T" --- s0_15
        v70 -- "T" --- s0_16
        v70 -- "U" --- s1_4
        v70 -- "T" --- s1_8
        v70 -- "T" --- s2_8
        v80 -- "U" --- s0_10
        v80 -- "T" --- s0_16
        s0_16 --- d0
        classDef ext stroke-dasharray: 5 5;
        class d0 ext
    ```

- `dot`: the VLAN topology as a Graphviz DOT graph: save the output to `prosafe-vlan-topology.dot` and render it with `dot -Tsvg prosafe-vlan-topology.dot -o prosafe-vlan-topology.svg` ( the switches are clusters of filled boxes, the VLANs colored ellipses, the external devices dashed ellipses; the edges are labeled with the membership state and colored like the VLAN node; the example is abridged to a few of the VLANs and their member ports ):

    // prosafe vlan topology ( generated by prosafe_exporter --map )
    // Render with: dot -Tsvg prosafe-vlan-topology.dot -o prosafe-vlan-topology.svg
    graph prosafe_vlan_topology {
        rankdir=LR;
        subgraph cluster_s0 {
            style=rounded;
            label="switch-1";
            node [shape=box, style="rounded,filled", fillcolor="#f7f7f7", fontname="DejaVu Sans"];
            "s0_1" [label="1: PC John Doe"];
            "s0_2" [label="2: Notebook John Doe"];
            "s0_3" [label="3: PC Jane Doe"];
            "s0_6" [label="6: mini-pc"];
            "s0_7" [label="7: nas"];
            "s0_10" [label="10: Printer"];
            "s0_11" [label="11: server-1"];
            "s0_12" [label="12: server-2"];
            "s0_13" [label="13: server-3"];
            "s0_14" [label="14: Uplink Switch 3"];
            "s0_15" [label="15: Uplink Switch 2"];
            "s0_16" [label="16: Uplink Router"];
        }
        subgraph cluster_s1 {
            style=rounded;
            label="switch-2";
            node [shape=box, style="rounded,filled", fillcolor="#f7f7f7", fontname="DejaVu Sans"];
            "s1_4" [label="4: IP Camera"];
            "s1_8" [label="8: Uplink Switch 1"];
        }
        subgraph cluster_s2 {
            style=rounded;
            label="switch-3";
            node [shape=box, style="rounded,filled", fillcolor="#f7f7f7", fontname="DejaVu Sans"];
            "s2_7" [label="7: IP Phone"];
            "s2_8" [label="8: Uplink Switch 1"];
        }
        node [shape=ellipse, style="filled", fontname="DejaVu Sans"];
        "v20" [label="VLAN 20 (servers)", fillcolor="#469990", fontcolor="#ffffff"];
        "v30" [label="VLAN 30 (clients)", fillcolor="#f032e6", fontcolor="#ffffff"];
        "v60" [label="VLAN 60 (VoIP)", fillcolor="#e6194b", fontcolor="#ffffff"];
        "v70" [label="VLAN 70 (cameras)", fillcolor="#f0e442", fontcolor="#ffffff"];
        "v80" [label="VLAN 80 (printers)", fillcolor="#469990", fontcolor="#ffffff"];
        node [shape=ellipse, style="rounded,dashed", fillcolor="#ffffff"];
        "d0" [label="*router"];
        "v20" -- "s0_6" [label="U", color="#469990"];
        "v20" -- "s0_7" [label="U", color="#469990"];
        "v20" -- "s0_11" [label="U", color="#469990"];
        "v20" -- "s0_12" [label="U", color="#469990"];
        "v20" -- "s0_13" [label="U", color="#469990"];
        "v20" -- "s0_14" [label="T", color="#469990"];
        "v20" -- "s0_15" [label="T", color="#469990"];
        "v20" -- "s0_16" [label="T", color="#469990"];
        "v20" -- "s1_8" [label="T", color="#469990"];
        "v20" -- "s2_8" [label="T", color="#469990"];
        "v30" -- "s0_1" [label="U", color="#f032e6"];
        "v30" -- "s0_2" [label="U", color="#f032e6"];
        "v30" -- "s0_3" [label="U", color="#f032e6"];
        "v30" -- "s0_14" [label="T", color="#f032e6"];
        "v30" -- "s0_15" [label="T", color="#f032e6"];
        "v30" -- "s0_16" [label="T", color="#f032e6"];
        "v30" -- "s1_8" [label="T", color="#f032e6"];
        "v30" -- "s2_8" [label="T", color="#f032e6"];
        "v60" -- "s0_14" [label="T", color="#e6194b"];
        "v60" -- "s0_15" [label="T", color="#e6194b"];
        "v60" -- "s0_16" [label="T", color="#e6194b"];
        "v60" -- "s1_8" [label="T", color="#e6194b"];
        "v60" -- "s2_7" [label="U", color="#e6194b"];
        "v60" -- "s2_8" [label="T", color="#e6194b"];
        "v70" -- "s0_14" [label="T", color="#f0e442"];
        "v70" -- "s0_15" [label="T", color="#f0e442"];
        "v70" -- "s0_16" [label="T", color="#f0e442"];
        "v70" -- "s1_4" [label="U", color="#f0e442"];
        "v70" -- "s1_8" [label="T", color="#f0e442"];
        "v70" -- "s2_8" [label="T", color="#f0e442"];
        "v80" -- "s0_10" [label="U", color="#469990"];
        "v80" -- "s0_16" [label="T", color="#469990"];
        "s0_16" -- "d0" [style=dashed, color="#999999"];
    }

- `all`: the list plus both graph descriptions ( Mermaid and DOT ) — convenient when the output is piped into a Markdown document.

### Exposed metrics format

`/metrics` and `/probe` are served in the new Prometheus text format (version 2.0, OpenMetrics compatible):

- `Content-Type: text/plain; version=2.0.0; charset=utf-8`
- the payload is terminated by a `# EOF` line

Older Prometheus versions that only understand text format 0.0.4 still accept the output, so no server-side change is required to scrape the exporter.

### Endpoints

| Endpoint  | Description                                                                                                          |
| --------- | -------------------------------------------------------------------------------------------------------------------- |
| /         | Port map of the static targets as a web page: one card per switch ( UP/DOWN badge, color-coded port grid, port names, VLAN table ), a Mermaid diagram of the link topology when uplinks are annotated, a VLAN topology table and diagram when the switches carry a VLAN table, a markdown legend; auto-refreshes every 30 s. `?target=host[:if_name]` maps other target(s) ( comma-separated ). Landing page if no static target is configured. |
| /metrics  | Metrics for the static `--target` targets ( landing page if none are configured ).                                    |
| /probe    | Probes a single `?target=host[:if_name]` as Prometheus metrics. Disabled by default when static targets are configured, re-enable with `--web.enable-probe`. |
| /healthz  | Returns `200 OK` while the exporter is running ( liveness; switch reachability is reflected by `prosafe_up` ).       |

### Environment Variables

All command line options can also be set via environment variables. Command line options take precedence over environment variables.

| Environment variable | Option               | Description                                     |
| -------------------- | -------------------- | ----------------------------------------------- |
| WEB_LISTEN_ADDRESS   | --web.listen-address | Address the HTTP server listens on              |
| TARGET               | --target             | Static target(s), comma-separated for multiple  |
| WEB_ENABLE_PROBE     | --web.enable-probe   | Enable the /probe endpoint (0/1, true/false)    |
| DEFAULT_INTERFACE    | --default-interface  | Network interface for targets without explicit interface (also applies to /probe targets) |
| NSDP_LISTEN_PORT     | --nsdp.listen-port   | UDP port to listen on for the switch's reply    |
| PROBE_VLAN           | --probe.vlan         | The VLAN probe: the /metrics VLAN metrics and the VLAN table / topology of the web page at / and of the --map output ( 0/1, true/false; on by default ) |
| PROBE_VLAN_TTL       | --probe.vlan-ttl     | Cache lifetime of the VLAN data in seconds ( 900 by default, 0 disables the cache ) |
| PROBE_TIMEOUT        | --probe.timeout      | Timeout of a single NSDP request in seconds     |
| CONFIG               | --config             | Path to the TOML config file ( switch and port names, expected link speeds ) |
| PROBE_MAP            | --map                | Probe the targets once, print the ASCII port map and exit ( 0/1, true/false; off by default ) |
| MAP_COLOR            | --map.color          | Color mode of the --map output: auto ( default ), always, never |
| MAP_LINK_TOPO        | --map.link-topo      | Format of the --map link topology section: ascii ( default ), list, mermaid, dot, all |
| MAP_VLAN_TOPO        | --map.vlan-topo      | Format of the --map VLAN topology section: list ( default ), ascii, mermaid, dot, all |
| LOG_LEVEL            | --log-level          | Log level: error, warn, info ( default ), debug ( debug logs all NSDP requests and responses ) |

### Behavior

- **Startup validation.** The interface names of the static targets ( e.g. `switch1:eth0` ) are checked at startup; a non-existing interface prevents the exporter from starting. Duplicate targets are dropped with a warning. The config file is parsed and validated the same way ( see [Configuration File](#configuration-file) ).
- **Bounded probe time.** Every NSDP request is limited by `--probe.timeout`, retried once on a missing reply, and a single target is limited to the total budget ` 2 * ( number_of_non_loopback_interfaces + 4 ) * timeout ` ( the two standard requests plus the two VLAN requests of the VLAN probe, on by default; auto-detection may try every interface once ). This keeps the duration of a `/metrics` scrape bounded and predictable. The `--map` probe of one target is limited the same way: the link state query plus the two VLAN queries ( engine mode and PVIDs, then the membership tag ), i.e. a budget of ` 2 * ( number_of_non_loopback_interfaces + 3 ) * timeout ` ( ` 2 * ( number_of_non_loopback_interfaces + 1 ) * timeout ` with `--probe.vlan=false` ).
- **Bounded startup.** The startup scan of an auto-detected target ( the NSDP attempts on the candidate interfaces and the HTTP GET fallback, see above ) is limited by its own per-target time budget, so a dead target cannot stall the startup on a host with many interfaces.
- **Interface binding ( Linux ).** Binding the NSDP socket to the selected interface ( `SO_BINDTODEVICE` ) and the startup check of the `NET_RAW` capability ( the `setcap` / `--cap-add=NET_RAW` instructions above ) apply on Linux only. On other platforms ( Windows, macOS ) the capability check is skipped and the probes are sent and received over the normal route of the target address ( the socket is bound to `0.0.0.0` without an interface ); an explicit `host:if_name` or `--default-interface` is accepted and validated, but it does not change the interface the traffic uses.
- **Auto-detection ( loopback and virtual targets ).** Interface auto-detection only tries active ( up, with carrier ) non-loopback interfaces, so a target whose replies arrive over the loopback or a virtual interface ( e.g. a test setup on `127.0.0.1` ) cannot be auto-detected: name the interface explicitly ( `host:if_name` or `--default-interface` ) for such targets.
- **Probe concurrency.** All probe work ( a `/metrics` scrape, a `/probe` request, the auto-refresh of `/` ) shares one process-wide lock, so only one probe runs at a time per exporter process; concurrent requests queue behind it ( e.g. a scrape of many targets delays the refresh of an open map page ).
- **HTTP.** Only `GET` ( and `HEAD` ) are accepted; other methods are answered with `405`. The dynamic responses ( `/`, `/metrics`, `/probe`, `/healthz` ) are served with `Cache-Control: no-store`; the HTML pages ( `/` and the landing page ) additionally carry a minimal Content-Security-Policy.
- **Graceful shutdown.** On `SIGTERM`/`SIGINT` the exporter stops accepting new connections, waits up to 10 seconds for in-flight requests ( e.g. a long probe scrape ) to finish, and exits.

## Prometheus Server Configuration

The target switches of prosafe_exporter can be configured by the pair of hostname and network interface name ( e.g. `switch1:eth0` ).
The network interface must be belonged to the same subnet as the switch.

The Prometheus server configuration is like [SNMP exporter](https://github.com/prometheus/snmp_exporter).
The example of a configuration is below:

```yaml
- job_name: 'prosafe'
  static_configs:
      - targets: ['switch1:eth0', '192.128.0.100:enp1s0', 'switch2:*'] # target switches by hostname:if_name.
  metrics_path: /probe
  relabel_configs:
    - source_labels: [__address__]
      target_label: __param_target
    - source_labels: [__param_target]
      target_label: instance
    - target_label: __address__
      replacement: 127.0.0.1:9493 # The prosafe_exporter's real hostname:port.
```

`if_name` can be `*`. If `*` is used, prosafe_exporter will search an accessible network interface automatically.
The interface name can also be omitted entirely ( e.g. `switch1` ).
The interface is then auto-detected the same way ( loopback interfaces are never tried ) and a one-time warning is logged.

## Query Example

Outgoing data rate of `port1` on `switch1:eth0` is below.

```
rate(prosafe_transmit_bytes_total{instance="switch1:eth0", port="1"}[1m])
```

With a [config file](#configuration-file) the switch and port can be selected by name instead:

```
rate(prosafe_transmit_bytes_total{switch="core", port_name="uplink"}[1m])
```

## Running in Kubernetes

`k8s/prosafe-exporter.yaml` contains a Deployment and a NodePort Service that run the exporter **without** `hostNetwork`.

### How the UDP traffic flows

The exporter sends its NSDP query to the switch's port 63322 and receives the switch's reply on a socket bound to the local "talk back" port ( UDP 63321 by default, configurable with `--nsdp.listen-port` ) inside the pod. Without `hostNetwork`, the reply must travel back over L3:

1. The node is on the same L3 network as the switch (or has a route to it).
2. The CNI SNATs the pod's egress to the node's IP (the default for Flannel, Calico and Cilium), so the switch addresses its reply to the node.
3. The Service publishes UDP 63321 on the nodes (`NodePort`), which forwards the reply into the pod. Replies that carry the original source port are matched by the NAT conntrack entry and forwarded as well.

The Service therefore exposes two ports: `http` (TCP 9493, scraped by Prometheus) and `nsdp` (UDP 63321, switch replies).

### Caveats

- **Masquerading must stay on for the switch's subnet.** If the CNI does not SNAT pod traffic to the switch's network, the switch's reply is addressed to the pod IP, which the switch cannot route back. Keep the default masquerading or make the pod CIDR routable from the switch's network.
- **Broadcast-only replies.** NSDP replies are sometimes sent as UDP broadcast. Broadcast packets are never routed into a pod by a Service. If your switches only reply by broadcast, set `hostNetwork: true` on the pod (the original deployment model) or use an L2 CNI (macvlan/ipvlan) so the pod shares the switch's broadcast domain.
- **Node placement.** Pin the pod to nodes that are actually attached to the switch's network via `nodeSelector` or `nodeAffinity` (a commented example is in the manifest).

### Scrape configuration

```yaml
- job_name: 'prosafe_k8s'
  static_configs:
    - targets: ['<node-ip>:<nodeport-of-http>']
  metrics_path: /metrics
```

or, per target, scrape the `/probe` endpoint with a `target` query parameter:

```yaml
- job_name: 'prosafe_k8s_probe'
  static_configs:
    - targets: ['switch1:eth0', 'switch2:eth0'] # target switches by hostname:if_name.
  metrics_path: /probe
  relabel_configs:
    - source_labels: [__address__]
      target_label: __param_target
    - source_labels: [__param_target]
      target_label: instance
    - target_label: __address__
      replacement: <node-ip>:<nodeport-of-http> # the prosafe_exporter's address.
```

## References

- [How to create Layer 2 VLANs on NETGEAR ProSAFE Switches](https://kb.netgear.com/29997/How-to-create-Layer-2-VLANs-on-NETGEAR-ProSAFE-Switches) ( NETGEAR knowledge base ) — background on the VLAN engine mode, PVID and the untagged / tagged port membership this exporter reports and compares against expectations.
