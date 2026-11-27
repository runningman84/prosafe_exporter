//! The HTML pages of the web server: the shared head and foot of the
//! pages ( the self-contained stylesheet and the CDN scripts ), the
//! port map page of the / endpoint and the landing page.

use http_body_util::Full;
use hyper::Response;
use hyper::body::Bytes;
use std::time::{SystemTime, UNIX_EPOCH};

/// The canonical repository of this exporter ( the `repository` field
/// of Cargo.toml, with a fallback to the URL of the fork ): the landing
/// page and the legend of the port map link to it.
pub fn repo_url() -> &'static str {
    option_env!("CARGO_PKG_REPOSITORY")
        .unwrap_or("https://github.com/runningman84/prosafe_exporter")
}

/// The content security policy of the pages: same origin by default;
/// inline scripts and styles ( the pages are generated on the server,
/// so they cannot use nonces ); the two CDN scripts ( marked.js,
/// mermaid.js ) from jsDelivr.
const CONTENT_SECURITY_POLICY: &str = concat!(
    "default-src 'self'; ",
    "script-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net; ",
    "style-src 'self' 'unsafe-inline'; ",
    "img-src 'self' data:; ",
    "connect-src 'self'"
);

/// The head of the web page ( / and the landing page ): a
/// self-contained stylesheet ( light / dark via the system color
/// scheme, forced per page with ?theme=dark or ?theme=light; the `st-*`
/// classes color the link states, like the colors of the --map output
/// ) and two CDN scripts ( marked.js renders the markdown blocks,
/// mermaid.js the topology diagram; both degrade gracefully when they
/// cannot be loaded, e.g. offline: the raw markdown and the embedded
/// diagram source stay visible ). The stylesheet itself is the static
/// file style.css, compiled in with include_str!, and the small inline
/// script applies the forced theme of the ?theme parameter before the
/// first paint ( the stylesheet switches on the data-theme attribute
/// of the <html> element ).
static PAGE_HEAD: &str = concat!(
    r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>ProSAFE Exporter</title>
<script>
// Apply the forced theme ( ?theme=dark / ?theme=light ) before the
// first paint: the stylesheet switches on the data-theme attribute of
// the <html> element.
(function () {
  try {
    var t = new URLSearchParams(window.location.search).get("theme");
    if (t === "dark" || t === "light") {
      document.documentElement.setAttribute("data-theme", t);
    }
  } catch (e) {}
})();
</script>
<style>"#,
    include_str!("style.css"),
    r#"</style>
<script src="https://cdn.jsdelivr.net/npm/marked@12.0.2/marked.min.js" defer></script>
<script src="https://cdn.jsdelivr.net/npm/mermaid@10.9.1/dist/mermaid.min.js" defer></script>
</head>
<body>
<div class="container">
"#
);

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
        // The theme of the diagram follows the theme of the page: the
        // forced theme ( ?theme= ) first, then the system color scheme.
        var forced = new URLSearchParams(window.location.search).get("theme");
        var dark = forced === "dark"
          || (forced !== "light" && window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches);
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
pub(crate) fn map_page_response(
    body: &str,
    targets: usize,
    self_url: &str,
) -> Response<Full<Bytes>> {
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
        .header("Content-Security-Policy", CONTENT_SECURITY_POLICY)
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
/// be loaded ). The link to the config file documentation points at the
/// canonical repository ( repo_url ).
pub(crate) fn landing_markdown() -> String {
    format!(
        "**No static targets are configured** — this page shows the port map of the targets given with `--target` ( repeat the flag or use a comma-separated list ) or in the [TOML config file]({}#configuration-file) ( `--config` ).\n\nWith targets configured, this page shows a live port map of every switch: the link state of each port ( color-coded, with the port names from the config file ), — for ports marked as `uplink` — the link topology as a Mermaid diagram, and ( when the switches carry a VLAN table ) the VLAN topology: a summary table and a per-VLAN table of member ports and connected segments over the uplinks that carry the VLAN. The map is probed fresh on every request and re-probed automatically in the background every 30 seconds.",
        repo_url()
    )
}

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
        html_escape(&landing_markdown())
    ));
    page.push_str(PAGE_FOOT);

    Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .header("Cache-Control", "no-store")
        .header("Content-Security-Policy", CONTENT_SECURITY_POLICY)
        .body(Full::new(Bytes::from(page)))
        .expect("static landing page response is always valid")
}
