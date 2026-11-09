use crate::config::{dedupe_targets, Target};
use crate::prosafe_switch::{Duplex, Link, ProSafeSwitch, VlanStats};
use anyhow::{anyhow, Error as AnyhowError, Result};
use log::{error, info, warn};
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::Uri;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use prometheus::{Encoder, GaugeVec, Opts, Registry, TextEncoder};
use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use url::form_urlencoded;

// ---------------------------------------------------------------------------------------------------------------------
// Landing Page HTML
// ---------------------------------------------------------------------------------------------------------------------

/// The head of the web page ( / and the landing page ): a
/// self-contained stylesheet ( light / dark via prefers-color-scheme; the
/// `st-*` classes color the link states, like the colors of the --map
/// output ) and two CDN scripts ( marked.js renders the markdown blocks,
/// mermaid.js the topology diagram; both degrade gracefully when they
/// cannot be loaded, e.g. offline: the raw markdown and the embedded
/// diagram source stay visible ).
static PAGE_HEAD: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>ProSAFE Exporter</title>
<style>
:root {
  --bg: #f6f8fa; --card: #ffffff; --text: #1f2328; --muted: #656d76;
  --border: #d8dee4; --accent: #0969da; --code-bg: #f0f3f6; --warn: #bc4c00;
  --st-10g: #0a6b2f; --bg-st-10g: #d9f2e3;
  --st-1g: #1a7f37;  --bg-st-1g: #e4f5ea;
  --st-100m: #9a6700; --bg-st-100m: #fdf3cf;
  --st-10m: #7d4e00;  --bg-st-10m: #faeecb;
  --st-down: #cf222e; --bg-st-down: #ffe9e7;
  --st-unknown: #6e7781; --bg-st-unknown: #eef1f4;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #0d1117; --card: #151b23; --text: #e6edf3; --muted: #8b949e;
    --border: #2d333b; --accent: #58a6ff; --code-bg: #1c2128; --warn: #e3b341;
    --st-10g: #56d364; --bg-st-10g: #0f2e1c;
    --st-1g: #3fb950;  --bg-st-1g: #0f2417;
    --st-100m: #e3b341; --bg-st-100m: #2d230e;
    --st-10m: #d29922;  --bg-st-10m: #2b2110;
    --st-down: #f85149; --bg-st-down: #2d1215;
    --st-unknown: #8b949e; --bg-st-unknown: #1c2128;
  }
}
* { box-sizing: border-box; }
body { margin: 0; background: var(--bg); color: var(--text); font: 16px/1.5 -apple-system, "Segoe UI", Helvetica, Arial, sans-serif; }
.container { max-width: 1080px; margin: 0 auto; padding: 1.25rem 1rem 2.5rem; }
a { color: var(--accent); text-decoration: none; }
a:hover { text-decoration: underline; }
h1 { font-size: 1.35rem; margin: 0 0 .25rem; }
h2 { font-size: 1.05rem; margin: 0; }
.muted { color: var(--muted); }
.page-head { display: flex; flex-wrap: wrap; align-items: baseline; gap: .4rem 1rem; margin-bottom: .5rem; }
.page-head nav { margin-left: auto; display: flex; gap: 1rem; }
.page-head nav a { font-size: .9rem; }
.card { background: var(--card); border: 1px solid var(--border); border-radius: 10px; padding: 1rem 1.25rem; margin: 1rem 0; }
.badge { display: inline-block; padding: .05rem .6rem; border-radius: 999px; font-size: .75rem; font-weight: 600; letter-spacing: .03em; }
.badge.up { color: var(--st-1g); background: var(--bg-st-1g); }
.badge.down { color: var(--st-down); background: var(--bg-st-down); }
.switch-head { display: flex; flex-wrap: wrap; align-items: baseline; gap: .4rem 1rem; margin-bottom: .5rem; }
.switch-name { font-size: 1.1rem; font-weight: 600; color: var(--text); }
.switch-name:hover { color: var(--accent); text-decoration: none; }
.switch-addr { font-size: .8rem; color: var(--muted); background: var(--code-bg); padding: .1rem .45rem; border-radius: 6px; }
.switch-error { margin: .25rem 0 .5rem; padding: .4rem .7rem; border-radius: 8px; color: var(--st-down); background: var(--bg-st-down); font-size: .9rem; }
.chips { display: flex; flex-wrap: wrap; gap: .4rem; margin: .25rem 0 .75rem; }
.chip { font-size: .78rem; padding: .12rem .6rem; border-radius: 999px; border: 1px solid var(--border); color: var(--muted); background: var(--card); }
.chip.warn { color: var(--warn); border-color: var(--warn); font-weight: 600; }
.port-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(72px, 1fr)); gap: .4rem; }
.port { position: relative; text-align: center; border: 1px solid var(--border); border-radius: 8px; padding: .3rem .2rem .4rem; background: var(--bg-st-unknown); }
.port-no { display: block; font-size: .68rem; color: var(--muted); }
.port-state { display: block; font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: .85rem; font-weight: 600; }
.port.st-1g { background: var(--bg-st-1g); } .port.st-1g .port-state { color: var(--st-1g); }
.port.st-10g { background: var(--bg-st-10g); } .port.st-10g .port-state { color: var(--st-10g); }
.port.st-100m { background: var(--bg-st-100m); } .port.st-100m .port-state { color: var(--st-100m); }
.port.st-10m { background: var(--bg-st-10m); } .port.st-10m .port-state { color: var(--st-10m); }
.port.st-down { background: var(--bg-st-down); } .port.st-down .port-state { color: var(--st-down); }
.port.mismatch { outline: 2px solid var(--warn); outline-offset: -1px; }
.port.mismatch::after { content: "!"; position: absolute; top: -8px; right: -8px; width: 17px; height: 17px; border-radius: 50%; background: var(--warn); color: #fff; font-size: .7rem; font-weight: 700; line-height: 17px; }
.state { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-weight: 600; }
.state.st-1g { color: var(--st-1g); } .state.st-10g { color: var(--st-10g); }
.state.st-100m { color: var(--st-100m); } .state.st-10m { color: var(--st-10m); }
.state.st-down { color: var(--st-down); } .state.st-unknown { color: var(--st-unknown); }
table.port-names { width: 100%; border-collapse: collapse; margin-top: .9rem; font-size: .88rem; }
table.port-names th, table.port-names td { border: 1px solid var(--border); padding: .3rem .55rem; text-align: left; }
table.port-names th { background: var(--code-bg); font-weight: 600; }
td.vlan-mismatch { color: var(--warn); font-weight: 600; }
.diagram { display: flex; justify-content: center; align-items: center; overflow-x: auto; padding: .75rem 0; min-height: 48px; }
.diagram:empty::before { content: "rendering diagram \2026"; color: var(--muted); font-size: .85rem; }
.diagram svg { max-width: 100%; height: auto; }
.diagram-note { color: var(--muted); font-size: .85rem; display: block; margin-bottom: .5rem; }
.diagram-actions { display: flex; flex-wrap: wrap; align-items: center; gap: .6rem; margin-top: .25rem; font-size: .85rem; }
pre.code { background: var(--code-bg); border: 1px solid var(--border); border-radius: 8px; padding: .7rem .9rem; overflow-x: auto; font-size: .78rem; line-height: 1.45; margin: .5rem 0; }
details summary { cursor: pointer; color: var(--muted); font-size: .85rem; }
div.md { font-size: .95rem; }
div.md p { margin: .4rem 0; }
div.md ul { margin: .4rem 0; padding-left: 1.3rem; }
div.md code { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: .85em; background: var(--code-bg); border: 1px solid var(--border); border-radius: 5px; padding: .05em .35em; }
div.md-fallback { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: .82rem; white-space: pre-wrap; background: var(--code-bg); border-radius: 8px; padding: .6rem .8rem; }
footer.legend { margin-top: 1.5rem; padding-top: 1rem; border-top: 1px solid var(--border); }
</style>
<script src="https://cdn.jsdelivr.net/npm/marked@12.0.2/marked.min.js" defer></script>
<script src="https://cdn.jsdelivr.net/npm/mermaid@10.9.1/dist/mermaid.min.js" defer></script>
</head>
<body>
<div class="container">
"#;

/// The foot of the web page: the small amount of JavaScript that
/// renders the markdown blocks ( marked.js ) and the topology diagram
/// ( mermaid.js ) when the CDN scripts could be loaded, and re-probes
/// the map in the background every 30 seconds ( the server probes fresh
/// on every request ), swapping in the new content while keeping the
/// scroll position. Runs on DOMContentLoaded, i.e. after the deferred
/// CDN scripts ( when they loaded at all ); without them the raw
/// markdown and the embedded diagram source stay visible.
static PAGE_FOOT: &str = r#"
</div>
<script>
(function () {
  var REFRESH_MS = 30000;
  function escapeHtml(s) {
    return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }
  function render() {
    // Markdown blocks: rendered with marked.js when it could be loaded,
    // otherwise the raw markdown stays visible ( styled as code ).
    var mds = document.querySelectorAll("div.md");
    if (window.marked && typeof marked.parse === "function") {
      for (var i = 0; i < mds.length; i++) {
        mds[i].classList.remove("md-fallback");
        mds[i].innerHTML = marked.parse(mds[i].textContent);
      }
    } else {
      for (var j = 0; j < mds.length; j++) {
        mds[j].classList.add("md-fallback");
      }
    }
    // The topology diagram: rendered with mermaid.js when it could be
    // loaded, otherwise the diagram source is shown in its place.
    var srcs = document.querySelectorAll("pre.mermaid-src");
    for (var k = 0; k < srcs.length; k++) {
      var src = srcs[k];
      var target = document.getElementById(src.getAttribute("data-target"));
      if (!target) { continue; }
      if (window.mermaid && typeof mermaid.render === "function") {
        var dark = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
        mermaid.initialize({ startOnLoad: false, theme: dark ? "dark" : "default" });
        mermaid.render("diagram-" + target.id, src.textContent.trim()).then(
          function (res) {
            target.innerHTML = res.svg;
            target.classList.add("diagram-rendered");
          },
          function (err) {
            target.innerHTML =
              '<span class="diagram-note">Could not render the diagram (' +
              escapeHtml(err && err.message || err) + ").</span>";
          }
        );
      } else {
        target.innerHTML =
          '<span class="diagram-note">mermaid.js could not be loaded ( offline? ) ' +
          "&mdash; the diagram source:</span>";
        var pre = document.createElement("pre");
        pre.className = "code";
        pre.textContent = src.textContent;
        target.appendChild(pre);
      }
    }
  }
  function updateStamp() {
    var el = document.getElementById("probed-at");
    if (el) { el.textContent = new Date().toTimeString().slice(0, 8); }
  }
  // Background auto-refresh: re-probe the map every 30 seconds and swap
  // in the new content, keeping the scroll position. Skipped while the
  // tab is hidden; a failed refresh ( e.g. offline ) is retried on the
  // next tick.
  function refresh() {
    fetch(location.pathname + location.search, { cache: "no-store" }).then(
      function (r) {
        if (!r.ok) { throw new Error("HTTP " + r.status); }
        return r.text();
      }
    ).then(function (html) {
      var doc = new DOMParser().parseFromString(html, "text/html");
      var fresh = doc.querySelector(".container");
      var old = document.querySelector(".container");
      if (!fresh || !old) { return; }
      var y = window.scrollY;
      old.innerHTML = fresh.innerHTML;
      render();
      updateStamp();
      window.scrollTo(0, y);
    }).catch(function () {});
  }
  function init() {
    render();
    setInterval(function () {
      if (document.visibilityState === "visible") { refresh(); }
    }, REFRESH_MS);
  }
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
</script>
</body>
</html>
"#;

// ---------------------------------------------------------------------------------------------------------------------
// Build info
// ---------------------------------------------------------------------------------------------------------------------

static VERSION: &str = env!("CARGO_PKG_VERSION");
static GIT_REVISION: Option<&str> = option_env!("GIT_REVISION");
static RUST_VERSION: Option<&str> = option_env!("RUST_VERSION");

// ---------------------------------------------------------------------------------------------------------------------
// Exporter
// ---------------------------------------------------------------------------------------------------------------------

/// A RAII guard that decrements the active-connection counter when the
/// connection task ends.
struct ConnGuard(Arc<AtomicUsize>);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct Exporter;

impl Exporter {
    /// Bind the HTTP listener and start serving on a dedicated thread.
    ///
    /// Returns the socket address the server is listening on (useful when
    /// binding an ephemeral port) together with a handle that is closed
    /// once the server thread has finished ( i.e. after a graceful
    /// shutdown triggered by SIGTERM/SIGINT ).
    pub fn start(
        listen_address: &str,
        targets: Vec<Target>,
        enable_probe: Option<bool>,
        nsdp_listen_port: u16,
        probe_vlan: bool,
        probe_timeout: Duration,
        vlan_ttl: Duration,
    ) -> Result<(SocketAddr, std::sync::mpsc::Receiver<()>)> {
        // ":9493" binds to all interfaces; a full address ( e.g.
        // "127.0.0.1:9493" ) is accepted as well.
        let addr: SocketAddr = match listen_address.parse() {
            Ok(addr) => addr,
            Err(_) => format!("0.0.0.0{}", listen_address).parse()?,
        };

        // /probe lets arbitrary clients trigger probes of arbitrary targets;
        // with static targets configured it is disabled by default and has
        // to be re-enabled explicitly.
        let enable_probe = enable_probe.unwrap_or_else(|| targets.is_empty());

        info!("Server starting on: {:?}", addr);
        info!("Static targets: {:?}", targets);
        info!("Probe endpoint enabled: {}", enable_probe);
        info!("NSDP listen port: {}", nsdp_listen_port);
        info!("VLAN probe: {}", if probe_vlan { "enabled" } else { "disabled" });
        info!("Probe timeout: {:.3}s", probe_timeout.as_secs_f64());
        info!("VLAN cache TTL: {:.3}s", vlan_ttl.as_secs_f64());

        let (tx, rx) = std::sync::mpsc::channel::<Result<SocketAddr, String>>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();

        std::thread::Builder::new()
            .name("prosafe_exporter".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build() {
                    Ok(runtime) => runtime,
                    Err(e) => {
                        let _ = tx.send(Err(format!("failed to create runtime: {}", e)));
                        return;
                    }
                };
                let result: std::result::Result<(), String> = runtime.block_on(async move {
                    let listener = TcpListener::bind(addr)
                        .await
                        .map_err(|e| format!("failed to bind {}: {}", addr, e))?;
                    let bound = listener
                        .local_addr()
                        .map_err(|e| format!("failed to get local address: {}", e))?;
                    let _ = tx.send(Ok(bound));
                    Self::serve(
                        listener,
                        targets,
                        enable_probe,
                        nsdp_listen_port,
                        probe_vlan,
                        probe_timeout,
                        vlan_ttl,
                    )
                    .await;
                    Ok(())
                });
                if let Err(e) = result {
                    error!("Server error: {}", e);
                }
                // Tell the main thread that the server has shut down.
                let _ = done_tx.send(());
            })?;

        let bound = rx
            .recv()
            .map_err(|e| anyhow!("server thread stopped: {}", e))?
            .map_err(anyhow::Error::msg)?;

        Ok((bound, done_rx))
    }

    async fn serve(
        listener: TcpListener,
        targets: Vec<Target>,
        enable_probe: bool,
        nsdp_listen_port: u16,
        probe_vlan: bool,
        probe_timeout: Duration,
        vlan_ttl: Duration,
    ) {
        let mutex = Arc::new(Mutex::new(()));
        let active = Arc::new(AtomicUsize::new(0));

        let spawn_connection = |stream: tokio::net::TcpStream| {
            active.fetch_add(1, Ordering::SeqCst);
            let guard = ConnGuard(Arc::clone(&active));
            let stream = TokioIo::new(stream);
            let targets = targets.clone();
            let mutex = Arc::clone(&mutex);

            tokio::spawn(async move {
                let service = service_fn(move |req| {
                    handle_request(
                        req,
                        targets.clone(),
                        enable_probe,
                        nsdp_listen_port,
                        probe_vlan,
                        probe_timeout,
                        vlan_ttl,
                        mutex.clone(),
                    )
                });
                if let Err(e) = http1::Builder::new().serve_connection(stream, service).await {
                    warn!("Connection error: {}", e);
                }
                drop(guard);
            });
        };

        // Graceful shutdown: on SIGTERM/SIGINT stop accepting new
        // connections and give in-flight requests ( e.g. a long probe
        // scrape ) a short grace period to finish.
        if let (Ok(mut terminate), Ok(mut interrupt)) = (
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()),
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()),
        ) {
            loop {
                let shutdown = tokio::select! {
                    accepted = listener.accept() => {
                        let (stream, _remote_addr) = match accepted {
                            Ok(accepted) => accepted,
                            Err(e) => {
                                warn!("Accept error: {}", e);
                                continue;
                            }
                        };
                        spawn_connection(stream);
                        false
                    }
                    _ = terminate.recv() => true,
                    _ = interrupt.recv() => true,
                };
                if shutdown {
                    break;
                }
            }

            info!("shutting down: waiting for in-flight requests ( up to 10s ) ...");
            let grace = Instant::now() + Duration::from_secs(10);
            while active.load(Ordering::SeqCst) > 0 && Instant::now() < grace {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            if active.load(Ordering::SeqCst) > 0 {
                warn!(
                    "shutting down: {} connection(s) still active; dropping them",
                    active.load(Ordering::SeqCst)
                );
            }
            info!("bye");
            return;
        }

        warn!("could not install signal handlers; shutdown will not be graceful");
        loop {
            let (stream, _remote_addr) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(e) => {
                    warn!("Accept error: {}", e);
                    continue;
                }
            };
            spawn_connection(stream);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------------------------------------------------

async fn handle_request(
    req: Request<Incoming>,
    targets: Vec<Target>,
    enable_probe: bool,
    nsdp_listen_port: u16,
    probe_vlan: bool,
    probe_timeout: Duration,
    vlan_ttl: Duration,
    mutex: Arc<Mutex<()>>,
) -> Result<Response<Full<Bytes>>, AnyhowError> {
    // Only GET ( and HEAD ) are meaningful for this exporter.
    if *req.method() != hyper::Method::GET && *req.method() != hyper::Method::HEAD {
        return Ok(
            Response::builder()
                .status(405)
                .header("Allow", "GET, HEAD")
                .header("Content-Type", "text/plain; charset=utf-8")
                .body(Full::new(Bytes::from(
                    "method not allowed; use GET\n",
                )))
                .expect("static 405 response is always valid"),
        );
    }

    let uri = req.uri().clone();
    let path = uri.path().to_string();

    // The plan for this request: probe the given targets ( with or
    // without the instance label ), render the port map ( the --map
    // option as a web page ) or serve a static page.
    enum Plan {
        Probe {
            targets: Vec<Target>,
            instance_label: bool,
        },
        Map {
            targets: Vec<Target>,
            self_url: String,
        },
        Landing,
        ProbeDisabled,
    }

    let plan = match path.as_str() {
        "/healthz" => return Ok(healthz_response()),
        "/probe" if !enable_probe => Plan::ProbeDisabled,
        "/probe" => Plan::Probe {
            targets: probe_targets_from_query(&uri, &targets),
            instance_label: false,
        },
        // The port map ( the --map option as a web page ): the target(s)
        // given with ?target= ( which replace the static targets ), or
        // the static targets.
        "/" => {
            let query_targets = map_targets_from_query(&uri, &targets);
            if !query_targets.is_empty() {
                Plan::Map {
                    targets: query_targets,
                    self_url: self_url(&uri),
                }
            } else if !targets.is_empty() {
                Plan::Map {
                    targets,
                    self_url: self_url(&uri),
                }
            } else {
                Plan::Landing
            }
        }
        "/metrics" if targets.is_empty() => Plan::Landing,
        "/metrics" => Plan::Probe {
            targets,
            instance_label: true,
        },
        _ => Plan::Landing,
    };

    match plan {
        // The probe ( and the map ) performs blocking UDP I/O; run it
        // off the async runtime.
        Plan::Probe {
            targets,
            instance_label,
        } => tokio::task::spawn_blocking(move || {
            probe(
                &targets,
                instance_label,
                probe_vlan,
                mutex,
                nsdp_listen_port,
                probe_timeout,
                vlan_ttl,
            )
        })
        .await
        .map_err(|e| anyhow!("probe task failed: {}", e))?,
        Plan::Map {
            targets,
            self_url,
        } => {
            let response = tokio::task::spawn_blocking(move || {
                map_probe(
                    &targets,
                    self_url,
                    mutex,
                    nsdp_listen_port,
                    probe_timeout,
                )
            })
            .await
            .map_err(|e| anyhow!("map task failed: {}", e))?;
            Ok(response)
        }
        Plan::Landing => Ok(landing_page_response()),
        Plan::ProbeDisabled => Ok(probe_disabled_response()),
    }
}

/// Extract the (optional) `target` query parameter of a /probe request and
/// resolve it against the configured targets, so that a probed target
/// carries the same name and port configuration as in /metrics.
fn probe_targets_from_query(uri: &Uri, targets: &[Target]) -> Vec<Target> {
    uri.query()
        .into_iter()
        .flat_map(|query| form_urlencoded::parse(query.as_bytes()))
        .find(|(k, _)| k.as_ref() == "target")
        .filter(|(_, v)| !v.is_empty())
        .map(|(_, v)| v.into_owned())
        .into_iter()
        .map(|address| {
            Target::find(targets, &address)
                .cloned()
                .unwrap_or_else(|| Target::from_address(address))
        })
        .collect()
}

/// The target(s) of a / request: every `target` parameter, comma-
/// separated like the --target option; empty values are ignored and
/// duplicates dropped. An address that matches a configured target keeps
/// its name and port configuration ( like /probe ); anything else is
/// probed as a bare address.
fn map_targets_from_query(uri: &Uri, targets: &[Target]) -> Vec<Target> {
    let raw: Vec<String> = uri
        .query()
        .into_iter()
        .flat_map(|query| form_urlencoded::parse(query.as_bytes()))
        .filter(|(k, _)| k.as_ref() == "target")
        .map(|(_, v)| v.into_owned())
        .collect();

    let addresses: Vec<String> = raw
        .iter()
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(String::from)
        .collect();

    dedupe_targets(addresses)
        .into_iter()
        .map(|address| {
            Target::find(targets, &address)
                .cloned()
                .unwrap_or_else(|| Target::from_address(address))
        })
        .collect()
}

/// The path and query of the request ( e.g. "/?target=a,b" ): used as
/// the "Refresh" link of the map page, so that a reload re-probes the
/// same target(s).
fn self_url(uri: &Uri) -> String {
    uri.path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".to_string())
}

/// The port map of the / endpoint ( the --map option as a web page ):
/// probe the targets and render the map as the body of a web page. The
/// probe performs blocking UDP I/O; it is serialized with the /metrics
/// probes ( see probe_target ) by the caller.
fn map_probe(
    targets: &[Target],
    self_url: String,
    mutex: Arc<Mutex<()>>,
    nsdp_listen_port: u16,
    probe_timeout: Duration,
) -> Response<Full<Bytes>> {
    let _guard = mutex.lock();
    let maps = crate::map::probe_targets(targets, nsdp_listen_port, probe_timeout, true);
    let body = crate::map::render_web(&maps);
    map_page_response(&body, maps.len(), &self_url)
}

/// The HTML page of the / endpoint: the port map of the targets ( probed
/// fresh on every request and re-probed in the background by the page
/// every 30 seconds ) with the page header ( the probe timestamp and the
/// navigation links ).
fn map_page_response(body: &str, targets: usize, self_url: &str) -> Response<Full<Bytes>> {
    let mut page = String::with_capacity(body.len() + 8192);
    page.push_str(PAGE_HEAD);
    page.push_str(&format!(
        "<header class=\"page-head\">\n<aside><h1>ProSAFE Exporter</h1><p class=\"muted\">Port map of {targets} target(s) — probed <span id=\"probed-at\">{}</span> · auto-refresh 30 s</p></aside>\n<nav><a href=\"{}\">Refresh</a><a href=\"/metrics\">Metrics</a><a href=\"/healthz\">Health</a></nav>\n</header>\n",
        now_utc(),
        crate::map::html_escape(self_url)
    ));
    page.push_str(body);
    page.push_str(PAGE_FOOT);

    Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .header("Cache-Control", "no-store")
        .body(Full::new(Bytes::from(page)))
        .expect("map page response is always valid")
}

/// Format the current UTC time as "YYYY-MM-DDTHH:MM:SSZ" ( the same
/// format as the log timestamps ).
fn now_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let (hour, min, second) = (rem / 3_600, (rem % 3_600) / 60, rem % 60);
    let (year, month, day) = crate::civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hour, min, second
    )
}

/// Liveness endpoint: healthy as long as the HTTP server runs. The
/// reachability of the switches is reflected by the prosafe_up metric.
fn healthz_response() -> Response<Full<Bytes>> {
    Response::builder()
        .header("Content-Type", "text/plain; charset=utf-8")
        .header("Cache-Control", "no-store")
        .body(Full::new(Bytes::from("OK")))
        .expect("static healthz response is always valid")
}

fn probe_disabled_response() -> Response<Full<Bytes>> {
    Response::builder()
        .status(404)
        .header("Content-Type", "text/plain; charset=utf-8")
        .header("Cache-Control", "no-store")
        .body(Full::new(Bytes::from(
            "the /probe endpoint is disabled; enable it with --web.enable-probe\n",
        )))
        .expect("static 404 response is always valid")
}

/// The markdown of the landing page ( no static target configured ): how
/// to configure the targets that the map page shows. Rendered by
/// marked.js ( the raw markdown stays visible when the script could not
/// be loaded ).
const LANDING_MARKDOWN: &str = "**No static targets are configured** — this page shows the port map of the targets given with `--target` ( repeat the flag or use a comma-separated list ) or in the [TOML config file](https://github.com/dalance/prosafe_exporter#configuration-file) ( `--config` ).\n\nWith targets configured, this page shows a live port map of every switch: the link state of each port ( color-coded, with the port names from the config file ) and — for ports marked as `uplink` — the interconnect topology as a Mermaid diagram. The map is probed fresh on every request and re-probed automatically in the background every 30 seconds.";

/// The landing page ( no static target configured ): the title, the
/// navigation links and a markdown "Getting started" block.
fn landing_page_response() -> Response<Full<Bytes>> {
    let mut page = String::from(PAGE_HEAD);
    page.push_str(
        "<header class=\"page-head\">\n<aside><h1>ProSAFE Exporter</h1><p class=\"muted\">Port map &amp; metrics for NETGEAR ProSAFE switches.</p></aside>\n<nav><a href=\"/\">Refresh</a><a href=\"/metrics\">Metrics</a><a href=\"/healthz\">Health</a></nav>\n</header>\n",
    );
    page.push_str("<section class=\"card\">\n<h2>Getting started</h2>\n");
    page.push_str(&format!(
        "<div class=\"md\">{}</div>\n</section>\n",
        crate::map::html_escape(LANDING_MARKDOWN)
    ));
    page.push_str(PAGE_FOOT);

    Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .body(Full::new(Bytes::from(page)))
        .expect("static landing page response is always valid")
}

/// Targets that already produced the "missing interface" warning, so that
/// repeated probes of the same target do not spam the log.
static MISSING_IFACE_WARNINGS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();

fn warn_missing_iface_once(target: &str) {
    let warned = MISSING_IFACE_WARNINGS.get_or_init(Default::default);
    if let Ok(mut warned) = warned.lock() {
        if warned.insert(target.to_string()) {
            warn!(
                "target '{}' does not specify a network interface; auto-detecting an interface that reaches it (use '{}:<if_name>' to be explicit)",
                target, target
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------------------------------------------------

/// The per-instance / per-port gauges filled in while probing targets.
struct ProbeMetrics {
    up: GaugeVec,
    probe_duration: GaugeVec,
    receive_bytes: GaugeVec,
    transmit_bytes: GaugeVec,
    error_packets: GaugeVec,
    link_speed: GaugeVec,
    expected_link_speed: GaugeVec,
    link_duplex: GaugeVec,
    expected_link_duplex: GaugeVec,
    port_allow_down: GaugeVec,
    port_unused: GaugeVec,
    expected_port_pvid: GaugeVec,
    expected_vlan_untagged: GaugeVec,
    expected_vlan_tagged: GaugeVec,
    vlan_engine: GaugeVec,
    port_pvid: GaugeVec,
    vlan_untagged: GaugeVec,
    vlan_tagged: GaugeVec,
}

impl ProbeMetrics {
    fn new(instance_label: bool, registry: &Registry) -> Result<Self, AnyhowError> {
        // The "switch" label carries the name of the switch from the
        // config file ( empty when the target is not named ) and the
        // "port_name" label the name of a port ( empty when unnamed ).
        let up_label_names = if instance_label {
            vec!["instance", "switch"]
        } else {
            vec!["switch"]
        };
        let label_names = if instance_label {
            vec!["instance", "switch", "port", "port_name"]
        } else {
            vec!["switch", "port", "port_name"]
        };
        let vlan_label_names = if instance_label {
            vec!["instance", "switch", "port", "port_name", "vlan"]
        } else {
            vec!["switch", "port", "port_name", "vlan"]
        };

        let up = GaugeVec::new(
            Opts::new("prosafe_up", "The last query is successful."),
            &up_label_names,
        )?;
        let probe_duration = GaugeVec::new(
            Opts::new(
                "prosafe_probe_duration_seconds",
                "Duration of the last NSDP probe of this target in seconds.",
            ),
            &up_label_names,
        )?;
        let receive_bytes = GaugeVec::new(
            Opts::new("prosafe_receive_bytes_total", "Incoming transfer in bytes."),
            &label_names,
        )?;
        let transmit_bytes = GaugeVec::new(
            Opts::new("prosafe_transmit_bytes_total", "Outgoing transfer in bytes."),
            &label_names,
        )?;
        let error_packets = GaugeVec::new(
            Opts::new("prosafe_error_packets_total", "Transfer error in packets."),
            &label_names,
        )?;
        let link_speed = GaugeVec::new(
            Opts::new("prosafe_link_speed", "Link speed in Mbps."),
            &label_names,
        )?;
        let expected_link_speed = GaugeVec::new(
            Opts::new(
                "prosafe_expected_link_speed",
                "Expected link speed of the port in Mbps, from the config file.",
            ),
            &label_names,
        )?;
        let link_duplex = GaugeVec::new(
            Opts::new(
                "prosafe_link_duplex",
                "Duplex mode of the link ( 1: full-duplex, 0: half-duplex ).",
            ),
            &label_names,
        )?;
        let expected_link_duplex = GaugeVec::new(
            Opts::new(
                "prosafe_expected_link_duplex",
                "Expected duplex mode of the port ( 1: full-duplex, 0: half-duplex ), from the config file.",
            ),
            &label_names,
        )?;
        let port_allow_down = GaugeVec::new(
            Opts::new(
                "prosafe_port_allow_down",
                "The port is marked allow_down in the config file ( a down link is not unexpected, e.g. a device that is powered off at night ). One sample ( with value 1 ) per marked port.",
            ),
            &label_names,
        )?;
        let port_unused = GaugeVec::new(
            Opts::new(
                "prosafe_port_unused",
                "The port is marked unused in the config file ( a free port: a down link is the expected state, an up link is unexpected ). One sample ( with value 1 ) per marked port.",
            ),
            &label_names,
        )?;
        let expected_port_pvid = GaugeVec::new(
            Opts::new(
                "prosafe_expected_port_pvid",
                "The expected port VLAN ID ( PVID ) of the port ( from the config file ).",
            ),
            &label_names,
        )?;
        let expected_vlan_untagged = GaugeVec::new(
            Opts::new(
                "prosafe_expected_port_vlan_untagged",
                "1 if the port is expected to be an untagged member of the VLAN ( from the config file ).",
            ),
            &vlan_label_names,
        )?;
        let expected_vlan_tagged = GaugeVec::new(
            Opts::new(
                "prosafe_expected_port_vlan_tagged",
                "1 if the port is expected to be a tagged member of the VLAN ( from the config file ).",
            ),
            &vlan_label_names,
        )?;
        let vlan_engine = GaugeVec::new(
            Opts::new(
                "prosafe_vlan_engine",
                "VLAN engine mode of the switch ( 0: disabled, 1: port basic, 2: port advanced, 3: 802.1Q basic, 4: 802.1Q advanced ).",
            ),
            &up_label_names,
        )?;
        let port_pvid = GaugeVec::new(
            Opts::new("prosafe_port_pvid", "Port VLAN ID ( PVID ) of the port."),
            &label_names,
        )?;
        let vlan_untagged = GaugeVec::new(
            Opts::new(
                "prosafe_port_vlan_untagged",
                "1 if the port is an untagged member of the VLAN ( the VLAN is carried without an 802.1Q tag on the port ).",
            ),
            &vlan_label_names,
        )?;
        let vlan_tagged = GaugeVec::new(
            Opts::new(
                "prosafe_port_vlan_tagged",
                "1 if the port is a tagged member of the VLAN ( the VLAN is carried with an 802.1Q tag on the port ).",
            ),
            &vlan_label_names,
        )?;

        registry.register(Box::new(up.clone()))?;
        registry.register(Box::new(probe_duration.clone()))?;
        registry.register(Box::new(receive_bytes.clone()))?;
        registry.register(Box::new(transmit_bytes.clone()))?;
        registry.register(Box::new(error_packets.clone()))?;
        registry.register(Box::new(link_speed.clone()))?;
        registry.register(Box::new(expected_link_speed.clone()))?;
        registry.register(Box::new(link_duplex.clone()))?;
        registry.register(Box::new(expected_link_duplex.clone()))?;
        registry.register(Box::new(port_allow_down.clone()))?;
        registry.register(Box::new(port_unused.clone()))?;
        registry.register(Box::new(expected_port_pvid.clone()))?;
        registry.register(Box::new(expected_vlan_untagged.clone()))?;
        registry.register(Box::new(expected_vlan_tagged.clone()))?;
        registry.register(Box::new(vlan_engine.clone()))?;
        registry.register(Box::new(port_pvid.clone()))?;
        registry.register(Box::new(vlan_untagged.clone()))?;
        registry.register(Box::new(vlan_tagged.clone()))?;

        Ok(Self {
            up,
            probe_duration,
            receive_bytes,
            transmit_bytes,
            error_packets,
            link_speed,
            expected_link_speed,
            link_duplex,
            expected_link_duplex,
            port_allow_down,
            port_unused,
            expected_port_pvid,
            expected_vlan_untagged,
            expected_vlan_tagged,
            vlan_engine,
            port_pvid,
            vlan_untagged,
            vlan_tagged,
        })
    }
}

fn probe(
    targets: &[Target],
    instance_label: bool,
    probe_vlan: bool,
    mutex: Arc<Mutex<()>>,
    nsdp_listen_port: u16,
    probe_timeout: Duration,
    vlan_ttl: Duration,
) -> Result<Response<Full<Bytes>>, AnyhowError> {
    let registry = Registry::new();

    let build_info = GaugeVec::new(
        Opts::new(
            "prosafe_build_info",
            "A metric with a constant '1' value labeled by version, revision and rustversion.",
        ),
        &["version", "revision", "rustversion"],
    )?;
    registry.register(Box::new(build_info.clone()))?;

    let git_revision = GIT_REVISION.unwrap_or("");
    let rust_version = RUST_VERSION.unwrap_or("");
    build_info
        .with_label_values(&[VERSION, git_revision, rust_version])
        .set(1.0);

    let metrics = ProbeMetrics::new(instance_label, &registry)?;

    for target in targets {
        probe_target(
            target,
            instance_label,
            probe_vlan,
            &mutex,
            &metrics,
            nsdp_listen_port,
            probe_timeout,
            vlan_ttl,
        );
    }

    render_metrics_response(&registry)
}

/// The number of NSDP request attempts one target may trigger: auto-
/// detection may try every non-loopback interface once, plus the port
/// statistics and the link speed request, and up to two requests for
/// the VLAN probe ( engine mode and PVID, membership ). Every request
/// is sent at most twice ( one retransmission on a missing reply ).
/// Used to bound the total time a single target can take.
fn max_probe_attempts(auto_detect: bool, probe_vlan: bool) -> u32 {
    const REQUEST_ATTEMPTS: u32 = 2;
    let ifaces = if auto_detect {
        interfaces::Interface::get_all()
            .unwrap_or_default()
            .iter()
            .filter(|i| !i.name.starts_with("lo"))
            .count() as u32
    } else {
        0
    };
    let requests = ifaces.saturating_add(2 + 2 * u32::from(probe_vlan));
    requests * REQUEST_ATTEMPTS
}

/// The gauge value of a duplex mode ( 1: full, 0: half ).
fn duplex_value(duplex: Duplex) -> f64 {
    match duplex {
        Duplex::Full => 1.0,
        Duplex::Half => 0.0,
    }
}

/// The label values of the per-port metrics of a target.
fn port_labels(
    instance_label: bool,
    address: &str,
    switch: &str,
    port: u8,
    target: &Target,
) -> Vec<String> {
    let port_name = target
        .ports
        .get(&port)
        .and_then(|p| p.name.as_deref())
        .unwrap_or("");
    let mut labels = Vec::with_capacity(if instance_label { 4 } else { 3 });
    if instance_label {
        labels.push(String::from(address));
    }
    labels.push(String::from(switch));
    labels.push(port.to_string());
    labels.push(String::from(port_name));
    labels
}

/// The label values of the per-port / per-VLAN metrics of a target.
fn vlan_labels(
    instance_label: bool,
    address: &str,
    switch: &str,
    port: u8,
    vlan: u16,
    target: &Target,
) -> Vec<String> {
    let mut labels = port_labels(instance_label, address, switch, port, target);
    labels.push(vlan.to_string());
    labels
}

fn probe_target(
    target: &Target,
    instance_label: bool,
    probe_vlan: bool,
    mutex: &Arc<Mutex<()>>,
    metrics: &ProbeMetrics,
    nsdp_listen_port: u16,
    probe_timeout: Duration,
    vlan_ttl: Duration,
) {
    let switch = target.name.as_deref().unwrap_or("");
    let up_labels = if instance_label {
        vec![target.address.as_str(), switch]
    } else {
        vec![switch]
    };

    // A target is "host" or "host:if_name". A missing or empty
    // interface name is auto-detected for this probe.
    let (host, if_name) = match target.address.split_once(':') {
        Some((h, i)) if !i.is_empty() => (h, Some(i)),
        Some((h, _)) => (h, None),
        None => (target.address.as_str(), None),
    };

    info!("Access to switch: {} through {}", host, if_name.unwrap_or("*"));

    // Bound the whole probe of this target so that /metrics always
    // completes in a predictable time ( see max_probe_attempts ).
    let auto_detect = matches!(if_name, None | Some("*"));
    let started = Instant::now();
    let deadline = started
        + probe_timeout
            .checked_mul(max_probe_attempts(auto_detect, probe_vlan))
            .unwrap_or(Duration::MAX);

    let _guard = mutex.lock();

    let if_name = match if_name {
        Some(name) if name != "*" => String::from(name),
        _ => {
            if if_name.is_none() {
                warn_missing_iface_once(&target.address);
            }
            let sw = ProSafeSwitch::new(host, "*", nsdp_listen_port, probe_timeout);
            match sw.find_iface(probe_timeout, Some(deadline)) {
                Ok(iface) => iface,
                Err(x) => {
                    warn!("Fail to access: {}", x);
                    String::from("*")
                }
            }
        }
    };

    let sw = ProSafeSwitch::new(host, &if_name, nsdp_listen_port, probe_timeout);

    // The expectations come from the config file, not from the probe;
    // report them even when the switch is unreachable.
    for (port, pc) in &target.ports {
        let labels = port_labels(instance_label, &target.address, switch, *port, target);
        if let Some(speed) = pc.expected_speed_mbps {
            metrics.expected_link_speed.with_label_values(&labels).set(speed);
        }
        if let Some(duplex) = pc.expected_duplex {
            metrics
                .expected_link_duplex
                .with_label_values(&labels)
                .set(duplex_value(duplex));
        }
        if let Some(pvid) = pc.expected_pvid {
            metrics
                .expected_port_pvid
                .with_label_values(&labels)
                .set(f64::from(pvid));
        }
        for vlan in &pc.expected_untagged_vlans {
            metrics.expected_vlan_untagged.with_label_values(&vlan_labels(
                instance_label,
                &target.address,
                switch,
                *port,
                *vlan,
                target,
            )).set(1.0);
        }
        for vlan in &pc.expected_tagged_vlans {
            metrics.expected_vlan_tagged.with_label_values(&vlan_labels(
                instance_label,
                &target.address,
                switch,
                *port,
                *vlan,
                target,
            )).set(1.0);
        }
        if pc.allow_down {
            metrics.port_allow_down.with_label_values(&labels).set(1.0);
        }
        if pc.unused {
            metrics.port_unused.with_label_values(&labels).set(1.0);
        }
    }

    let up = if Instant::now() >= deadline {
        metrics.up.with_label_values(&up_labels).set(0.0);
        warn!("Fail to access: {} ( time budget exhausted )", target.address);
        false
    } else {
        probe_port_stat(&sw, target, instance_label, &up_labels, metrics)
    };

    if Instant::now() < deadline {
        probe_speed_stat(&sw, target, instance_label, metrics);
    }

    // The VLAN query is opt-in and cached: the configuration is static,
    // so it is re-probed only when the cache entry is older than
    // vlan_ttl, and only while the switch is reachable at all.
    if probe_vlan && up && Instant::now() < deadline {
        probe_vlan_stat(&sw, target, instance_label, metrics, vlan_ttl);
    }

    metrics
        .probe_duration
        .with_label_values(&up_labels)
        .set(started.elapsed().as_secs_f64());
}

/// Probe the port statistics. Returns true when the switch answered ( in
/// which case `prosafe_up` is 1 ).
fn probe_port_stat(
    sw: &ProSafeSwitch,
    target: &Target,
    instance_label: bool,
    up_labels: &[&str],
    metrics: &ProbeMetrics,
) -> bool {
    let switch = target.name.as_deref().unwrap_or("");
    match sw.port_stat() {
        Ok(stats) => {
            for s in stats.stats {
                let labels =
                    port_labels(instance_label, &target.address, switch, s.port_no, target);

                metrics
                    .receive_bytes
                    .with_label_values(&labels)
                    .set(s.recv_bytes as f64);
                metrics
                    .transmit_bytes
                    .with_label_values(&labels)
                    .set(s.send_bytes as f64);
                metrics
                    .error_packets
                    .with_label_values(&labels)
                    .set(s.error_pkts as f64);
            }

            metrics.up.with_label_values(&up_labels).set(1.0);
            true
        }
        Err(x) => {
            metrics.up.with_label_values(&up_labels).set(0.0);
            warn!("Fail to access: {} ( {} )", target.address, x);
            false
        }
    }
}

fn probe_speed_stat(
    sw: &ProSafeSwitch,
    target: &Target,
    instance_label: bool,
    metrics: &ProbeMetrics,
) {
    let switch = target.name.as_deref().unwrap_or("");
    match sw.speed_stat() {
        Ok(stats) => {
            for s in stats.stats {
                let labels =
                    port_labels(instance_label, &target.address, switch, s.port_no, target);

                let speed = match s.link {
                    Link::None => 0,
                    Link::Speed10Mbps => 10,
                    Link::Speed100Mbps => 100,
                    Link::Speed1Gbps => 1000,
                    Link::Speed10Gbps => 10000,
                    Link::Unknown => 0,
                };
                metrics
                    .link_speed
                    .with_label_values(&labels)
                    .set(f64::from(speed));
                // Only reported when the link is up with a known status.
                if let Some(duplex) = s.duplex {
                    metrics
                        .link_duplex
                        .with_label_values(&labels)
                        .set(duplex_value(duplex));
                }
            }
        }
        Err(x) => {
            warn!("Fail to access: {} ( {} )", target.address, x);
        }
    }
}

/// The cached VLAN configuration per target ( keyed by the target
/// address ). The VLAN setup of a switch is effectively static, so it is
/// re-probed only after the TTL of --probe.vlan-ttl has elapsed.
#[derive(Clone)]
struct VlanCacheEntry {
    fetched_at: Instant,
    stats: VlanStats,
}

static VLAN_CACHE: OnceLock<Mutex<HashMap<String, VlanCacheEntry>>> = OnceLock::new();

fn vlan_cache() -> &'static Mutex<HashMap<String, VlanCacheEntry>> {
    VLAN_CACHE.get_or_init(Default::default)
}

fn probe_vlan_stat(
    sw: &ProSafeSwitch,
    target: &Target,
    instance_label: bool,
    metrics: &ProbeMetrics,
    vlan_ttl: Duration,
) {
    // A fresh cache entry is used as-is: no extra NSDP traffic, only the
    // port statistics and the link speed are re-probed on every scrape.
    let cache = vlan_cache();
    let cached = cache
        .lock()
        .unwrap()
        .get(&target.address)
        .filter(|entry| entry.fetched_at.elapsed() < vlan_ttl)
        .map(|entry| entry.stats.clone());

    let stats = match cached {
        Some(stats) => stats,
        None => {
            // Probe the VLAN configuration. Only a complete answer ( one
            // that reports the engine mode ) is cached; a failed probe or
            // a spurious empty answer ( some firmware returns a valid
            // response with no VLAN TLV ) serves the stale data instead
            // of dropping ( or caching an empty ) result.
            let probed = match sw.vlan_stat() {
                Ok(stats) if stats.engine.is_some() => {
                    cache.lock().unwrap().insert(
                        target.address.clone(),
                        VlanCacheEntry {
                            fetched_at: Instant::now(),
                            stats: stats.clone(),
                        },
                    );
                    Some(stats)
                }
                Ok(_) => {
                    warn!(
                        "Fail to access: {} ( the switch returned no VLAN data )",
                        target.address
                    );
                    None
                }
                Err(x) => {
                    warn!("Fail to access: {} ( {} )", target.address, x);
                    None
                }
            };
            match probed {
                Some(stats) => stats,
                None => match cache
                    .lock()
                    .unwrap()
                    .get(&target.address)
                    .map(|entry| entry.stats.clone())
                {
                    Some(stale) => stale,
                    None => return,
                },
            }
        }
    };

    let switch = target.name.as_deref().unwrap_or("");
    let up_labels = if instance_label {
        vec![target.address.as_str(), switch]
    } else {
        vec![switch]
    };
    if let Some(engine) = stats.engine {
        metrics
            .vlan_engine
            .with_label_values(&up_labels)
            .set(f64::from(engine));
    }
    for pvid in &stats.pvids {
        let labels = port_labels(instance_label, &target.address, switch, pvid.port_no, target);
        metrics.port_pvid.with_label_values(&labels).set(f64::from(pvid.pvid));
    }
    // The member VLANs of every port, split into the untagged and the
    // tagged ones ( a member of a VLAN is either untagged or tagged on a
    // port, the cell state of the Netgear UI ).
    for membership in &stats.memberships {
        for port_no in &membership.member_ports {
            let labels = vlan_labels(
                instance_label,
                &target.address,
                switch,
                *port_no,
                membership.vlan,
                target,
            );
            let gauge = if membership.tagged_ports.contains(port_no) {
                &metrics.vlan_tagged
            } else {
                &metrics.vlan_untagged
            };
            gauge.with_label_values(&labels).set(1.0);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Process self-metrics
// ---------------------------------------------------------------------------------------------------------------------

/// Process-level self metrics ( `process_*` ), in the style of the
/// Prometheus client libraries, read from /proc. Returns the encoded text
/// ( HELP/TYPE/samples ); on systems without /proc only the start-time
/// metric is available.
fn process_metrics() -> String {
    static START_TIME: LazyLock<f64> = LazyLock::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
    });

    let mut out = String::new();

    if let Some(cpu) = read_cpu_seconds() {
        out += "# HELP process_cpu_seconds_total Total user and system CPU time spent in seconds.\n";
        out += "# TYPE process_cpu_seconds_total counter\n";
        out += &format!("process_cpu_seconds_total {cpu:.3}\n");
    }
    if let Some(fds) = read_open_fds() {
        out += "# HELP process_open_fds Number of open file descriptors.\n";
        out += "# TYPE process_open_fds gauge\n";
        out += &format!("process_open_fds {fds}\n");
    }
    if let Some(max_fds) = read_max_fds() {
        out += "# HELP process_max_fds Maximum number of open file descriptors.\n";
        out += "# TYPE process_max_fds gauge\n";
        out += &format!("process_max_fds {max_fds}\n");
    }
    if let Some(vm) = read_vm_bytes("VmSize") {
        out += "# HELP process_virtual_memory_bytes Virtual memory size in bytes.\n";
        out += "# TYPE process_virtual_memory_bytes gauge\n";
        out += &format!("process_virtual_memory_bytes {vm}\n");
    }
    if let Some(rss) = read_vm_bytes("VmRSS") {
        out += "# HELP process_resident_memory_bytes Resident memory size in bytes.\n";
        out += "# TYPE process_resident_memory_bytes gauge\n";
        out += &format!("process_resident_memory_bytes {rss}\n");
    }
    out += "# HELP process_start_time_seconds Start time of the process since unix epoch in seconds.\n";
    out += "# TYPE process_start_time_seconds gauge\n";
    out += &format!("process_start_time_seconds {:.3}\n", *START_TIME);

    out
}

/// utime + stime from /proc/self/stat, converted from clock ticks to
/// seconds ( USER_HZ is 100 on Linux x86_64/aarch64 ).
fn read_cpu_seconds() -> Option<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // The comm field may contain spaces and parentheses; the numeric
    // fields start after the last ')'. Fields after comm: state(3),
    // pgrp(4), session(5), tty_nr(6), tpgid(7), flags(8), minflt(9),
    // cminflt(10), majflt(11), cmajflt(12), utime(13), stime(14).
    let close = stat.rfind(')')?;
    let fields: Vec<&str> = stat[close + 2..].split_whitespace().collect();
    let utime: u64 = fields.get(10)?.parse().ok()?;
    let stime: u64 = fields.get(11)?.parse().ok()?;
    Some((utime + stime) as f64 / 100.0)
}

fn read_open_fds() -> Option<u64> {
    let count = std::fs::read_dir("/proc/self/fd").ok()?.filter_map(|e| e.ok()).count();
    Some(count as u64)
}

fn read_max_fds() -> Option<u64> {
    let limits = std::fs::read_to_string("/proc/self/limits").ok()?;
    for line in limits.lines() {
        if let Some(rest) = line.strip_prefix("Max open files") {
            let soft: u64 = rest.trim_start().split_whitespace().next()?.parse().ok()?;
            return Some(soft);
        }
    }
    None
}

fn read_vm_bytes(field: &str) -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(field) {
            let kb: u64 = rest
                .trim_start_matches(':')
                .split_whitespace()
                .next()?
                .parse()
                .ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

/// Encode the registry in the new Prometheus text format (version 2.0,
/// OpenMetrics compatible): the payload is terminated by a `# EOF` line and
/// served as `text/plain; version=2.0.0; charset=utf-8`.
fn render_metrics_response(registry: &Registry) -> Result<Response<Full<Bytes>>, AnyhowError> {
    let mut metric_families = registry.gather();
    // Drop families that received no samples (e.g. because the switch was
    // unreachable); the text encoder rejects metric families without metrics.
    metric_families.retain(|mf| !mf.get_metric().is_empty());

    let mut buffer = Vec::new();
    TextEncoder::new().encode(&metric_families, &mut buffer)?;
    buffer.extend_from_slice(process_metrics().as_bytes());
    buffer.extend_from_slice(b"# EOF\n");

    Response::builder()
        .header("Content-Type", "text/plain; version=2.0.0; charset=utf-8")
        .header("Cache-Control", "no-store")
        .body(Full::new(Bytes::from(buffer)))
        .map_err(|e| anyhow!("failed to build response: {}", e))
}

// ---------------------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    async fn body_of<B>(response: Response<B>) -> String
    where
        B: http_body_util::BodyExt + Unpin,
        B::Error: std::fmt::Debug,
    {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn content_type<B: hyper::body::Body>(response: &Response<B>) -> String {
        response
            .headers()
            .get("Content-Type")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string()
    }

    /// The tests that run a fake switch on UDP port 63322 are serialized
    /// so that they do not collide on the port.
    static FAKE_SWITCH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Build a minimal NSDP response with the given sequence number and
    /// ( tag, value ) pairs.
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

    /// Start a test server with the default probe timeout on an ephemeral
    /// port and return its address.
    fn start_test_server(
        listen: &str,
        targets: Vec<String>,
        enable_probe: Option<bool>,
        nsdp_listen_port: u16,
        probe_vlan: bool,
    ) -> SocketAddr {
        let targets: Vec<Target> = targets.into_iter().map(Target::from_address).collect();
        start_test_server_with_targets(
            listen,
            targets,
            enable_probe,
            nsdp_listen_port,
            probe_vlan,
            Duration::from_secs(900),
        )
    }

    /// Start a test server with named targets on an ephemeral port and
    /// return its address.
    fn start_test_server_with_targets(
        listen: &str,
        targets: Vec<Target>,
        enable_probe: Option<bool>,
        nsdp_listen_port: u16,
        probe_vlan: bool,
        vlan_ttl: Duration,
    ) -> SocketAddr {
        let (addr, _done) = Exporter::start(
            listen,
            targets,
            enable_probe,
            nsdp_listen_port,
            probe_vlan,
            Duration::from_secs(1),
            vlan_ttl,
        )
        .unwrap();
        addr
    }

    /// Start a fake switch that answers up to `max_responses` NSDP
    /// requests ( from the given source port ) with the data for every
    /// requested tag and counts them. It stops after `max_responses`
    /// so that the UDP port is released for the next test; await the
    /// returned handle to wait for the switch to stop ( which releases
    /// the port deterministically, e.g. when it receives fewer requests
    /// than max_responses ).
    async fn start_fake_vlan_switch(
        nsdp_listen_port: u16,
        max_responses: u32,
        requests: &Arc<AtomicUsize>,
    ) -> tokio::task::JoinHandle<()> {
        let listener = tokio::net::UdpSocket::bind("0.0.0.0:63322").await.unwrap();
        let counter = Arc::clone(requests);
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            let mut stats_body = vec![1u8]; // port 1
            stats_body.extend_from_slice(&1u64.to_be_bytes());
            stats_body.extend_from_slice(&2u64.to_be_bytes());
            stats_body.extend_from_slice(&[0u8; 24]); // 3 undocumented counters
            stats_body.extend_from_slice(&3u64.to_be_bytes());
            // port 1: 1G full-duplex
            let speed_body: [u8; 3] = [1, 5, 1];
            let engine_body: [u8; 1] = [3]; // 802.1Q basic
            let port_conf_body: [u8; 3] = [0, 1, 0x80];
            let q1: [u8; 4] = [0, 1, 0x80, 0]; // vlan 1: port 1 untagged
            let q100: [u8; 4] = [0, 100, 0x80, 0x80]; // vlan 100: port 1 tagged
            let pvid_body: [u8; 3] = [1, 0, 1]; // port 1: PVID 1

            let mut responses = 0u32;
            while responses < max_responses {
                let (len, addr) = match listener.recv_from(&mut buf).await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                // Answer only the exporter under test; ignore requests of
                // other ( concurrently running ) tests.
                if addr.port() != nsdp_listen_port {
                    continue;
                }
                let seq = u16::from_be_bytes([buf[22], buf[23]]);

                // Collect the requested tags ( 4-byte TLVs after the
                // 32-byte header, terminated by 0xffff ).
                let mut tags = Vec::new();
                let mut i = 32usize;
                while i + 4 <= len {
                    let tag = u16::from_be_bytes([buf[i], buf[i + 1]]);
                    if tag == 0xffff {
                        break;
                    }
                    tags.push(tag);
                    i += 4;
                }

                let mut tlvs: Vec<(u16, &[u8])> = Vec::new();
                for tag in tags {
                    match tag {
                        0x1000 => tlvs.push((tag, &stats_body)),
                        0x0c00 => tlvs.push((tag, &speed_body)),
                        0x2000 => tlvs.push((tag, &engine_body)),
                        0x2400 => tlvs.push((tag, &port_conf_body)),
                        0x2800 => {
                            tlvs.push((tag, &q1));
                            tlvs.push((tag, &q100));
                        }
                        0x3000 => tlvs.push((tag, &pvid_body)),
                        _ => {}
                    }
                }

                let resp = nsdp_response(seq, &tlvs);
                listener.send_to(&resp, addr).await.unwrap();
                responses += 1;
                counter.fetch_add(1, Ordering::SeqCst);
            }
        })
    }

    /// Start a server on an ephemeral port and issue a single request
    /// with the given HTTP method.
    async fn get_with_method(addr: &SocketAddr, path: &str, method: &str) -> Response<Incoming> {
        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let io = TokioIo::new(stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
        tokio::task::spawn(async move {
            if let Err(e) = conn.await {
                eprintln!("client connection error: {e}");
            }
        });
        let request = Request::builder()
            .method(method)
            .uri(path)
            .body(Full::new(Bytes::new()))
            .unwrap();
        sender.send_request(request).await.unwrap()
    }

    /// Start a server on an ephemeral port and issue a single GET request.
    async fn get(addr: &SocketAddr, path: &str) -> Response<Incoming> {
        get_with_method(addr, path, "GET").await
    }

    #[tokio::test]
    async fn test_metrics_response_uses_new_prometheus_format() {
        let registry = Registry::new();
        let up = GaugeVec::new(
            Opts::new("prosafe_up", "The last query is successful."),
            &[],
        )
        .unwrap();
        // Registered but never populated: must be dropped from the output.
        let link_speed = GaugeVec::new(
            Opts::new("prosafe_link_speed", "Link speed in Mbps."),
            &["port"],
        )
        .unwrap();

        registry.register(Box::new(up.clone())).unwrap();
        registry.register(Box::new(link_speed)).unwrap();
        up.with_label_values::<&str>(&[]).set(1.0);

        let response = render_metrics_response(&registry).unwrap();

        assert_eq!(
            content_type(&response),
            "text/plain; version=2.0.0; charset=utf-8"
        );

        let body = body_of(response).await;
        assert!(
            body.ends_with("# EOF\n"),
            "payload must end with the OpenMetrics '# EOF' marker:\n{}",
            body
        );
        assert!(body.contains("# HELP prosafe_up The last query is successful."));
        assert!(body.contains("# TYPE prosafe_up gauge"));
        assert!(body.contains("prosafe_up 1\n"));
        assert!(
            !body.contains("prosafe_link_speed"),
            "metric families without samples must be dropped:\n{}",
            body
        );
    }

    #[tokio::test]
    async fn test_unknown_path_returns_landing_page() {
        let addr = start_test_server(":0", vec![], None, 63321, false);

        let response = get(&addr, "/nope").await;

        assert_eq!(response.status(), 200);
        assert_eq!(content_type(&response), "text/html; charset=utf-8");
        let body = body_of(response).await;
        assert!(body.contains("ProSAFE Exporter"));
        // No static targets: the landing page ( markdown "Getting
        // started" block, navigation links, no forms ).
        assert!(body.contains("No static targets"), "{}", body);
        assert!(body.contains(r#"<div class="md">"#), "{}", body);
        assert!(body.contains(r#"<a href="/metrics">Metrics</a>"#), "{}", body);
        assert!(!body.contains("<form"), "{}", body);
    }

    #[tokio::test]
    async fn test_metrics_without_target_returns_landing_page() {
        let addr = start_test_server(":0", vec![], None, 63321, false);

        let response = get(&addr, "/metrics").await;

        assert_eq!(response.status(), 200);
        assert_eq!(content_type(&response), "text/html; charset=utf-8");
    }

    #[tokio::test]
    async fn test_probe_without_target_returns_build_info_only() {
        let addr = start_test_server(":0", vec![], None, 63321, false);

        let response = get(&addr, "/probe").await;

        assert_eq!(response.status(), 200);
        assert_eq!(
            content_type(&response),
            "text/plain; version=2.0.0; charset=utf-8"
        );

        let body = body_of(response).await;
        assert!(body.contains("prosafe_build_info{"));
        assert!(!body.contains("prosafe_up"));
        assert!(body.ends_with("# EOF\n"));
    }

    #[tokio::test]
    async fn test_metrics_with_unreachable_target_reports_down_switch() {
        let addr = start_test_server(":0", vec!["127.0.0.1:lo2".to_string()], None, 63401, false);

        // There is no interface lo2, so the probe has to fail gracefully
        // and report the instance as down.
        let response = get(&addr, "/metrics").await;

        assert_eq!(response.status(), 200);
        assert_eq!(
            content_type(&response),
            "text/plain; version=2.0.0; charset=utf-8"
        );

        let body = body_of(response).await;
        assert!(body.contains("prosafe_build_info{"));
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1:lo2",switch=""} 0"#));
        assert!(body.ends_with("# EOF\n"));
    }

    #[tokio::test]
    async fn test_metrics_with_bare_host_target_auto_detects_interface() {
        let addr = start_test_server(":0", vec!["127.0.0.1".to_string()], None, 63402, false);

        let response = get(&addr, "/metrics").await;

        assert_eq!(response.status(), 200);
        assert_eq!(
            content_type(&response),
            "text/plain; version=2.0.0; charset=utf-8"
        );

        let body = body_of(response).await;
        // A host without an interface name is auto-detected and the
        // instance label keeps the bare host. No switch listens on
        // 127.0.0.1, so the instance must be reported as down.
        assert!(body.contains("prosafe_build_info{"));
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1",switch=""} 0"#));
        assert!(body.ends_with("# EOF\n"));
    }

    #[tokio::test]
    async fn test_metrics_with_multiple_static_targets() {
        let addr = start_test_server(
            ":0",
            vec![
                "127.0.0.1:lo2".to_string(),
                "127.0.0.1:lo3".to_string(),
            ],
            None,
            63403,
            false,
        );

        let response = get(&addr, "/metrics").await;

        assert_eq!(response.status(), 200);
        let body = body_of(response).await;
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1:lo2",switch=""} 0"#));
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1:lo3",switch=""} 0"#));
        assert!(body.ends_with("# EOF\n"));
    }

    #[tokio::test]
    async fn test_probe_is_disabled_by_default_with_static_targets() {
        let addr = start_test_server(":0", vec!["127.0.0.1:lo2".to_string()], None, 63404, false);

        let response = get(&addr, "/probe?target=127.0.0.1:lo2").await;
        assert_eq!(response.status(), 404);

        // The landing page does not offer the probe form.
        let response = get(&addr, "/").await;
        assert_eq!(response.status(), 200);
        let body = body_of(response).await;
        assert!(!body.contains(r#"<form action="/probe">"#));

        // /metrics still serves the static target.
        let response = get(&addr, "/metrics").await;
        assert_eq!(response.status(), 200);
        let body = body_of(response).await;
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1:lo2",switch=""} 0"#));
    }

    #[tokio::test]
    async fn test_metrics_with_named_target_reports_names_and_expected_speed() {
        // lo exists ( but has no switch behind it ), so the probe finishes
        // quickly and reports the instance as down.
        let mut ports = std::collections::BTreeMap::new();
        ports.insert(
            1u8,
            crate::config::PortConfig {
                name: Some("uplink".to_string()),
                expected_speed_mbps: Some(10000.0),
                expected_duplex: Some(Duplex::Full),
                expected_pvid: Some(1),
                expected_untagged_vlans: vec![1],
                expected_tagged_vlans: vec![100, 200],
                uplink: None,
                allow_down: false,
                unused: false,
            },
        );
        ports.insert(
            2u8,
            crate::config::PortConfig {
                name: Some("rack".to_string()),
                expected_speed_mbps: None,
                expected_duplex: Some(Duplex::Half),
                expected_pvid: None,
                expected_untagged_vlans: Vec::new(),
                expected_tagged_vlans: Vec::new(),
                uplink: None,
                allow_down: true,
                unused: true,
            },
        );
        let targets = vec![Target {
            address: "127.0.0.1:lo".to_string(),
            name: Some("test-switch".to_string()),
            ports,
        }];

        let addr =
            start_test_server_with_targets(":0", targets, None, 63410, false, Duration::from_secs(900));

        let response = get(&addr, "/metrics").await;

        assert_eq!(response.status(), 200);
        let body = body_of(response).await;
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1:lo",switch="test-switch"} 0"#));
        // The expected link speed is config, not observation: it is
        // reported even though the switch is unreachable. Only the port
        // with a configured speed gets a sample.
        assert!(body.contains(r#"prosafe_expected_link_speed{instance="127.0.0.1:lo",port="1",port_name="uplink",switch="test-switch"} 10000"#));
        assert!(!body.contains(r#"prosafe_expected_link_speed{instance="127.0.0.1:lo",port="2""#));
        assert!(body.contains(r#"prosafe_expected_link_duplex{instance="127.0.0.1:lo",port="1",port_name="uplink",switch="test-switch"} 1"#));
        assert!(body.contains(r#"prosafe_expected_link_duplex{instance="127.0.0.1:lo",port="2",port_name="rack",switch="test-switch"} 0"#));
        // The allow_down flag is config, not observation: it is reported
        // ( with value 1 ) for the marked port only.
        assert!(body.contains(r#"prosafe_port_allow_down{instance="127.0.0.1:lo",port="2",port_name="rack",switch="test-switch"} 1"#));
        assert!(!body.contains(r#"prosafe_port_allow_down{instance="127.0.0.1:lo",port="1""#));
        // The expected PVID and the expected VLAN membership are config,
        // not observation: one sample per configured ( port, vlan ) pair.
        assert!(body.contains(r#"prosafe_expected_port_pvid{instance="127.0.0.1:lo",port="1",port_name="uplink",switch="test-switch"} 1"#));
        assert!(!body.contains(r#"prosafe_expected_port_pvid{instance="127.0.0.1:lo",port="2""#));
        assert!(body.contains(r#"prosafe_expected_port_vlan_untagged{instance="127.0.0.1:lo",port="1",port_name="uplink",switch="test-switch",vlan="1"} 1"#));
        assert!(body.contains(r#"prosafe_expected_port_vlan_tagged{instance="127.0.0.1:lo",port="1",port_name="uplink",switch="test-switch",vlan="100"} 1"#));
        assert!(body.contains(r#"prosafe_expected_port_vlan_tagged{instance="127.0.0.1:lo",port="1",port_name="uplink",switch="test-switch",vlan="200"} 1"#));
        assert!(body.contains(r#"prosafe_port_unused{instance="127.0.0.1:lo",port="2",port_name="rack",switch="test-switch"} 1"#));
        assert!(!body.contains(r#"prosafe_port_unused{instance="127.0.0.1:lo",port="1""#));
        assert!(body.ends_with("# EOF\n"));
    }

    #[tokio::test]
    async fn test_probe_resolves_name_of_configured_target() {
        let mut ports = std::collections::BTreeMap::new();
        ports.insert(
            1u8,
            crate::config::PortConfig {
                name: Some("uplink".to_string()),
                expected_speed_mbps: Some(1000.0),
                expected_duplex: Some(Duplex::Full),
                expected_pvid: None,
                expected_untagged_vlans: Vec::new(),
                expected_tagged_vlans: Vec::new(),
                uplink: None,
                allow_down: false,
                unused: false,
            },
        );
        let targets = vec![Target {
            address: "127.0.0.1:lo2".to_string(),
            name: Some("named".to_string()),
            ports,
        }];

        let addr =
            start_test_server_with_targets(":0", targets, Some(true), 63411, false, Duration::from_secs(900));

        let response = get(&addr, "/probe?target=127.0.0.1:lo2").await;

        assert_eq!(response.status(), 200);
        let body = body_of(response).await;
        assert!(body.contains(r#"prosafe_up{switch="named"} 0"#));
        assert!(body.contains(r#"prosafe_expected_link_speed{port="1",port_name="uplink",switch="named"} 1000"#));
        assert!(body.contains(r#"prosafe_expected_link_duplex{port="1",port_name="uplink",switch="named"} 1"#));
        assert!(body.ends_with("# EOF\n"));
    }

    #[tokio::test]
    async fn test_probe_can_be_reenabled_with_static_targets() {
        let addr =
            start_test_server(":0", vec!["127.0.0.1:lo2".to_string()], Some(true), 63405, false);

        let response = get(&addr, "/probe?target=127.0.0.1:lo2").await;

        assert_eq!(response.status(), 200);
        let body = body_of(response).await;
        assert!(body.contains("prosafe_up"));
        assert!(body.ends_with("# EOF\n"));
    }

    #[tokio::test]
    async fn test_probe_enabled_by_default_without_static_targets() {
        let addr = start_test_server(":0", vec![], None, 63406, false);

        let response = get(&addr, "/probe?target=127.0.0.1:lo2").await;
        assert_eq!(response.status(), 200);
    }

    #[tokio::test]
    async fn test_root_with_static_targets_serves_the_map_page() {
        let addr = start_test_server(":0", vec!["127.0.0.1:lo2".to_string()], None, 63421, false);

        let response = get(&addr, "/").await;
        assert_eq!(response.status(), 200);
        assert_eq!(content_type(&response), "text/html; charset=utf-8");
        assert_eq!(response.headers().get("Cache-Control").unwrap(), "no-store");

        let body = body_of(response).await;
        // The port map of the ( down ) static target as a switch
        // section, with the DOWN badge, the page header ( probe
        // timestamp, navigation links ) and no forms.
        assert!(body.contains(r#"<section class="switch card down""#), "{}", body);
        assert!(body.contains("127.0.0.1:lo2"), "{}", body);
        assert!(body.contains(r#"<span class="badge down">DOWN</span>"#), "{}", body);
        assert!(body.contains(r#"<span id="probed-at">"#), "{}", body);
        assert!(body.contains(r#"<a href="/metrics">Metrics</a>"#), "{}", body);
        assert!(!body.contains("<form"), "{}", body);
    }

    #[tokio::test]
    async fn test_root_map_page_shows_the_link_states() {
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        // The map probe sends the single link speed request.
        let fake_switch = start_fake_vlan_switch(63422, 1, &requests).await;

        let addr = start_test_server(":0", vec!["127.0.0.1:lo".to_string()], None, 63422, false);

        let body = body_of(get(&addr, "/").await).await;
        // The ( up ) switch with a 1G full-duplex port 1: the switch
        // section carries the name and the address, the port cell is
        // colored by its link state, the chips summarize the states.
        assert!(body.contains(">unnamed switch</a>"), "{}", body);
        assert!(body.contains(r#"<code class="switch-addr">127.0.0.1:lo</code>"#), "{}", body);
        assert!(body.contains(r#"<div class="port st-1g" title=""#), "{}", body);
        assert!(body.contains(r#"<span class="port-state">1G/f</span>"#), "{}", body);
        assert!(body.contains("1/1 ports up"), "{}", body);
        assert_eq!(requests.load(Ordering::SeqCst), 1);

        // Wait for the fake switch to stop ( and release the UDP port ).
        let _ = fake_switch.await;
    }

    #[tokio::test]
    async fn test_root_maps_the_targets_of_the_query() {
        let addr = start_test_server(
            ":0",
            vec!["10.9.9.1:lo2".to_string()],
            None,
            63423,
            false,
        );

        // ?target= ( comma-separated, like --target ) maps the given
        // target(s) instead of the static targets.
        let body = body_of(get(&addr, "/?target=127.0.0.1:lo2,127.0.0.1:lo3").await).await;
        assert!(body.contains("127.0.0.1:lo2"), "{}", body);
        assert!(body.contains("127.0.0.1:lo3"), "{}", body);
        assert!(!body.contains("10.9.9.1"), "{}", body);
        // The Refresh link keeps the ?target= of the current page.
        assert!(
            body.contains(r#"<a href="/?target=127.0.0.1:lo2,127.0.0.1:lo3">Refresh</a>"#),
            "{}",
            body
        );
    }

    #[tokio::test]
    async fn test_root_without_targets_serves_the_landing_page() {
        let addr = start_test_server(":0", vec![], None, 63424, false);

        let body = body_of(get(&addr, "/").await).await;
        // No static target and no ?target=: the landing page ( no map
        // section, no forms ).
        assert!(body.contains("No static targets"), "{}", body);
        assert!(!body.contains("<section class=\"switch"), "{}", body);
        assert!(!body.contains("<form"), "{}", body);
    }

    #[tokio::test]
    async fn test_root_map_page_embeds_the_mermaid_topology() {
        let mut ports = std::collections::BTreeMap::new();
        ports.insert(
            1u8,
            crate::config::PortConfig {
                name: Some("uplink".to_string()),
                expected_speed_mbps: None,
                expected_duplex: None,
                expected_pvid: None,
                expected_untagged_vlans: Vec::new(),
                expected_tagged_vlans: Vec::new(),
                uplink: Some(crate::config::Uplink::External {
                    device: "router".to_string(),
                }),
                allow_down: false,
                unused: false,
            },
        );
        let targets = vec![Target {
            address: "127.0.0.1:lo2".to_string(),
            name: Some("a".to_string()),
            ports,
        }];
        let addr = start_test_server_with_targets(
            ":0",
            targets,
            None,
            63425,
            false,
            Duration::from_secs(900),
        );

        // The page embeds the mermaid source of the topology and
        // renders it client-side ( no topo selection in the UI ).
        let body = body_of(get(&addr, "/").await).await;
        assert!(
            body.contains("topology: 0 internal link(s), 1 external link(s)"),
            "{}",
            body
        );
        assert!(body.contains("graph LR"), "{}", body);
        assert!(body.contains("*router"), "{}", body);
        assert!(
            body.contains(
                r#"<pre id="topo-mermaid-src" class="code mermaid-src" data-target="topo-diagram">"#
            ),
            "{}",
            body
        );
        assert!(body.contains("https://mermaid.live/edit#base64:"), "{}", body);
        // ?topo= is no longer a web parameter: it is ignored.
        let body = body_of(get(&addr, "/?topo=list").await).await;
        assert!(body.contains("graph LR"), "{}", body);
    }

    #[tokio::test]
    async fn test_metrics_reports_vlan_stats_when_enabled() {
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();

        // A fake switch that answers the port statistics, the link status
        // and the VLAN requests ( engine mode, PVID, 802.1Q membership )
        // with matching sequence numbers. Four requests per scrape.
        let requests = Arc::new(AtomicUsize::new(0));
        let fake_switch = start_fake_vlan_switch(63412, 4, &requests).await;

        let addr = start_test_server(
            ":0",
            vec!["127.0.0.1:lo".to_string()],
            None,
            63412,
            true,
        );

        let response = get(&addr, "/metrics").await;

        assert_eq!(response.status(), 200);
        let body = body_of(response).await;
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1:lo",switch=""} 1"#));
        assert!(body.contains(r#"prosafe_link_speed{instance="127.0.0.1:lo",port="1",port_name="",switch=""} 1000"#));
        assert!(body.contains(r#"prosafe_link_duplex{instance="127.0.0.1:lo",port="1",port_name="",switch=""} 1"#));
        assert!(body.contains(r#"prosafe_vlan_engine{instance="127.0.0.1:lo",switch=""} 3"#));
        assert!(body.contains(r#"prosafe_port_pvid{instance="127.0.0.1:lo",port="1",port_name="",switch=""} 1"#));
        assert!(body.contains(r#"prosafe_port_vlan_untagged{instance="127.0.0.1:lo",port="1",port_name="",switch="",vlan="1"} 1"#));
        assert!(body.contains(r#"prosafe_port_vlan_tagged{instance="127.0.0.1:lo",port="1",port_name="",switch="",vlan="100"} 1"#));
        // Port 1 is a tagged ( not untagged ) member of VLAN 100.
        assert!(!body.contains(r#"prosafe_port_vlan_untagged{instance="127.0.0.1:lo",port="1",port_name="",switch="",vlan="100"}"#));
        // Port 1 is not a tagged member of VLAN 1.
        assert!(!body.contains(r#"prosafe_port_vlan_tagged{instance="127.0.0.1:lo",port="1",port_name="",switch="",vlan="1"}"#));
        assert!(body.ends_with("# EOF\n"));

        // Wait for the fake switch to stop ( and release the UDP port ).
        let _ = fake_switch.await;
    }

    #[tokio::test]
    async fn test_vlan_stats_are_cached_between_scrapes() {
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        // 4 ( first scrape ) + 2 ( cached second scrape ) = 6 responses.
        let fake_switch = start_fake_vlan_switch(63416, 6, &requests).await;

        let addr = start_test_server_with_targets(
            ":0",
            vec![Target::from_address("127.0.9.1:lo")],
            None,
            63416,
            true,
            Duration::from_secs(900),
        );

        // First scrape: the full probe ( port statistics + link speed +
        // the two VLAN requests ).
        let body = body_of(get(&addr, "/metrics").await).await;
        assert!(body.contains(r#"prosafe_up{instance="127.0.9.1:lo",switch=""} 1"#));
        assert!(body.contains(r#"prosafe_vlan_engine{instance="127.0.9.1:lo",switch=""} 3"#));
        assert!(body.contains(r#"prosafe_port_pvid{instance="127.0.9.1:lo",port="1",port_name="",switch=""} 1"#));
        assert!(body.contains(r#"prosafe_port_vlan_tagged{instance="127.0.9.1:lo",port="1",port_name="",switch="",vlan="100"} 1"#));
        assert_eq!(requests.load(Ordering::SeqCst), 4);

        // Second scrape: the cached VLAN data is used; only the port
        // statistics and the link speed are re-probed.
        let body = body_of(get(&addr, "/metrics").await).await;
        assert!(body.contains(r#"prosafe_vlan_engine{instance="127.0.9.1:lo",switch=""} 3"#));
        assert!(body.contains(r#"prosafe_port_pvid{instance="127.0.9.1:lo",port="1",port_name="",switch=""} 1"#));
        assert!(body.contains(r#"prosafe_port_vlan_tagged{instance="127.0.9.1:lo",port="1",port_name="",switch="",vlan="100"} 1"#));
        assert_eq!(requests.load(Ordering::SeqCst), 6);

        // Wait for the fake switch to stop ( and release the UDP port ).
        let _ = fake_switch.await;
    }

    #[tokio::test]
    async fn test_vlan_stats_are_reprobed_after_the_ttl() {
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        // 4 ( first scrape ) + 4 ( re-probed second scrape ) = 8.
        let fake_switch = start_fake_vlan_switch(63417, 8, &requests).await;

        let addr = start_test_server_with_targets(
            ":0",
            vec![Target::from_address("127.0.9.2:lo")],
            None,
            63417,
            true,
            Duration::from_millis(300),
        );

        let _ = body_of(get(&addr, "/metrics").await).await;
        assert_eq!(requests.load(Ordering::SeqCst), 4);

        tokio::time::sleep(Duration::from_millis(400)).await;

        // The cache entry is stale: the VLAN data is probed again.
        let body = body_of(get(&addr, "/metrics").await).await;
        assert!(body.contains(r#"prosafe_vlan_engine{instance="127.0.9.2:lo",switch=""} 3"#));
        assert_eq!(requests.load(Ordering::SeqCst), 8);

        // Wait for the fake switch to stop ( and release the UDP port ).
        let _ = fake_switch.await;
    }

    #[tokio::test]
    async fn test_missing_reply_is_retried() {
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();

        // A fake switch that drops the first port statistics request and
        // answers the retransmission.
        let listener = tokio::net::UdpSocket::bind("127.0.0.1:63322").await.unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            let mut seen = 0;
            while seen < 2 {
                let (_len, addr) = match listener.recv_from(&mut buf).await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                // Answer only the exporter under test; ignore requests of
                // other ( concurrently running ) tests.
                if addr.port() != 63418 {
                    continue;
                }
                let seq = u16::from_be_bytes([buf[22], buf[23]]);
                seen += 1;
                if seen == 1 {
                    continue; // drop the first request
                }
                let mut stats_body = vec![1u8]; // port 1
                stats_body.extend_from_slice(&1u64.to_be_bytes());
                stats_body.extend_from_slice(&2u64.to_be_bytes());
                stats_body.extend_from_slice(&[0u8; 24]); // 3 undocumented counters
                stats_body.extend_from_slice(&3u64.to_be_bytes());
                let resp = nsdp_response(seq, &[(0x1000, &stats_body)]);
                listener.send_to(&resp, addr).await.unwrap();
            }
        });

        let addr = start_test_server(
            ":0",
            vec!["127.0.0.1:lo".to_string()],
            None,
            63418,
            false,
        );

        let response = get(&addr, "/metrics").await;
        let body = body_of(response).await;
        // The retransmission was answered: the switch counts as up.
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1:lo",switch=""} 1"#));
        assert!(body.contains(r#"prosafe_receive_bytes_total{instance="127.0.0.1:lo",port="1",port_name="",switch=""} 1"#));
    }

    #[tokio::test]
    async fn test_probe_ignores_response_with_wrong_seq() {
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();

        // A fake switch that answers every NSDP request twice: first with a
        // response carrying a foreign sequence number ( e.g. retransmissions
        // of a previously probed switch ), then with the matching one. The
        // exporter must skip the foreign reply and accept the matching one.
        let listener = tokio::net::UdpSocket::bind("127.0.0.1:63322").await.unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            let mut answered = 0;
            while answered < 2 {
                let (len, addr) = match listener.recv_from(&mut buf).await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                // Answer only the exporter under test; ignore requests of
                // other ( concurrently running ) tests.
                if addr.port() != 63407 {
                    continue;
                }
                let seq = u16::from_be_bytes([buf[22], buf[23]]);
                assert_eq!(len, 40);
                for reply_seq in [0xbeefu16, seq] {
                    let mut resp = vec![0u8; 89];
                    resp[0..2].copy_from_slice(&[0x01, 0x02]);
                    resp[22..24].copy_from_slice(&reply_seq.to_be_bytes());
                    resp[24..28].copy_from_slice(b"NSDP");
                    resp[32..34].copy_from_slice(&0x1000u16.to_be_bytes());
                    resp[34..36].copy_from_slice(&49u16.to_be_bytes()); // 1 + 6 * u64
                    resp[36] = 1; // port 1
                    resp[37..45].copy_from_slice(&1u64.to_be_bytes());
                    resp[45..53].copy_from_slice(&2u64.to_be_bytes());
                    resp[77..85].copy_from_slice(&3u64.to_be_bytes());
                    resp[85..87].copy_from_slice(&0xffffu16.to_be_bytes());
                    listener.send_to(&resp, addr).await.unwrap();
                }
                answered += 1;
            }
        });

        let addr = start_test_server(":0", vec!["127.0.0.1:lo".to_string()], None, 63407, false);

        let response = get(&addr, "/metrics").await;

        assert_eq!(response.status(), 200);
        let body = body_of(response).await;
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1:lo",switch=""} 1"#));
        assert!(body.contains(r#"prosafe_receive_bytes_total{instance="127.0.0.1:lo",port="1",port_name="",switch=""} 1"#));
        assert!(body.contains(r#"prosafe_transmit_bytes_total{instance="127.0.0.1:lo",port="1",port_name="",switch=""} 2"#));
        assert!(body.contains(r#"prosafe_error_packets_total{instance="127.0.0.1:lo",port="1",port_name="",switch=""} 3"#));
        // The fake switch answers the link status request with port
        // statistics data: the tag does not match, so no link speed and
        // ( VLAN probing being off ) no VLAN metrics are reported.
        assert!(!body.contains("prosafe_link_speed"));
        assert!(!body.contains("prosafe_link_duplex"));
        assert!(!body.contains("prosafe_port_vlan"));
        assert!(!body.contains("prosafe_port_pvid"));
        assert!(!body.contains("prosafe_vlan_engine"));
    }

    #[tokio::test]
    async fn test_healthz() {
        let addr = start_test_server(":0", vec![], None, 63321, false);

        let response = get(&addr, "/healthz").await;

        assert_eq!(response.status(), 200);
        assert_eq!(content_type(&response), "text/plain; charset=utf-8");
        assert_eq!(body_of(response).await, "OK");
    }

    #[tokio::test]
    async fn test_non_get_request_is_rejected() {
        let addr = start_test_server(":0", vec!["127.0.0.1:lo2".to_string()], None, 63408, false);

        let response = get_with_method(&addr, "/metrics", "POST").await;

        assert_eq!(response.status(), 405);
        assert_eq!(response.headers().get("Allow").unwrap(), "GET, HEAD");
    }

    #[tokio::test]
    async fn test_metrics_contains_process_and_duration_metrics() {
        // lo2 does not exist, so the probe fails fast ( no 1s timeouts ).
        let addr = start_test_server(":0", vec!["192.0.2.1:lo2".to_string()], None, 63409, false);

        let response = get(&addr, "/metrics").await;

        assert_eq!(response.status(), 200);
        assert_eq!(response.headers().get("Cache-Control").unwrap(), "no-store");

        let body = body_of(response).await;
        assert!(body.contains("# TYPE process_start_time_seconds gauge"));
        assert!(body.contains("process_start_time_seconds "));
        assert!(body.contains("# TYPE prosafe_probe_duration_seconds gauge"));
        assert!(body.contains(r#"prosafe_probe_duration_seconds{instance="192.0.2.1:lo2",switch=""}"#));
        assert!(body.ends_with("# EOF\n"));
    }

    #[test]
    fn test_process_metrics_on_linux() {
        let metrics = process_metrics();

        assert!(metrics.contains("# TYPE process_start_time_seconds gauge"));
        assert!(metrics.contains("process_start_time_seconds "));
        if std::path::Path::new("/proc/self/stat").exists() {
            assert!(metrics.contains("process_cpu_seconds_total "));
            assert!(metrics.contains("process_open_fds "));
            assert!(metrics.contains("process_max_fds "));
            assert!(metrics.contains("process_virtual_memory_bytes "));
            assert!(metrics.contains("process_resident_memory_bytes "));
        }
    }
}
