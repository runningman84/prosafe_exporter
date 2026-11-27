//! The web server of the exporter: the HTTP endpoints
//!
//! - `/` — the port map of the targets ( probed fresh on every request,
//!   re-probed in the background by the page every 30 seconds );
//! - `/metrics` — the Prometheus metrics ( the probe of all targets );
//! - `/probe` — the probe of the targets given in the query ( optional,
//!   disabled by default with static targets );
//! - `/healthz` — liveness.
//!
//! The HTML of the pages is in `page` ( the shared head and foot of the
//! pages, the landing page ) and `map_page` ( the HTML of the port map
//! itself ). The Prometheus probe of the targets is in `crate::output::prometheus`.

pub mod map_page;
pub mod page;
pub mod query;

use crate::config::{Target, dedupe_targets};
use crate::core::ProbeContext;
use crate::core::map::probe_targets;
use crate::output::prometheus::probe;
use crate::output::web::map_page::render_web;
use crate::output::web::page::{
    healthz_response, landing_page_response, map_page_response, probe_disabled_response,
};
use anyhow::{Error as AnyhowError, Result, anyhow};
use http_body_util::Full;
use hyper::Uri;
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use log::{error, info, warn};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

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
    /// `ctx` is the shared probe state of the process ( the talk back
    /// port, the interface caches, the configured default interface; see
    /// ProbeContext ); it is shared with the one-shot map and the startup
    /// check, so that the interfaces detected at startup are cached for
    /// the subsequent probes.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        listen_address: &str,
        targets: Vec<Target>,
        enable_probe: Option<bool>,
        probe_vlan: bool,
        probe_timeout: Duration,
        vlan_ttl: Duration,
        vlan_names: BTreeMap<u16, String>,
        ctx: Arc<ProbeContext>,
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
        let enable_probe = enable_probe.unwrap_or(targets.is_empty());

        info!("Starting HTTP listener on: {}", addr);
        info!("Static targets: {:?}", targets);
        info!("Probe endpoint enabled: {}", enable_probe);
        info!(
            "Listening for NSDP replies on UDP port: {}",
            ctx.nsdp_listen_port()
        );
        info!(
            "VLAN probe: {}",
            if probe_vlan { "enabled" } else { "disabled" }
        );
        info!("Probe timeout: {:.3}s", probe_timeout.as_secs_f64());
        info!("VLAN cache TTL: {:.3}s", vlan_ttl.as_secs_f64());

        let (tx, rx) = std::sync::mpsc::channel::<Result<SocketAddr, String>>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();

        std::thread::Builder::new()
            .name("prosafe_exporter".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(e) => {
                        let _ = tx.send(Err(format!("failed to create runtime: {}", e)));
                        return;
                    }
                };
                // The async move block would capture `ctx` by move ( and
                // drop the shared HTTP runtime it carries from within the
                // async context on shutdown, which panics ), so the future
                // gets its own handle and the owned `ctx` is dropped by the
                // closure, after the runtime has shut down.
                let serve_ctx = Arc::clone(&ctx);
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
                        probe_vlan,
                        probe_timeout,
                        vlan_ttl,
                        vlan_names,
                        serve_ctx,
                    )
                    .await;
                    Ok(())
                });
                if let Err(e) = result {
                    error!("Server error: {}", e);
                }
                // The owned `ctx` ( and with it the shared HTTP runtime it
                // carries ) is dropped here, on the server thread after the
                // runtime has shut down: dropping a runtime from within an
                // async context would panic.
                // Tell the main thread that the server has shut down.
                let _ = done_tx.send(());
            })?;

        let bound = rx
            .recv()
            .map_err(|e| anyhow!("server thread stopped: {}", e))?
            .map_err(anyhow::Error::msg)?;

        Ok((bound, done_rx))
    }

    #[allow(clippy::too_many_arguments)]
    async fn serve(
        listener: TcpListener,
        targets: Vec<Target>,
        enable_probe: bool,
        probe_vlan: bool,
        probe_timeout: Duration,
        vlan_ttl: Duration,
        vlan_names: BTreeMap<u16, String>,
        ctx: Arc<ProbeContext>,
    ) {
        let mutex = Arc::new(Mutex::new(()));
        let active = Arc::new(AtomicUsize::new(0));

        let spawn_connection = |stream: tokio::net::TcpStream| {
            active.fetch_add(1, Ordering::SeqCst);
            let guard = ConnGuard(Arc::clone(&active));
            let stream = TokioIo::new(stream);
            let targets = targets.clone();
            let vlan_names = vlan_names.clone();
            let mutex = Arc::clone(&mutex);
            let ctx = Arc::clone(&ctx);

            tokio::spawn(async move {
                let service = service_fn(move |req| {
                    handle_request(
                        req,
                        targets.clone(),
                        vlan_names.clone(),
                        enable_probe,
                        probe_vlan,
                        probe_timeout,
                        vlan_ttl,
                        mutex.clone(),
                        ctx.clone(),
                    )
                });
                if let Err(e) = http1::Builder::new()
                    .serve_connection(stream, service)
                    .await
                {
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

#[allow(clippy::too_many_arguments)]
async fn handle_request(
    req: Request<Incoming>,
    targets: Vec<Target>,
    vlan_names: BTreeMap<u16, String>,
    enable_probe: bool,
    probe_vlan: bool,
    probe_timeout: Duration,
    vlan_ttl: Duration,
    mutex: Arc<Mutex<()>>,
    ctx: Arc<ProbeContext>,
) -> Result<Response<Full<Bytes>>, AnyhowError> {
    // Only GET ( and HEAD ) are meaningful for this exporter.
    if *req.method() != hyper::Method::GET && *req.method() != hyper::Method::HEAD {
        return Ok(Response::builder()
            .status(405)
            .header("Allow", "GET, HEAD")
            .header("Content-Type", "text/plain; charset=utf-8")
            .body(Full::new(Bytes::from("method not allowed; use GET\n")))
            .expect("static 405 response is always valid"));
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
                probe_timeout,
                vlan_ttl,
                vlan_names,
                &ctx,
            )
        })
        .await
        .map_err(|e| anyhow!("probe task failed: {}", e))?,
        Plan::Map { targets, self_url } => {
            let response = tokio::task::spawn_blocking(move || {
                map_probe(
                    &targets,
                    vlan_names,
                    self_url,
                    probe_vlan,
                    mutex,
                    &ctx,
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
        .and_then(|query| query::get(query, "target").filter(|v| !v.is_empty()))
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
        .flat_map(|query| query::get_all(query, "target"))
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
/// probes ( see probe_target ) by the caller. The VLAN configuration
/// ( the VLAN table and the VLAN topology section of the page ) is only
/// probed when `probe_vlan` is enabled ( --probe.vlan, on by default ):
/// with the probe disabled, no VLAN query is sent to the switches and
/// the page carries no VLAN output.
fn map_probe(
    targets: &[Target],
    vlan_names: BTreeMap<u16, String>,
    self_url: String,
    probe_vlan: bool,
    mutex: Arc<Mutex<()>>,
    ctx: &ProbeContext,
    probe_timeout: Duration,
) -> Response<Full<Bytes>> {
    let _guard = mutex.lock();
    let maps = probe_targets(targets, ctx, probe_timeout, probe_vlan);
    let body = render_web(&maps, &vlan_names);
    map_page_response(&body, maps.len(), &self_url)
}
#[cfg(test)]
mod dump_page {
    use crate::config::Uplink;
    use crate::core::map::{PortMap, SwitchMap};
    use crate::core::stats::{Duplex, Link, VlanMembership, VlanPvid, VlanStats};
    use crate::output::web::map_page::render_web;
    use crate::output::web::page::map_page_response;
    use http_body_util::BodyExt;
    use std::collections::BTreeMap;

    fn pmap(
        port: u8,
        name: &str,
        uplink: Option<Uplink>,
        link: Option<Link>,
        dup: Option<Duplex>,
    ) -> PortMap {
        PortMap {
            port,
            link,
            duplex: dup,
            name: Some(name.to_string()),
            expected_speed_mbps: None,
            expected_duplex: None,
            expected_pvid: None,
            expected_untagged_vlans: vec![],
            expected_tagged_vlans: vec![],
            uplink,
            allow_down: false,
            unused: false,
        }
    }

    fn vstats(pvids: &[(u8, u16)], members: &[(u16, Vec<u8>, Vec<u8>)]) -> VlanStats {
        VlanStats {
            engine: Some(4),
            pvids: pvids
                .iter()
                .map(|(port_no, pvid)| VlanPvid {
                    port_no: *port_no,
                    pvid: *pvid,
                })
                .collect(),
            memberships: members
                .iter()
                .map(|(vlan, member_ports, tagged_ports)| VlanMembership {
                    vlan: *vlan,
                    member_ports: member_ports.clone(),
                    tagged_ports: tagged_ports.clone(),
                })
                .collect(),
        }
    }

    #[tokio::test]
    async fn dump_page_html() {
        let sw1 = SwitchMap {
            name: Some("switch-1".to_string()),
            address: "192.168.88.11".to_string(),
            up: true,
            error: None,
            ports: vec![
                pmap(
                    1,
                    "PC Philipp",
                    None,
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                ),
                pmap(
                    2,
                    "Notebook Philipp",
                    None,
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                ),
                pmap(
                    11,
                    "Cubi1",
                    None,
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                ),
                pmap(
                    14,
                    "Uplink Switch 3",
                    Some(Uplink::Internal {
                        switch: "switch-3".to_string(),
                        port: 8,
                    }),
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                ),
                pmap(
                    15,
                    "Uplink Switch 2",
                    Some(Uplink::Internal {
                        switch: "switch-2".to_string(),
                        port: 8,
                    }),
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                ),
                pmap(
                    16,
                    "Uplink Router",
                    Some(Uplink::External {
                        device: "router".to_string(),
                    }),
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                ),
            ],
            vlan: Some(vstats(
                &[(1, 1), (2, 1), (11, 200), (14, 1), (15, 1), (16, 1)],
                &[
                    (1, vec![1, 14, 15, 16], Vec::new()),
                    (100, vec![2, 14, 15, 16], vec![2, 14, 15, 16]),
                    (200, vec![11], vec![]),
                ],
            )),
            vlan_error: None,
        };
        let sw2 = SwitchMap {
            name: Some("switch-2".to_string()),
            address: "192.168.88.12".to_string(),
            up: true,
            error: None,
            ports: vec![
                pmap(
                    1,
                    "WLAN AP 1",
                    Some(Uplink::External {
                        device: "WLAN AP 1".to_string(),
                    }),
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                ),
                pmap(
                    2,
                    "WLAN AP 2",
                    Some(Uplink::External {
                        device: "WLAN AP 2".to_string(),
                    }),
                    Some(Link::None),
                    None,
                ),
                pmap(
                    8,
                    "Uplink Switch 1",
                    Some(Uplink::Internal {
                        switch: "switch-1".to_string(),
                        port: 15,
                    }),
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                ),
            ],
            vlan: Some(vstats(
                &[(8, 1)],
                &[(1, vec![8], Vec::new()), (100, vec![8], vec![8])],
            )),
            vlan_error: None,
        };
        let sw3 = SwitchMap {
            name: Some("switch-3".to_string()),
            address: "192.168.88.13".to_string(),
            up: true,
            error: None,
            ports: vec![
                pmap(
                    7,
                    "IP Phone",
                    None,
                    Some(Link::Speed100Mbps),
                    Some(Duplex::Full),
                ),
                pmap(
                    8,
                    "Uplink Switch 1",
                    Some(Uplink::Internal {
                        switch: "switch-1".to_string(),
                        port: 14,
                    }),
                    Some(Link::Speed1Gbps),
                    Some(Duplex::Full),
                ),
            ],
            vlan: Some(vstats(
                &[(7, 200), (8, 1)],
                &[
                    (1, vec![8], Vec::new()),
                    (100, vec![8], vec![8]),
                    (200, vec![7], vec![]),
                ],
            )),
            vlan_error: None,
        };
        let maps = vec![sw1, sw2, sw3];
        let body = render_web(&maps, &BTreeMap::new());
        let response = map_page_response(&body, maps.len(), "/");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        std::fs::write("/tmp/page.html", bytes).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Duplex;
    use crate::output::prometheus::{drop_cached_vlan, render_metrics_response};
    use prometheus::{GaugeVec, Opts, Registry};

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

    /// The fake switch helpers ( the NSDP response builder, the lock
    /// that serializes the tests that run a fake switch on UDP port
    /// 63322 ) are shared with the other test modules.
    use crate::core::testutil::{FAKE_SWITCH_LOCK, nsdp_response};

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
        let ctx = Arc::new(ProbeContext::new(nsdp_listen_port));
        let (addr, _done) = Exporter::start(
            listen,
            targets,
            enable_probe,
            probe_vlan,
            Duration::from_secs(1),
            vlan_ttl,
            BTreeMap::new(),
            ctx,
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
        assert!(
            body.contains(r#"<a href="/metrics">Metrics</a>"#),
            "{}",
            body
        );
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
            vec!["127.0.0.1:lo2".to_string(), "127.0.0.1:lo3".to_string()],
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

    // The fake switch must stay bound ( and answering ) while the request
    // is in flight, so the test lock is held across the await points.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn test_metrics_with_named_target_reports_names_and_expected_speed() {
        // Serialized with the fake switch tests, and with the VLAN cache
        // cleared, so that the pvid label of the unreachable switch stays
        // empty ( the cache of a parallel test would serve a PVID ).
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();
        drop_cached_vlan("127.0.0.1:lo");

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

        let addr = start_test_server_with_targets(
            ":0",
            targets,
            None,
            63410,
            false,
            Duration::from_secs(900),
        );

        let response = get(&addr, "/metrics").await;

        assert_eq!(response.status(), 200);
        let body = body_of(response).await;
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1:lo",switch="test-switch"} 0"#));
        // The expected link speed is config, not observation: it is
        // reported even though the switch is unreachable. Only the port
        // with a configured speed gets a sample.
        // The switch is unreachable, so the pvid label is empty ( the
        // PVID label comes from the switch, not from the config file ).
        assert!(body.contains(r#"prosafe_expected_link_speed{instance="127.0.0.1:lo",port="1",port_name="uplink",pvid="",switch="test-switch"} 10000"#));
        assert!(!body.contains(r#"prosafe_expected_link_speed{instance="127.0.0.1:lo",port="2""#));
        assert!(body.contains(r#"prosafe_expected_link_duplex{instance="127.0.0.1:lo",port="1",port_name="uplink",pvid="",switch="test-switch"} 1"#));
        assert!(body.contains(r#"prosafe_expected_link_duplex{instance="127.0.0.1:lo",port="2",port_name="rack",pvid="",switch="test-switch"} 0"#));
        // The allow_down flag is config, not observation: it is reported
        // ( with value 1 ) for the marked port only.
        assert!(body.contains(r#"prosafe_port_allow_down{instance="127.0.0.1:lo",port="2",port_name="rack",pvid="",switch="test-switch"} 1"#));
        assert!(!body.contains(r#"prosafe_port_allow_down{instance="127.0.0.1:lo",port="1""#));
        // The expected PVID and the expected VLAN membership are config,
        // not observation: one sample per configured ( port, vlan ) pair.
        assert!(body.contains(r#"prosafe_expected_port_pvid{instance="127.0.0.1:lo",port="1",port_name="uplink",pvid="",switch="test-switch"} 1"#));
        assert!(!body.contains(r#"prosafe_expected_port_pvid{instance="127.0.0.1:lo",port="2""#));
        assert!(body.contains(r#"prosafe_expected_port_vlan_untagged{instance="127.0.0.1:lo",port="1",port_name="uplink",pvid="",switch="test-switch",vlan="1"} 1"#));
        assert!(body.contains(r#"prosafe_expected_port_vlan_tagged{instance="127.0.0.1:lo",port="1",port_name="uplink",pvid="",switch="test-switch",vlan="100"} 1"#));
        assert!(body.contains(r#"prosafe_expected_port_vlan_tagged{instance="127.0.0.1:lo",port="1",port_name="uplink",pvid="",switch="test-switch",vlan="200"} 1"#));
        assert!(body.contains(r#"prosafe_port_unused{instance="127.0.0.1:lo",port="2",port_name="rack",pvid="",switch="test-switch"} 1"#));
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

        let addr = start_test_server_with_targets(
            ":0",
            targets,
            Some(true),
            63411,
            false,
            Duration::from_secs(900),
        );

        let response = get(&addr, "/probe?target=127.0.0.1:lo2").await;

        assert_eq!(response.status(), 200);
        let body = body_of(response).await;
        assert!(body.contains(r#"prosafe_up{switch="named"} 0"#));
        assert!(body.contains(
            r#"prosafe_expected_link_speed{port="1",port_name="uplink",pvid="",switch="named"} 1000"#
        ));
        assert!(body.contains(
            r#"prosafe_expected_link_duplex{port="1",port_name="uplink",pvid="",switch="named"} 1"#
        ));
        assert!(body.ends_with("# EOF\n"));
    }

    #[tokio::test]
    async fn test_probe_can_be_reenabled_with_static_targets() {
        let addr = start_test_server(
            ":0",
            vec!["127.0.0.1:lo2".to_string()],
            Some(true),
            63405,
            false,
        );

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
        assert!(
            body.contains(r#"<section class="switch card down""#),
            "{}",
            body
        );
        assert!(body.contains("127.0.0.1:lo2"), "{}", body);
        assert!(
            body.contains(r#"<span class="badge down">DOWN</span>"#),
            "{}",
            body
        );
        assert!(body.contains(r#"<span id="probed-at">"#), "{}", body);
        assert!(
            body.contains(r#"<a href="/metrics">Metrics</a>"#),
            "{}",
            body
        );
        assert!(!body.contains("<form"), "{}", body);
    }

    // The fake switch must stay bound ( and answering ) while the request
    // is in flight, so the test lock is held across the await points.
    #[allow(clippy::await_holding_lock)]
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
        assert!(
            body.contains(r#"<code class="switch-addr">127.0.0.1:lo</code>"#),
            "{}",
            body
        );
        assert!(
            body.contains(r#"<div class="port st-1g" title=""#),
            "{}",
            body
        );
        assert!(
            body.contains(r#"<span class="port-state">1G/f</span>"#),
            "{}",
            body
        );
        assert!(body.contains("1/1 ports up"), "{}", body);
        assert_eq!(requests.load(Ordering::SeqCst), 1);

        // Wait for the fake switch to stop ( and release the UDP port ).
        let _ = fake_switch.await;
    }

    // The fake switch must stay bound ( and answering ) while the request
    // is in flight, so the test lock is held across the await points.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn test_root_map_page_shows_the_vlan_table_when_enabled() {
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        // The map page probes the link state and the VLAN configuration
        // ( engine mode and PVIDs, then the membership ): three requests.
        let fake_switch = start_fake_vlan_switch(63427, 3, &requests).await;

        let addr = start_test_server(":0", vec!["127.0.0.1:lo".to_string()], None, 63427, true);

        let body = body_of(get(&addr, "/").await).await;
        assert!(
            body.contains(r#"<div class="port st-1g" title=""#),
            "{}",
            body
        );
        // The VLAN table of the switch ( engine 3: 802.1Q basic ): port 1
        // carries PVID 1, untagged VLAN 1 and tagged VLAN 100.
        assert!(body.contains("vlans ( engine:"), "{}", body);
        assert!(
            body.contains(r#"<tr><td>1</td><td></td><td>1</td><td>1</td><td>100</td></tr>"#),
            "{}",
            body
        );
        assert_eq!(requests.load(Ordering::SeqCst), 3);

        // Wait for the fake switch to stop ( and release the UDP port ).
        let _ = fake_switch.await;
    }

    // The fake switch must stay bound ( and answering ) while the request
    // is in flight, so the test lock is held across the await points.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn test_root_map_page_skips_the_vlan_probe_when_disabled() {
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        // The map page probes the link state only ( the VLAN probe is
        // disabled ): the fake switch answers exactly one request.
        let fake_switch = start_fake_vlan_switch(63428, 1, &requests).await;

        let addr = start_test_server(":0", vec!["127.0.0.1:lo".to_string()], None, 63428, false);

        let body = body_of(get(&addr, "/").await).await;
        assert!(
            body.contains(r#"<div class="port st-1g" title=""#),
            "{}",
            body
        );
        // No VLAN table, no VLAN topology section, no VLAN legend.
        assert!(!body.contains("vlans"), "{}", body);
        assert!(!body.contains("VLAN topology"), "{}", body);
        assert_eq!(requests.load(Ordering::SeqCst), 1);

        // Wait for the fake switch to stop ( and release the UDP port ).
        let _ = fake_switch.await;
    }

    #[tokio::test]
    async fn test_root_maps_the_targets_of_the_query() {
        let addr = start_test_server(":0", vec!["10.9.9.1:lo2".to_string()], None, 63423, false);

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

        // The page embeds the mermaid source of the link topology and
        // renders it client-side ( no topo selection in the UI ).
        let body = body_of(get(&addr, "/").await).await;
        assert!(
            body.contains("link topology: 0 internal link(s), 1 external link(s)"),
            "{}",
            body
        );
        assert!(body.contains("graph LR"), "{}", body);
        assert!(body.contains("*router"), "{}", body);
        assert!(
            body.contains(
                r#"<pre id="link-topo-mermaid-src" class="code mermaid-src" data-target="link-topo-diagram">"#
            ),
            "{}",
            body
        );
        assert!(
            body.contains("https://mermaid.live/edit#base64:"),
            "{}",
            body
        );
        // ?topo= is no longer a web parameter: it is ignored.
        let body = body_of(get(&addr, "/?topo=list").await).await;
        assert!(body.contains("graph LR"), "{}", body);
    }

    // The fake switch must stay bound ( and answering ) while the request
    // is in flight, so the test lock is held across the await points.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn test_metrics_reports_vlan_stats_when_enabled() {
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();

        // A fake switch that answers the port statistics, the link status
        // and the VLAN requests ( engine mode, PVID, 802.1Q membership )
        // with matching sequence numbers. Four requests per scrape.
        let requests = Arc::new(AtomicUsize::new(0));
        let fake_switch = start_fake_vlan_switch(63412, 4, &requests).await;

        let addr = start_test_server(":0", vec!["127.0.0.1:lo".to_string()], None, 63412, true);

        let response = get(&addr, "/metrics").await;

        assert_eq!(response.status(), 200);
        let body = body_of(response).await;
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1:lo",switch=""} 1"#));
        assert!(body.contains(
            r#"prosafe_link_speed{instance="127.0.0.1:lo",port="1",port_name="",pvid="1",switch=""} 1000"#
        ));
        assert!(body.contains(
            r#"prosafe_link_duplex{instance="127.0.0.1:lo",port="1",port_name="",pvid="1",switch=""} 1"#
        ));
        assert!(body.contains(r#"prosafe_vlan_engine{instance="127.0.0.1:lo",switch=""} 3"#));
        assert!(body.contains(
            r#"prosafe_port_pvid{instance="127.0.0.1:lo",port="1",port_name="",pvid="1",switch=""} 1"#
        ));
        assert!(body.contains(r#"prosafe_port_vlan_untagged{instance="127.0.0.1:lo",port="1",port_name="",pvid="1",switch="",vlan="1"} 1"#));
        assert!(body.contains(r#"prosafe_port_vlan_tagged{instance="127.0.0.1:lo",port="1",port_name="",pvid="1",switch="",vlan="100"} 1"#));
        // Port 1 is a tagged ( not untagged ) member of VLAN 100.
        assert!(!body.contains(r#"prosafe_port_vlan_untagged{instance="127.0.0.1:lo",port="1",port_name="",pvid="1",switch="",vlan="100"}"#));
        // Port 1 is not a tagged member of VLAN 1.
        assert!(!body.contains(r#"prosafe_port_vlan_tagged{instance="127.0.0.1:lo",port="1",port_name="",pvid="1",switch="",vlan="1"}"#));
        assert!(body.ends_with("# EOF\n"));

        // Wait for the fake switch to stop ( and release the UDP port ).
        let _ = fake_switch.await;
    }

    // The fake switch must stay bound ( and answering ) while the request
    // is in flight, so the test lock is held across the await points.
    #[allow(clippy::await_holding_lock)]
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
        assert!(body.contains(
            r#"prosafe_port_pvid{instance="127.0.9.1:lo",port="1",port_name="",pvid="1",switch=""} 1"#
        ));
        assert!(body.contains(r#"prosafe_port_vlan_tagged{instance="127.0.9.1:lo",port="1",port_name="",pvid="1",switch="",vlan="100"} 1"#));
        assert_eq!(requests.load(Ordering::SeqCst), 4);

        // Second scrape: the cached VLAN data is used; only the port
        // statistics and the link speed are re-probed.
        let body = body_of(get(&addr, "/metrics").await).await;
        assert!(body.contains(r#"prosafe_vlan_engine{instance="127.0.9.1:lo",switch=""} 3"#));
        assert!(body.contains(
            r#"prosafe_port_pvid{instance="127.0.9.1:lo",port="1",port_name="",pvid="1",switch=""} 1"#
        ));
        assert!(body.contains(r#"prosafe_port_vlan_tagged{instance="127.0.9.1:lo",port="1",port_name="",pvid="1",switch="",vlan="100"} 1"#));
        assert_eq!(requests.load(Ordering::SeqCst), 6);

        // Wait for the fake switch to stop ( and release the UDP port ).
        let _ = fake_switch.await;
    }

    // The fake switch must stay bound ( and answering ) while the request
    // is in flight, so the test lock is held across the await points.
    #[allow(clippy::await_holding_lock)]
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

    // The fake switch must stay bound ( and answering ) while the request
    // is in flight, so the test lock is held across the await points.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn test_missing_reply_is_retried() {
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();
        // The VLAN cache is shared between the tests; clear the entry so
        // that the pvid label of this target stays empty.
        drop_cached_vlan("127.0.0.1:lo");

        // A fake switch that drops the first port statistics request and
        // answers the retransmission.
        let listener = tokio::net::UdpSocket::bind("127.0.0.1:63322")
            .await
            .unwrap();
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

        let addr = start_test_server(":0", vec!["127.0.0.1:lo".to_string()], None, 63418, false);

        let response = get(&addr, "/metrics").await;
        let body = body_of(response).await;
        // The retransmission was answered: the switch counts as up. The
        // VLAN probe is off in this test, so the pvid label is empty.
        assert!(body.contains(r#"prosafe_up{instance="127.0.0.1:lo",switch=""} 1"#));
        assert!(body.contains(r#"prosafe_receive_bytes_total{instance="127.0.0.1:lo",port="1",port_name="",pvid="",switch=""} 1"#));
    }

    // The fake switch must stay bound ( and answering ) while the request
    // is in flight, so the test lock is held across the await points.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn test_probe_ignores_response_with_wrong_seq() {
        let _fake_switch_lock = FAKE_SWITCH_LOCK.lock().unwrap();
        // The VLAN cache is shared between the tests; clear the entry so
        // that the pvid label of this target stays empty.
        drop_cached_vlan("127.0.0.1:lo");

        // A fake switch that answers every NSDP request twice: first with a
        // response carrying a foreign sequence number ( e.g. retransmissions
        // of a previously probed switch ), then with the matching one. The
        // exporter must skip the foreign reply and accept the matching one.
        let listener = tokio::net::UdpSocket::bind("127.0.0.1:63322")
            .await
            .unwrap();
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
        assert!(body.contains(r#"prosafe_receive_bytes_total{instance="127.0.0.1:lo",port="1",port_name="",pvid="",switch=""} 1"#));
        assert!(body.contains(r#"prosafe_transmit_bytes_total{instance="127.0.0.1:lo",port="1",port_name="",pvid="",switch=""} 2"#));
        assert!(body.contains(r#"prosafe_error_packets_total{instance="127.0.0.1:lo",port="1",port_name="",pvid="",switch=""} 3"#));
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
        assert!(
            body.contains(r#"prosafe_probe_duration_seconds{instance="192.0.2.1:lo2",switch=""}"#)
        );
        assert!(body.ends_with("# EOF\n"));
    }
}
