# Review: prosafe_exporter

**Reviewer:** expert app review (architecture, dependencies, UI, general quality)
**Date:** 2026-11-11
**Code base:** v0.3.0, 566 commits, ~12,000 lines of Rust, 219 locked crates

## Scope and method

The whole source tree was read (`src/`, ~12k lines), the project was built, the
full test suite was run, and the application was **run locally in both modes**
against a fake NSDP switch (a Python UDP responder speaking the reverse-
engineered Netgear protocol on port 63322):

- `cargo build` — clean, no warnings (rustc 1.99.1, edition 2024)
- `cargo test` — **138 tests, all passing**
- CLI one-shot mode (`--map`) with a named switch config: port grid,
  expectation-mismatch detection, `allow_down`/`unused` semantics, VLAN table,
  link topology (ASCII) and VLAN topology all verified end-to-end
- Server mode (`--web.listen-address`): `/`, `/metrics`, `/probe`, `/healthz`,
  HEAD/POST handling, `?target=` single-switch view, disabled-`/probe`
  behavior — all verified with `curl`
- Dependency tree (`Cargo.lock`) analyzed for weight and risk

Nothing in the project was modified by this review; the only artifact is this
file.

---

## Executive summary

This is an unusually well-crafted tool for its size. The core achievement is a
faithful, defensive client for a proprietary, undocumented UDP protocol
(Netgear "NSDP"), surrounded by a genuinely useful monitoring story: Prometheus
metrics, a live web port map with VLAN topology, and a rich one-shot ASCII map
for humans. The recent core/output refactor landed cleanly, the test suite is
real (including fake-UDP-switch integration tests for the web server), the
documentation (README, CHANGELOG, k8s manifest) is better than average, and
every operational edge case the author encountered — broadcast replies, cold
ARP caches, K8s interface soup, missing NET_RAW — is handled explicitly and
explained in comments.

The main weaknesses are: (1) a **panic path in the protocol decoders** for
malformed NSDP responses (confirmed by reproduction), (2) **process-wide global
state** in `core/switch.rs` that hurts testability, (3) some **undocumented
Linux-only behavior** in a project that ships Windows/macOS release archives,
and (4) one large string-built HTML template that will be the main
maintainability cost going forward. None of these blocks use; all are cheap
to fix relative to the code base.

---

## 1. Architecture

### 1.1 What is good

**Clean layering after the refactor.** The last eight commits split the code
base into a `core` (protocol, stats, switch client, map model, link/VLAN
topology) and an `output` (cli, prometheus, web) with no dependency from core
to output. The seam is the data model in `src/core/map.rs`
(`PortMap`, `SwitchMap`, `probe_targets`): all three output backends consume
the same probed model. This is the right shape for the project and it is
evident that the refactor was done with care (pure moves, no API change in the
baseline commit).

**The protocol layer is small, focused, and honest about its quirks.**
`src/core/protocol.rs` (195 lines) defines the wire format, tags, request
encoder, and TLV decoder, with tests built on *real captured byte strings*.
The comments document firmware-specific behaviors the author observed
(multi-tag requests aborted at the first unsupported tag, a "truncation
marker" header in older firmware, broadcast replies) and the code adapts to
each of them — e.g. `ProSafeSwitch::vlan_stat` splits the VLAN query into two
rounds because the engine mode is only known from the first answer. That is
exactly how one should work against an undocumented protocol.

**Defensive UDP client.** `src/core/switch.rs`: sequence-number matching
against a random 16-bit seq, one retransmission per request, per-request
timeout, `SO_BROADCAST` plus a wildcard bind so UDP-broadcast replies are
still received, `SO_BINDTODEVICE` to keep request and reply on the chosen
interface, and a 1308-byte receive buffer (NSDP MTU). All of this is commented
*why*, not just *what*.

**Interface auto-detection is a real feature, not an afterthought.**
Candidate ordering (already-detected interfaces first, then `eth*`/`eno*`/
`en*`/`bond*`/`br*`/`wl*` before the rest), loopback/down/carrier-less
exclusion, per-host caching, `DETECTED_IFACES` ordering, an `--default-interface`
escape hatch, fail-fast validation of interface names at startup, and an HTTP
GET fallback (with a retry for cold boots) when NSDP detection fails. Verified
locally: the right interface (`eno1`) was detected in under a second on first
run and reused afterwards.

**Central, well-modeled configuration.** `src/config.rs` (1,175 lines, 25
tests) models the domain the author clearly cares about: named switches and
ports, expected speed/duplex/PVID/untagged/tagged VLANs, `allow_down` and
`unused` port semantics, uplink annotations (internal `switch:port` and
`external:device`), VLAN display names, and cross-target validation (duplicate
targets, uplink references that don't exist, etc.). The "expected vs observed"
model is what makes both the `!` markers in the map and the
`prosafe_expected_*` metrics possible, and it is consistent across CLI, web,
and Prometheus.

**Web server engineering is solid for a hand-rolled server.**
`src/output/web/mod.rs`: hyper 1.x on a dedicated thread with its own runtime,
`spawn_blocking` for the blocking UDP probes, a process-wide `Arc<Mutex<()>>`
that serializes probes so responses on the shared "talk-back" port can never
interleave (with a clear comment on *why*), an active-connection counter,
and a graceful shutdown that stops accepting and waits up to 10 s for in-
flight requests. 405 with `Allow` for non-GET/HEAD, 404 with an explanatory
body for a disabled `/probe`, unknown paths fall through to the landing page.

**Sensible operational details throughout.** Graceful SIGTERM/SIGINT handling,
UTC timestamped logs with a custom formatter (including a dependency-free
civil-date conversion, Howard Hinnant's algorithm, in `main.rs`), `NO_COLOR`
respect, `BoolishValueParser` flags that work as `--flag`, `--flag true`, or
`--flag=false`, every option settable via environment variable (all covered by
tests), a NET_RAW capability check with an actionable error message, and
`--map` exit codes (0 all switches answered, 1 otherwise) for scripting.

### 1.2 What is weak

**[High] Malformed NSDP responses can panic the decoders.**
`combine::count(n, p)` in combine 4.x means "zero **to** n" (it is
`count_min_max(0, n, p)`), so `ResponseParser::payload_body(len)` and the
per-entry parsers (`port_stats`, `speed_stats`) consume *up to* the declared
amount and silently succeed on short input. The decoders then index without
bounds checks:

- `PortStats::decode` — `metrics[0]`, `metrics[1]`, `metrics[5]`
  (`src/core/stats.rs`)
- `SpeedStats::decode` — `metrics[0]`

I reproduced both: a `0x1000` TLV with a 1-byte body panics with
`index out of bounds ... index is 5`; a `0x0c00` TLV with a 1-byte body
panics at `metrics[0]`. The `VlanStats::decode` in the same file does it
*right* (explicit `d.len() < 3` / malformed-length checks and early
`Err`), which shows the intent and makes the inconsistency stand out.

Impact: a buggy or adversarial responder on the LAN that matches the request
sequence number (16-bit space, exporter polls continuously) can crash the
process. In web mode the panic is contained in a `spawn_blocking` task (that
scrape returns an error, server survives); in `--map` mode and during startup
auto-detection (`find_iface` → `PortStats::decode` on the main thread) the
process dies with a backtrace. The lenient `count` is also what makes the
"truncation marker" firmware case work, so the fix is not to tighten the TLV
loop but to validate entry lengths the way `VlanStats` already does (or index
with `first()`/`get()` and return an error).

**[Medium] Process-wide global state in `core/switch.rs`.**
`IFACE_CACHE`, `DETECTED_IFACES`, `DEFAULT_IFACE` and `HTTP_RUNTIME` are
`static OnceLock<Mutex<…>>` globals. Consequences: tests can't isolate or
reset the interface cache per test; two exporter instances in one process
would share state; `set_default_interface` is set-once (errors on the second
call). It works for a single binary, but a `ProbeContext`/`SwitchClient`
struct owning these would make `core` testable in isolation and remove the
"hidden process state" smell — the biggest architectural blemish.

**[Medium] Undocumented Linux-only platform behavior.**
`socket.bind_device(...)` (SO_BINDTODEVICE) and the NET_RAW startup check are
both `#[cfg(target_os = "linux")]`, yet the Makefile builds and ships
Windows (`x86_64-pc-windows-gnu`) and macOS (`aarch64-apple-darwin`) release
archives and the README documents `host:if_name` targets unconditionally.
On non-Linux, per-interface binding is silently a no-op (probes go out the
default route) and the capability check is skipped. Nothing in the README or
`--help` mentions this. One sentence in the README ("binding to a specific
interface and the capability check are Linux-only; on other platforms
`host:if_name` only validates the name") would close the gap.

**[Low] The probe serialization mutex is a scaling ceiling.**
All probes (`/metrics`, `/`, `/probe`, `--map`-style) take one global lock, so
concurrent scrapes queue behind each other. With sub-second probes and a
typical deployment this is invisible (it is *required* for correctness given
the shared reply port), but with many targets and a 1 s timeout, one slow
scrape can push another past a Prometheus `scrape_timeout`. Worth a sentence
in the README's "limitations" area; no code change needed today.

**[Low] Three runtimes / three threading models in one process.**
The web server runs a multi-thread tokio runtime on a dedicated std thread
(`Exporter::start`), the HTTP GET diagnostics use a static current-thread
runtime (`HTTP_RUNTIME`, because `block_on` can't be called from the server's
async context), and `main` just blocks on an mpsc `done` channel. It is
correct, documented, and cheap, but it is a sign the binary's execution model
was grown incrementally; a single runtime on the main thread (with the probe
code in `spawn_blocking` as it already is) would be the more idiomatic shape.

**[Low] Slow auto-detection failure path.**
With no `deadline` bound on the startup scan, an unreachable target with N
up interfaces costs N interfaces × 2 attempts × timeout (plus the HTTP GET
fallback, N × ≥3 s) before startup proceeds. In this container (9 up
interfaces, 1 s timeout) a dead 127.0.0.1-style target took ~25 s. Related:
**loopback targets can never be auto-detected**, because replies arrive via
`lo`, which is excluded from candidates (verified: `127.0.0.1` targets fail
detection and the map shows `???` everywhere). Both are fine in the intended
deployment, but worth documenting ("use an explicit `:if_name` or
`--default-interface` for loopback/virtual targets"), and the startup scan
could take a deadline.

**[Info] `src/output/web/map_page.rs` (1,283 lines) is one large
string-built HTML template.** It is tested (13 render tests plus snapshot
"dump page" tests) and produces clean output, but every layout change is an
edit to concatenated `&str` chunks, and the CSS lives in a 300-line
`format!`-adjacent constant in `page.rs`. If the UI keeps growing (it already
has a light/dark theme, chips, tables, diagrams, and a JS auto-refresher), a
real template approach (or at least extracting the CSS to a `include_str!`
file) would reduce the cost. This is the main future-maintainability cost in
the project.

---

## 2. Dependencies

17 direct dependencies; 219 crates in `Cargo.lock`. Overall: a healthy,
current choice of crates with no obvious risk, and the weight is dominated by
one deliberate, niche dependency.

| Crate | Version | Assessment |
|---|---|---|
| `hyper` / `hyper-util` / `http-body-util` | 1.12 / 0.1.21 / 0.1.5 | Modern hyper 1.x stack, minimal feature set, used for both the server and the startup HTTP diagnostics. Good. |
| `tokio` | 1.46 | `rt-multi-thread, net, signal, time, io-std` — right-sized. Good. |
| `combine` | 4.6.9 | Right tool for a compact binary grammar. **Caveat:** its `count` means "0..=n", which is the root of the §1.2-High finding; the project leans on that leniency deliberately (truncation marker) but must compensate with length checks. |
| `prometheus` | 0.14.0 | Old (2022) but the crate is stable and only provides registry/encoding. Fine; the alternative (hand-rolled text output) is what many exporters do anyway. |
| `clap` | 4.5 | Derive-based, current, excellent help text. Good. |
| `anyhow` + `log`/`env_logger` | 1.0 / 0.4 / 0.11 | Standard, current. The custom log format (UTC timestamp) is a nice touch; `RUST_LOG` still refines it. |
| `serde` + `toml` | 1.0 / 1.2 | Config parsing; validation is thorough and well tested (25 tests). Good. |
| `socket2` / `libc` / `interfaces` | 0.5 / 0.2 / 0.0.9 | `socket2` for `SO_BROADCAST`/`bind_device`, `libc` for the NET_RAW check. `interfaces` 0.0.9 is old (pre-1.0, netlink-based) but small and adequate; it is the least polished dependency. |
| `selkie-rs` | 0.3.0 | **The big one.** Renders Mermaid flowcharts to terminal ASCII (uses `pest`, `fontdue`, `handlebars`, `chacha20`, … and is the main reason the lockfile has 219 crates). It is niche and low-traffic, but it is core to the CLI's default ASCII topology output, is used at exactly two call sites (`render_text_ascii`), and `default-features = false` trims it. Acceptable — but if it ever becomes unmaintained, the blast radius is two functions in `output/cli/`. |
| `rand` | 0.10.3 | Only for the 16-bit NSDP sequence number. A per-process counter would do; `rand` is harmless. |
| `url` | 2.5.8 | Used only for `form_urlencoded` query parsing in the web server (~15 crates of `idna`/`icu` for two lines of usage). The one dependency whose weight clearly exceeds its value; a small hand-rolled percent-decode would remove it. Cosmetic. |
| `chrono` (build-dep) | 0.4.45 | Only for `BUILD_DATE` in `build.rs`. Fine. |
| `hex-literal` (dev) | 1.1.0 | For the captured-packet test vectors. Good. |

Notes:

- `Cargo.lock` is current (hyper 1.12, tokio 1.46, clap 4.5.60) and the repo
  runs dependabot + auto-merge, which is the right posture for a security-
  relevant network tool.
- `edition = "2024"` requires a recent toolchain; the CI and Dockerfile pin
  current stable, so this is fine — just don't `cargo install` from an old
  toolchain.
- The musl release build (thin LTO, `codegen-units = 16` in the committed
  `.cargo/config.toml`) is the right call for a single static binary; the
  debug binary here is 66 MB, the release artifact is a few MB.
- **Minor:** the committed `.cargo/config.toml` hard-codes `jobs = 16`
  ("Use all 16 cores") — machine-specific tuning that will be wrong elsewhere
  (harmless, but a comment or removal would be cleaner).

---

## 3. UI / web output

### 3.1 What is good

- **Zero-build, zero-asset web UI.** One HTML document: CSS with custom
  properties and a `prefers-color-scheme: dark` theme, a small vanilla-JS
  block, and CDN scripts (`marked@12.0.2`, `mermaid@10.9.1`) with `defer`.
  Offline behavior is handled: if the CDN scripts fail to load, the Mermaid
  source is shown as styled code with a note, and markdown falls back to raw
  text. There is also an "Open in mermaid.live" deep link per diagram.
- **The page is genuinely useful, not decorative.** Per-port cells with
  tooltips that state observed *and* expected state ("Port 3 — printer —
  100M full-duplex ( expected: 1G full-duplex ) — differs from the
  expectation of the config file"), a mismatch `!` marker and `warn` chip,
  summary chips ("5/8 ports up · 1×10M · 1×100M · 3×1G · 1 unexpected"),
  a port table (Port/Name/Expected/Observed), the VLAN table with PVID/
  untagged/tagged and per-cell mismatch marking, the link topology diagram
  (with per-edge link state), and the VLAN topology section with segments.
- **Good page behavior.** 30 s background auto-refresh that re-fetches the
  page, swaps the container, preserves scroll position, and skips hidden
  tabs; `?target=` re-probes a subset and is carried in the Refresh link;
  the single-switch view works (verified); `HEAD` is supported; non-GET gets
  a clean 405; `/probe` disabled returns an explanatory 404 body.
- **Accessible-minded details:** semantic sections/headers, a real legend
  footer, `rel="noopener"` on external links, viewport meta, text-based
  states (not color-only — states carry text and the `!` prefix).
- The HTML is properly escaped in JS (`escapeHtml`) and the render tests
  pin the structure.

### 3.2 What is weak

- **[Low] Inconsistent repository URLs (fork rebrand not finished).**
  The README badges and links point to `github.com/runningman84/prosafe_exporter`
  (the fork; the CHANGELOG says "README updated to reflect fork"), but the
  web page footer (`map_page.rs:622`) and the landing-page markdown
  (`page.rs:308`) still link to `github.com/dalance/prosafe_exporter`
  (upstream). Anyone clicking "prosafe_exporter" in the legend gets the wrong
  project's README. One `const` with the canonical URL used in both places
  fixes it.
- **[Low] `?theme=dark` is a no-op beyond the Refresh link.**
  The dark theme comes from `prefers-color-scheme`; the `theme` query
  parameter is only preserved in the self-link. Either implement it (a
  `data-theme` override on `:root`) or drop the parameter.
- **[Info] No CSP / `Content-Security-Policy` header.** Low risk (the page is
  served on a LAN monitoring port and contains no sensitive data), but a
  small `default-src 'self'; script-src https://cdn.jsdelivr.net ...` header
  would be a cheap hardening step, and a `Cache-Control: no-store` on `/`
  would make the auto-refresh semantics explicit (the JS already sends
  `cache: "no-store"`).
- **[Info] Metric naming/typing:** `prosafe_receive_bytes_total`,
  `prosafe_transmit_bytes_total` and `prosafe_error_packets_total` are
  **gauges** with a `_total` suffix. This is a deliberate, defensible choice
  (switch counters reset on reboot, so a Prometheus `counter` type would
  misbehave) and the README documents the underlying counters — but dashboard
  authors should know that `rate()` on these gauges includes *negative*
  deltas, so a switch reboot produces a big negative rate spike. Consider
  saying that in one line in the README's metrics table.

---

## 4. CLI output (`--map`)

Verified end-to-end against the fake switch. Highlights:

- Correct port grid with box-drawing rules, per-cell state text (`1G/f`,
  `!100M/f`, `down`, `???`), summary line with speed histogram and unexpected
  count, port-name list in two columns, `allow_down`/`unused` annotations.
- Expectation checking works as documented: a 100M port against an expected
  1G is `!`-marked and counted; `allow_down`/`unused` suppress the right
  flags (verified: the unused `spare` port down is not flagged).
- VLAN table with PVID mismatch marking (`!100` against expected PVID 1) and
  untagged/tagged lists; `vlans: probe failed ( see the log )` degradation
  when the VLAN query fails.
- Link topology in ASCII (via selkie-rendered Mermaid) with per-end link
  state and `*` external markers; `list`/`mermaid`/`dot`/`all` formats exist
  and are documented.
- VLAN topology section with per-VLAN member tables, `U`/`T`/`( pvid )`
  modes and segment counting.
- Color handling (`auto`/`always`/`never`, `NO_COLOR`) and exit codes are
  correct and scriptable.

Minor: the ASCII topology drawing is charming but alignment is width-
sensitive (long device names will push boxes around); acceptable for a
terminal diagram, just be aware when extending it.

---

## 5. Testing

138 tests, all passing, distributed sensibly: `config` 25, `map_page` 13,
`vlan_topology` 10, cli 25 (four files), `main` 8, `stats` 6, `link_topology`
5, `switch` 4, `map` 3, `protocol` 2, `prometheus` 1.

Strengths:

- Protocol decode tests use **real captured byte strings** (hex-literal),
  including multi-tag requests, 16-port bitmaps, the firmware truncation
  marker, and unknown-tag tolerance.
- The web module has **fake UDP switch tests** (tokio + real UDP sockets,
  cached VLAN TTL expiry, re-probe behavior) and snapshot-style "dump page"
  tests that render a `SwitchMap` and assert on the HTML.
- `main.rs` tests cover env-var/CLI precedence, log levels, and color modes.
- CI enforces `cargo fmt --check`, `cargo clippy -- -D warnings`, build+test
  on ubuntu/macos (musl target), a Docker build check, and a security scan.

Gaps:

- No test drives a **malformed** NSDP response through `PortStats::decode` /
  `SpeedStats::decode` — the §1.2-High panic path is invisible to the suite
  because every fixture is well-formed. Adding one short-body fixture per
  decoder (asserting `Err`, not `panic!`) would close the gap.
- No test for the loopback-target auto-detection limitation (expected `???`
  or an explicit error) — a documentation-level fix would suffice.
- `prometheus.rs` has a single test; the label set and metric text format
  (which users' PromQL depends on) would benefit from a golden-output test.

---

## 6. Documentation

Strong. The README documents every metric with labels, the config file with
semantics (`allow_down`, `unused`, uplinks), the interface auto-detection
algorithm, Docker (including *why* `--cap-add=NET_RAW` is needed), the
default-enabled/disabled `/probe` behavior and how to change it, and the
`example/` directory has a systemd unit and a realistic three-switch map
config. The k8s manifest is the standout: its header comments explain the
UDP reply/NAT/broadcast subtleties that decide whether the exporter works in
a pod at all. The CHANGELOG follows Keep a Changelog and is current (there is
an Unreleased section for the fork work).

Gaps (all small):

- The `dalance` vs `runningman84` URL split (§3.2).
- No platform note for the Linux-only `SO_BINDTODEVICE`/NET_RAW behavior (§1.2).
- No note that loopback targets need an explicit interface (§1.2).
- The 0.3.0 CHANGELOG date placeholder ("2024-XX-XX") was never filled in.

---

## 7. Findings summary (prioritized)

| # | Severity | Finding | Location |
|---|---|---|---|
| 1 | **High** | Panic on malformed NSDP response: lenient `count` + unchecked `metrics[0]`/`metrics[1]`/`metrics[5]`; reproduced. Crash in `--map`/startup, contained 500 in web mode. `VlanStats` already does the length checks the other two lack. | `src/core/stats.rs` (`PortStats::decode`, `SpeedStats::decode`), `src/core/protocol.rs` (`payload_body`, `port_stats`, `speed_stats`) |
| 2 | **Medium** | Process-wide `static` caches (`IFACE_CACHE`, `DETECTED_IFACES`, `DEFAULT_IFACE`, `HTTP_RUNTIME`) reduce testability and isolate-ability of `core`. | `src/core/switch.rs` |
| 3 | **Medium** | `SO_BINDTODEVICE` + NET_RAW check are Linux-only (`#[cfg(target_os = "linux")]`) while win/mac release archives are shipped and `host:if_name` is documented unconditionally. | `src/core/switch.rs`, `src/main.rs`, Makefile, README |
| 4 | Low | Inconsistent repo URLs: README → `runningman84`, web footer + landing page → `dalance`. | `src/output/web/map_page.rs:622`, `src/output/web/page.rs:308`, README |
| 5 | Low | Loopback targets can't be auto-detected; startup scan has no deadline (slow on machines with many interfaces). | `src/core/switch.rs` (`candidate_ifaces`, `find_iface`), `src/main.rs` (`check_startup_connectivity`) |
| 6 | Low | Global probe mutex serializes all scrape/map/probe work — correct today, an unadvertised scaling ceiling. | `src/output/web/mod.rs`, `src/output/prometheus.rs` |
| 7 | Low | `?theme=dark` parameter not actually applied (CSS uses `prefers-color-scheme`). | `src/output/web/page.rs` / JS |
| 8 | Low | `_total`-suffixed gauges: document the negative-rate-spike-on-reboot caveat for `rate()`. | README metrics table |
| 9 | Info | `map_page.rs` (1,283 lines) + inline CSS constants: the main future-maintainability cost of the UI. | `src/output/web/` |
| 10 | Info | `url` crate pulls ~15 crates for two lines of `form_urlencoded` usage; `selkie-rs` dominates the lockfile (fine, but concentrated). | `Cargo.toml` |
| 11 | Info | Committed `.cargo/config.toml` hard-codes `jobs = 16`; 0.3.0 CHANGELOG date placeholder; no `Cache-Control`/CSP on the web pages. | various |

---

## 8. Recommended improvements (in order)

1. **Harden the decoders (finding 1).** In `PortStats::decode` and
   `SpeedStats::decode`, validate the per-entry body length before indexing
   (mirror the existing `VlanStats::decode` checks) and return `Err` for
   short entries. Add two regression tests with short-body fixtures asserting
   `Err`. This is the only finding with a real failure mode, and the fix is
   ~15 lines plus two tests.
2. **Finish the fork rebrand (finding 4).** Introduce one `const
   REPO_URL` (or build-time `option_env!`) used by the web footer and the
   landing markdown; point it at the canonical repo.
3. **Document platform behavior (findings 3, 5, 8).** Three README sentences:
   interface binding/capability check are Linux-only; loopback/virtual
   targets need an explicit interface or `--default-interface`; the `_total`
   gauges and reboot behavior. Also consider passing a deadline into the
   startup interface scan so a dead target can't stall startup by minutes.
4. **De-globalize the switch client (finding 2).** Introduce a
   `ProbeContext` (interface cache + detected-iface order + default iface +
   shared UDP listen port) created in `main` and threaded through
   `probe_targets`/`ProbeSwitch`; keep the `static`s only as an internal
   detail if needed. This unlocks per-test isolation and makes the "one
   process, one exporter" assumption explicit.
5. **Golden-test the Prometheus output (testing gap).** Render a fixed
   `SwitchMap` and assert the exact text (metric names, labels, HELP lines).
   The metric surface is a public contract; it deserves the same test
   attention as the HTML.
6. **Consider dropping the `url` dependency (finding 10).** A 20-line
   percent-decoding query parser for the two `target`/`theme` parameters
   removes the icu/idna tree. Low priority — do it only if dependency count
   matters to you.
7. **When the UI grows (finding 9):** extract the CSS to a static file
   (`include_str!`), and if more than one or two more page features land,
   move to a small template engine or a build-time template step. Also
   implement or drop `?theme=dark` (finding 7).
8. **Small polish (finding 11):** fill the 0.3.0 CHANGELOG date, un-hardcode
   `jobs` in `.cargo/config.toml` (or comment it as a per-machine
   override), add `Cache-Control: no-store` (and optionally a minimal CSP)
   to the page responses.

---

## 9. Bottom line

A high-quality, production-minded tool: the hard part (a reliable client for
an undocumented proprietary protocol, including its firmware quirks and the
network plumbing around it) is done well and is well tested, the three output
modes (Prometheus, web, CLI) share a clean core, and the documentation
matches the code's sophistication. The most important fix is defensive
decoding of untrusted UDP input (one crash path, cheap fix); the rest is
polish, documentation, and incremental de-globalization. With findings 1–4
addressed, this is a reference-quality small Rust service.
