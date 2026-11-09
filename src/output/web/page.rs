//! The HTML pages of the web server: the shared head and foot of the
//! pages ( the self-contained stylesheet and the CDN scripts ), the
//! port map page of the / endpoint and the landing page.

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::Response;
use std::time::{SystemTime, UNIX_EPOCH};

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

/// Escape a string for an HTML text node or an ( "-quoted ) attribute
/// value.
pub(crate) fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// The HTML page of the / endpoint: the port map of the targets ( probed
/// fresh on every request and re-probed in the background by the page
/// every 30 seconds ) with the page header ( the probe timestamp and the
/// navigation links ).
pub(crate) fn map_page_response(body: &str, targets: usize, self_url: &str) -> Response<Full<Bytes>> {
    let mut page = String::with_capacity(body.len() + 8192);
    page.push_str(PAGE_HEAD);
    page.push_str(&format!(
        "<header class=\"page-head\">\n<aside><h1>ProSAFE Exporter</h1><p class=\"muted\">Port map of {targets} target(s) — probed <span id=\"probed-at\">{}</span> · auto-refresh 30 s</p></aside>\n<nav><a href=\"{}\">Refresh</a><a href=\"/metrics\">Metrics</a><a href=\"/healthz\">Health</a></nav>\n</header>\n",
        now_utc(),
        html_escape(self_url)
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
pub(crate) fn healthz_response() -> Response<Full<Bytes>> {
    Response::builder()
        .header("Content-Type", "text/plain; charset=utf-8")
        .header("Cache-Control", "no-store")
        .body(Full::new(Bytes::from("OK")))
        .expect("static healthz response is always valid")
}

pub(crate) fn probe_disabled_response() -> Response<Full<Bytes>> {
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
pub(crate) fn landing_page_response() -> Response<Full<Bytes>> {
    let mut page = String::from(PAGE_HEAD);
    page.push_str(
        "<header class=\"page-head\">\n<aside><h1>ProSAFE Exporter</h1><p class=\"muted\">Port map &amp; metrics for NETGEAR ProSAFE switches.</p></aside>\n<nav><a href=\"/\">Refresh</a><a href=\"/metrics\">Metrics</a><a href=\"/healthz\">Health</a></nav>\n</header>\n",
    );
    page.push_str("<section class=\"card\">\n<h2>Getting started</h2>\n");
    page.push_str(&format!(
        "<div class=\"md\">{}</div>\n</section>\n",
        html_escape(LANDING_MARKDOWN)
    ));
    page.push_str(PAGE_FOOT);

    Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .body(Full::new(Bytes::from(page)))
        .expect("static landing page response is always valid")
}
