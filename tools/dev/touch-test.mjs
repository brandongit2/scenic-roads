#!/usr/bin/env node
// The build page at phone size with touch (#614): headless Chrome over CDP as a 390×844 phone
// (DPR 3, mobile, 5 touch points, an iPhone user agent), real touches (Input.dispatchTouchEvent),
// every tab walked: no sideways scroll, no console errors, screenshots; then the touch checks
// (cards pin and unpin, the world map pans and pinches, the map's solo and age controls, the
// panels' split drags, the schedule's timeline pans and pinches, settings fields focus without a jump). One PASS/FAIL line per check; exit 1 on a FAIL.
//
//   node tools/dev/touch-test.mjs [--out DIR] [--port N]   the Chrome run
//   node tools/dev/touch-test.mjs --serve [--port N]       only the server (for Mobile Safari)
//   --catalogs FILE   /api/catalogs answered from FILE (`scenic catalogs > FILE`: an agent before
//                     #629 hasn't the call), `after` honoured, `steps` not (a solo then aged by any
//                     step's times); else forwarded as the other reads
//   --tocome FILE     /api/tocome answered from FILE ({at, macs: {mac: {step: [[tile, s]…]}}}, the
//                     lead's forecast::ToCome, the map's queue); without it an agent before #685,
//                     which answers one Mac at a time, is asked for each and the answers put together
//   --forecast FILE   the lead's forecast in /api/swarm replaced by FILE's (a Forecast as JSON:
//                     forecast.rs recorded_timing's SCENIC_FORECAST_OUT), its times moved so it was
//                     made when this server started; with --tocome FILE (SCENIC_TOCOME_OUT, the same
//                     run's) /api/tocome is FILE's whole, its runs and dependencies the schedule's
//                     arrows (#787), its `at` the forecast's; `none`: no forecast (the lead's
//                     first not made yet: the page's loading dots)
//   --built FILE      /api/built answered from FILE ({at, steps: {step: [z/x/y…]}}, agent::builtview:
//                     an agent before #674 hasn't the call)
//   --live FILE       /api/live's `net.hosts` given FILE's hosts ({host: {in, out, requests, conns,
//                     open, retries, holds, limit, robots}}) beside the agent's own (an agent before
//                     #635 tells no robots.txt; a paused build moves nothing), the Activity tab's rows
//   --steps FILE      /api/regions with `steps` answered from FILE ({at, regions: {id: {step:
//                     [built, all]}}}, the lead's build::region_steps: an agent before #636 hasn't
//                     them); the Regions tab's stage bars then checked saying what's left by them
//   --member NAME     the map's "Show only for" set to NAME: its queued tiles counted, a card of
//                     one found, screenshots (chrome-member*), then set back
//   --history FILE    /api/history answered from FILE (a coordinator's history day file, an event a
//                     line), its times moved so its last event is now, `since` and `max` honoured;
//                     /api/swarm's `seq` and `epoch` then FILE's (the schedule's past jobs and the
//                     arrows between them by what each waited on, #791)
//   --width W         the Chrome run at W px wide (default 390, a phone; 768 or more: a desktop, DPR 2)
//   --scheme S        dark or light (prefers-color-scheme; default the system's)
//   --agent H:P       the agent read (default: the lead's, its first address in this Mac's
//                     ~/scenic/agent/lead.json, else 127.0.0.1:8090)
//   --phase-times FILE  the lead's `phase_times` in /api/swarm replaced by FILE's (a PhaseTimes
//                     as JSON, crate::timings: an agent before #844 hasn't it), its `at` now; the
//                     Jobs tab's time breakdowns then checked at two ranges, each phase split into
//                     its measured segments where its `w` says (#870), and a part's card
//                     (chrome-time-6h, chrome-time-7d, chrome-time-card)
//   --over-bound STEP:GAP  the lead's `phase_shares` in /api/swarm saying STEP's last runs went GAP
//                     seconds without a safe point, past the bound (task #897: an agent before it
//                     hasn't `over_bound`); the Jobs tab's step row then checked for its mark and
//                     its card for the words (chrome-over-bound)
//   --loop-stuck AGE:PHASE  the lead's status in /api/swarm saying its loop last finished a round
//                     AGE s ago, in PHASE, past a threshold (`loop_stuck_s`) of 300 s (task #899:
//                     an agent before it says no threshold); the Machines tab's lead card then
//                     checked for its chip, the Overview for its alert (chrome-loop-stuck)
//   --flag KIND:MAC:SAID  the lead's status in /api/swarm given that flag too (agent::flags::Flag:
//                     #1158's away, "away:m1:m1: 2 jobs held, …"); the Overview's alerts then
//                     checked for it (chrome-flag)
//   --notice WHAT:WHY  the lead's status in /api/swarm given that notice too (agent::Notice: task
//                     #1136's "GC's queue:… names queued, none due: held by …"); the Overview's
//                     alerts then checked for its line (chrome-notice)
//   --only-map        only the map's checks (its solo, its age controls) and screenshots
//   --job-id ID       job ID's page checked too (/job/ID, #1105); `--job FILE`: every job's view
//                     answered from FILE (GET /api/job/<id>), ID 1-1 by default; `--timings FILE`
//                     /api/timings answered from FILE ({runs: [RunRec]}: a lead before #1105 refuses it)
//   --solo STEP       the step the map's checks solo (default: the one with the most tiles built)
//   --zoom-on X,Y     the map then zoomed in on world point X,Y (Web Mercator 0–1000; Ontario and
//                     Québec: 275,330), a solo held and let go: chrome-solo-zoom, chrome-nosolo-zoom
//
// The page comes from a read-only server on its own port (8097): web/buildpage at its root, and only the
// reading calls forwarded to the lead's agent (`--agent`: a member's port refuses the page's calls,
// the page being the lead's); everything else is refused, so the
// page can't act or set a setting. Its Pause is the test's own (#673): /api/pause is
// answered here, never forwarded, and /api/swarm's `pause` is this server's (none until a press;
// then PAUSE_LAG ms after it, as the build takes seconds to say so), so the pool is never paused.
// (Other Macs' /api/settings and /api/live the page asks straight; it only reads them.) A setting
// the page sets (the limits' drags and editor, #612) never leaves it: the page's fetch is wrapped
// before its scripts run, a POST to any /api/settings with a setting in its body recorded in
// `window.__posted` and sent as a read ({}) instead; this server refuses such a body anyway.
import { createServer } from "node:http";
import { mkdirSync, readFileSync, writeFileSync, existsSync, statSync } from "node:fs";
import { tmpdir, homedir } from "node:os";
import { extname, join, normalize, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { launch } from "./chrome.mjs";

const arg = (k, d) => { const i = process.argv.indexOf(k); return i > 0 ? process.argv[i + 1] : d; };
const PORT = +arg("--port", 8097);
const OUT = arg("--out", join(tmpdir(), "scenic-touch"));
const WEB = join(dirname(fileURLToPath(import.meta.url)), "../../web/buildpage");
// (`--agent HOST:PORT`: the agent read. By default the lead's, as this Mac's agent keeps it: a
// member's port answers none of the page's calls; else this Mac's own, a lead or no pool.)
const leadAt = () => {
  try {
    return new URL(JSON.parse(readFileSync(join(homedir(), "scenic/agent/lead.json"), "utf8")).urls[0]).host;
  } catch {
    return null;
  }
};
// (No lead.json, or a stale one: this Mac's own port, which on a member answers the page's calls 404.)
const AGENT = (([host, port]) => ({ host, port: +port }))((arg("--agent", null) ?? leadAt() ?? "127.0.0.1:8090").split(":"));
const TABS = ["overview", "jobs", "machines", "regions", "nas", "inputs", "activity", "details"];

// ---- The read-only server ------------------------------------------------------------------------
// A call forwarded only when its body has no other keys than these (an empty body: {}).
const READS = { pause: ["pause"], swarm: [], steps: [], regions: ["steps"], settings: [], history: ["since", "max"], live: ["range", "series", "net", "since"], catalogs: ["after", "steps"], tocome: ["raw", "renumber", "at"], built: [], timings: ["kind", "last"] };
const CATS = arg("--catalogs", null);
const TOCOME = arg("--tocome", null);
const BUILT = arg("--built", null);
const FORECAST = arg("--forecast", null);
// (FILE's forecast moved to this server's start: every unix time in it by the same amount.)
const shifted = FORECAST && FORECAST !== "none" && (() => {
  const f = JSON.parse(readFileSync(FORECAST, "utf8")), d = Math.floor(Date.now() / 1000) - f.at;
  const mv = (t) => (t == null ? t : t + d);
  return { ...f, at: mv(f.at), done_at: mv(f.done_at), range: f.range?.map(mv),
    lanes: Object.fromEntries(Object.entries(f.lanes || {}).map(([k, ls]) => [k, ls.map((l) => ({ ...l, from: mv(l.from), until: mv(l.until) }))])),
    next: Object.fromEntries(Object.entries(f.next || {}).map(([k, ls]) => [k, ls.map((l) => ({ ...l, from: mv(l.from), until: mv(l.until) }))])),
    regions: (f.regions || []).map((r) => ({ ...r, ready_at: mv(r.ready_at), map_at: mv(r.map_at) })),
    steps: (f.steps || []).map((x) => ({ ...x, done_at: mv(x.done_at) })),
    publishes: (f.publishes || []).map((x) => ({ ...x, at: mv(x.at) })),
    grants: (f.grants || []).map((x) => ({ ...x, at: mv(x.at) })) };
})();
// (FILE's history moved so its last event is now.)
const HISTORY = arg("--history", null) && (() => {
  const evs = readFileSync(arg("--history"), "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l));
  const d = Math.floor(Date.now() / 1000) - Math.max(0, ...evs.map((e) => e.t));
  return evs.map((e) => ({ ...e, t: e.t + d })).sort((p, q) => p.seq - q.seq);
})();
const LIVE = arg("--live", null);
// (`--job FILE`: every job's view, GET /api/job/<id>, answered from FILE (a view as JSON, #1105).)
const JOB = arg("--job", null);
// (`--job-id ID`: job ID's page checked too, /job/ID (#1105); with `--job FILE`, FILE's view.)
const JOB_ID = arg("--job-id", JOB ? "1-1" : null);
// (`--timings FILE`: /api/timings answered from FILE ({runs: [RunRec]}, the lead's last records of
// a kind): a lead before #1105 refuses a page's ask.)
const TIMINGS = arg("--timings", null);
const STEPS = arg("--steps", null);
const MEMBER = arg("--member", null);
const WIDTH = +arg("--width", 390);
const PHONE = WIDTH < 768;
const NARROW = WIDTH < 720; // dash.css's phone layout (max-width: 719px): stacked, wrapping
const SCHEME = arg("--scheme", null);
const PAUSE_LAG = +arg("--pause-lag", 3000);
// (The page's Pause as this server keeps it; `version`: the page's version it serves and every answer
// says, as the coordinator does, "" for none: GET /__version?to=V sets it; `direct` in it too: the reads
// answered here with a 503, not forwarded, a member's port sending them to its lead's address.)
const fake = { pause: null, posts: 0, version: "v1", direct: false };
const ONLY_MAP = process.argv.includes("--only-map");
const PHASE_TIMES = arg("--phase-times", null);
const OVER_BOUND = arg("--over-bound", null)?.split(":") ?? null;
const LOOP_STUCK = arg("--loop-stuck", null)?.split(/:(.*)/s) ?? null;
const FLAG = arg("--flag", null)?.match(/^([^:]+):([^:]+):(.*)$/s)?.slice(1) ?? null;
const NOTICE = arg("--notice", null)?.match(/^([^:]+):(.*)$/s)?.slice(1) ?? null;
const ZOOM_ON = arg("--zoom-on", null)?.split(",").map(Number) ?? null;
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json", ".png": "image/png", ".webmanifest": "application/manifest+json", ".svg": "image/svg+xml" };
// A call forwarded to the agent, its answer to `res`: its status and body (`edit(body)` → the body
// sent instead, on a 200), its headers less the agent's page version (every answer says this
// server's) and those of the body as sent (fetch has decoded it).
async function forward(res, method, path, body, edit) {
  try {
    const r = await fetch(`http://${AGENT.host}:${AGENT.port}${path}`, { method, ...(body != null ? { headers: { "Content-Type": "application/json" }, body } : {}) });
    const b = await r.text();
    const out = r.status === 200 && edit ? edit(b) : b;
    const skip = new Set(["x-page-version", "content-encoding", "content-length", "transfer-encoding", "connection", "keep-alive"]);
    res.writeHead(r.status, Object.fromEntries([...r.headers].filter(([k]) => !skip.has(k))));
    res.end(out);
  } catch (e) {
    console.error(`touch-test server: ${path}: ${e.message}`);
    res.writeHead(502);
    res.end("{}");
  }
}
function serve() {
  const srv = createServer((req, res) => {
    const url = new URL(req.url, "http://x");
    const writeHead = res.writeHead.bind(res);
    res.writeHead = (...a) => { if (fake.version) res.setHeader("X-Page-Version", fake.version); return writeHead(...a); };
    if (url.pathname === "/__version") { fake.version = url.searchParams.get("to") ?? ""; fake.direct = url.searchParams.has("direct"); res.writeHead(200); return res.end(); }
    const call = url.pathname.match(/^\/api\/([a-z]+)$/)?.[1];
    if (call && call in READS) {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", async () => {
        let v;
        try { v = JSON.parse(body); } catch { v = null; }
        if (req.method !== "POST" || !v || typeof v !== "object" || Array.isArray(v) || Object.keys(v).some((k) => !READS[call].includes(k))) {
          res.writeHead(403, { "Content-Type": "application/json" });
          return res.end(JSON.stringify({ error: "the touch-test server forwards reads only" }));
        }
        if (fake.direct) {
          res.writeHead(503, { "Content-Type": "application/json" });
          return res.end(JSON.stringify({ error: "touch-test: the version check" }));
        }
        if (call === "catalogs" && CATS) {
          const a = JSON.parse(readFileSync(CATS, "utf8"));
          a.catalogs = a.catalogs.filter((c) => v.after == null || c.n > v.after);
          res.writeHead(200, { "Content-Type": "application/json" });
          return res.end(JSON.stringify(a));
        }
        if (call === "history" && HISTORY) {
          const after = HISTORY.filter((e) => e.seq > (v.since ?? 0));
          res.writeHead(200, { "Content-Type": "application/json" });
          return res.end(JSON.stringify({ events: v.since == null ? HISTORY.slice(-(v.max || 1000)) : after.slice(0, v.max || 1000), seq: HISTORY.at(-1)?.seq ?? 0, epoch: "touch-test history" }));
        }
        if (call === "timings" && TIMINGS) {
          res.writeHead(200, { "Content-Type": "application/json" });
          return res.end(readFileSync(TIMINGS));
        }
        if (call === "built" && BUILT) {
          res.writeHead(200, { "Content-Type": "application/json" });
          return res.end(readFileSync(BUILT));
        }
        if (call === "regions" && v.steps && STEPS) {
          res.writeHead(200, { "Content-Type": "application/json" });
          return res.end(readFileSync(STEPS));
        }
        if (call === "tocome") {
          // (FILE's, its `at` the agent's forecast's, as the page takes this Mac's answer only for the
          // forecast its status shows (else asks the lead), the offsets kept from FILE's own `at`;
          // else the agent's, put together a Mac at a time from one before #685.)
          const ask = (body) => fetch(`http://${AGENT.host}:${AGENT.port}/api/tocome`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) }).then((r) => (r.ok ? r.json() : Promise.reject(new Error(String(r.status)))));
          let a;
          try {
            if (TOCOME && shifted) a = { ...JSON.parse(readFileSync(TOCOME, "utf8")), at: shifted.at };
            else if (TOCOME) {
              const f = JSON.parse(readFileSync(TOCOME, "utf8"));
              const at = await fetch(`http://${AGENT.host}:${AGENT.port}/api/swarm`, { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" }).then((r) => r.json()).then((w) => w.agent?.forecast?.at ?? f.at, () => f.at);
              a = { at, macs: Object.fromEntries(Object.entries(f.macs).map(([mac, steps]) => [mac, Object.fromEntries(Object.entries(steps).map(([k, ts]) => [k, ts.map(([t, s]) => [t, Math.max(0, s + f.at - at)])]))])) };
            } else {
              a = await ask(v.at == null ? {} : { at: v.at });
              if (Array.isArray(a.macs)) {
                const each = await Promise.all(a.macs.map((mac) => ask({ mac })));
                a = { at: a.at, macs: Object.fromEntries(each.map((x) => [x.mac, x.steps])) };
              }
            }
          } catch (e) {
            res.writeHead(503, { "Content-Type": "application/json" });
            return res.end(JSON.stringify({ error: e.message }));
          }
          res.writeHead(200, { "Content-Type": "application/json" });
          return res.end(JSON.stringify(a));
        }
        if (call === "pause") {
          fake.posts++;
          const p = v.pause && { ...v.pause, at: Math.floor(Date.now() / 1000) };
          setTimeout(() => { fake.pause = p; }, PAUSE_LAG);
          res.writeHead(200, { "Content-Type": "application/json" });
          return res.end("{}");
        }
        const out = JSON.stringify(v);
        if (call === "live" && LIVE && v.net !== false) {
          const a = await fetch(`http://${AGENT.host}:${AGENT.port}/api/live`, { method: "POST", headers: { "Content-Type": "application/json" }, body: out }).then((r) => r.json(), () => ({}));
          a.net = { events: [], ...a.net, hosts: { ...a.net?.hosts, ...JSON.parse(readFileSync(LIVE, "utf8")) } };
          res.writeHead(200, { "Content-Type": "application/json" });
          return res.end(JSON.stringify(a));
        }
        // (The swarm's answer with this server's own: its pause, and the options' changes.)
        forward(res, "POST", url.pathname, out, call === "swarm" && ((b) => { const o = { ...JSON.parse(b), pause: fake.pause }; if (shifted && o.agent) o.agent.forecast = shifted; if (PHASE_TIMES && o.agent) o.agent.phase_times = { ...JSON.parse(readFileSync(PHASE_TIMES, "utf8")), at: Math.floor(Date.now() / 1000) }; if (OVER_BOUND && o.agent) { const ps = (o.agent.phase_shares ||= {}); ps[OVER_BOUND[0]] = { runs: 3, phases: [], ...ps[OVER_BOUND[0]], over_bound: { runs: 2, gap_s: +OVER_BOUND[1], bound_s: 300 } }; } if (LOOP_STUCK && o.agent) Object.assign(o.agent, { loop_age_s: +LOOP_STUCK[0], loop_stuck_s: 300, loop_phase: LOOP_STUCK[1] || undefined }); if (FLAG && o.agent) o.agent.flags = [...(o.agent.flags || []), { kind: FLAG[0], mac: FLAG[1], said: FLAG[2] }]; if (NOTICE && o.agent) o.agent.notices = [...(o.agent.notices || []), { what: NOTICE[0], why: NOTICE[1] }]; if (FORECAST === "none" && o.agent) delete o.agent.forecast; if (HISTORY) Object.assign(o, { seq: HISTORY.at(-1)?.seq ?? 0, epoch: "touch-test history" }); return JSON.stringify(o); }));
      });
      return;
    }
    if (req.method === "GET" && url.pathname === "/__posts") { res.writeHead(200); return res.end(String(fake.posts)); }
    // (A job's view, a GET (#1105), forwarded as it is: the lead's to answer.)
    if (req.method === "GET" && /^\/api\/job\/[^/]+$/.test(url.pathname)) {
      if (JOB) { res.writeHead(200, { "Content-Type": "application/json" }); return res.end(readFileSync(JOB)); }
      return forward(res, "GET", url.pathname);
    }
    if (req.method !== "GET" || url.pathname.startsWith("/api/")) { res.writeHead(403); return res.end(); }
    // (A job's page, /job/<id>: job.html, as the coordinator serves it.)
    const page = /^\/job\/[^/]+$/.test(url.pathname) ? "job.html" : null;
    const rel = page || normalize(url.pathname.slice(1) || "index.html").replace(/^(\.\.[/\\])+/, "");
    let p = join(WEB, rel);
    if (existsSync(p) && statSync(p).isDirectory()) p = join(p, "index.html");
    if (!existsSync(p)) { res.writeHead(404); return res.end(); }
    res.writeHead(200, { "Content-Type": TYPES[extname(p)] || "application/octet-stream", "Cache-Control": "no-store" });
    res.end(/(index|job)\.html$/.test(p) ? readFileSync(p, "utf8").replace("__VERSION__", fake.version) : readFileSync(p));
  });
  return new Promise((ok) => srv.listen(PORT, "0.0.0.0", () => ok(srv)));
}

if (process.argv.includes("--serve")) {
  await serve();
  console.log(`serving http://localhost:${PORT}/ (reads forwarded to ${AGENT.host}:${AGENT.port}); Ctrl-C stops`);
} else await run();

// ---- A job's page (#1105) ----------------------------------------------------------------------------
// /job/<JOB_ID>: no sideways scroll, no console errors, a screenshot (chrome-job.png); a tap (a
// click at a desktop's width) on a span shows its log lines; the times' button kept across a
// reload; a pinch zooms its timeline (a phone), a span's card on a mouse's hover (a desktop).
async function jobPage({ js, tap, pinch, mouse, page, check, shot, until, errors }) {
  errors.length = 0;
  await js(`localStorage.removeItem("job-times")`);
  await page.send("Page.navigate", { url: `http://127.0.0.1:${PORT}/job/${encodeURIComponent(JOB_ID)}` });
  const shown = await until(`!!document.querySelector("#tlsec .track canvas, .legacy, .empty.bad")`, 20000);
  await sleep(800);
  const legacy = await js(`!!document.querySelector(".legacy")`);
  check(`job page: ${JOB_ID} shown`, shown >= 0 && !(await js(`!!document.querySelector(".empty.bad")`)), await js(`document.querySelector("#jmain").innerText.slice(0, 120)`));
  const wide = await js(`[document.scrollingElement.scrollWidth, document.documentElement.clientWidth]`);
  check("job page: no sideways scroll", wide[0] <= wide[1], `${wide[0]} > ${wide[1]}`);
  await shot("chrome-job");
  if (!legacy && shown >= 0) {
    // (The first point on a span's track, the run's own track left out, that shows a span's lines.)
    let hit = null;
    for (let k = 1; k < 6 && !hit; k++) {
      for (const f of [0.15, 0.3, 0.45, 0.6, 0.75, 0.9]) {
        const p = await js(`(() => { const c = document.querySelectorAll("#tlsec .track canvas")[${k}]; if (!c) return null; c.scrollIntoView({ block: "center" }); const r = c.getBoundingClientRect(); return [r.left + r.width * ${f}, r.top + r.height / 2]; })()`);
        if (!p) break;
        if (PHONE) await tap(...p); else { await mouse(...p); await sleep(120); if (!hit && (await js(`!document.querySelector(".card-tip").hidden`))) hit = "card"; await mouse(...p, "mousePressed"); await mouse(...p, "mouseReleased"); await sleep(200); }
        if (await js(`/ of /.test(document.querySelector("#logsec h2")?.textContent || "")`)) { hit = hit === "card" ? "card and lines" : "lines"; break; }
        hit = hit === "card" ? "card" : null;
      }
    }
    check(`job page: a span ${PHONE ? "tapped" : "clicked"} shows its log lines${PHONE ? "" : ", its card on hover"}`, PHONE ? hit === "lines" : hit === "card and lines", hit || "no span found");
    if (PHONE) {
      const lw = await js(`(() => { const c = document.querySelector("#tlsec .track canvas"); c.scrollIntoView({ block: "center" }); const r = c.getBoundingClientRect(); return [r.left + r.width * 0.6, r.top + r.height / 2]; })()`);
      const a0 = await js(`document.querySelector("#tlsec .axis").textContent`), y0 = await js("scrollY");
      await pinch(lw[0], lw[1], 20, 80);
      await sleep(400);
      check("job page: its timeline zooms with a pinch", (await js(`document.querySelector("#tlsec .axis").textContent`)) !== a0 && (await js("scrollY")) === y0);
    }
  }
  // The times' button: T+ to clock times, kept in the browser across a reload.
  const b = await js(`(() => { const b = document.getElementById("mode"); const r = b.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
  if (PHONE) await tap(...b); else { await mouse(...b, "mousePressed"); await mouse(...b, "mouseReleased"); }
  const set = await js(`localStorage.getItem("job-times")`);
  await page.send("Page.reload", {});
  await until(`document.getElementById("mode")?.textContent === "Clock times"`, 15000);
  check("job page: the times' button sets clock times, kept across a reload", set === '"clock"' && (await js(`document.getElementById("mode").textContent`)) === "Clock times", `${set}`);
  await js(`localStorage.removeItem("job-times")`);
  check("job page: no console errors", !errors.length, errors.slice(0, 3).join(" | ").slice(0, 300));
}

// ---- Chrome ------------------------------------------------------------------------------------------
async function run() {
  mkdirSync(OUT, { recursive: true });
  const srv = await serve();
  const chrome = await launch();
  const results = [];
  // (A run past 8 min: Chrome and its profile go too, by its own PID, as on a Ctrl-C or a kill.)
  setTimeout(() => { console.log("FAIL the run (past 8 min)"); chrome.close().finally(() => process.exit(2)); }, 480000).unref();
  const check = (name, ok, note = "") => { results.push({ name, ok }); console.log(`${ok ? "PASS" : "FAIL"} ${name}${note ? ` (${note})` : ""}`); };
  try {
    const page = await chrome.page();
    const errors = [];
    page.on("Runtime.exceptionThrown", (p) => errors.push(p.exceptionDetails.exception?.description || p.exceptionDetails.text));
    // (The page asks the other Macs straight; they don't let this test origin read them, or are
    // away: those failures are the test's setting, not the page's, counted apart.)
    let cors = 0;
    const said = (t) => { const u = t.match(/https?:\/\/[^\s'"]+/)?.[0] || ""; if (u && !u.startsWith(`http://127.0.0.1:${PORT}/`)) cors++; else errors.push(t); };
    page.on("Runtime.consoleAPICalled", (p) => p.type === "error" && said(p.args.map((a) => a.value ?? a.description).join(" ")));
    page.on("Log.entryAdded", (p) => p.entry.level === "error" && said(`${p.entry.text} ${p.entry.url || ""}`));
    await Promise.all(["Runtime.enable", "Log.enable", "Page.enable"].map((m) => page.send(m)));
    await page.send("Emulation.setDeviceMetricsOverride", PHONE ? { width: WIDTH, height: 844, deviceScaleFactor: 3, mobile: true } : { width: WIDTH, height: 900, deviceScaleFactor: 2, mobile: false });
    if (PHONE) {
      await page.send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 5 });
      await page.send("Emulation.setUserAgentOverride", { userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1", platform: "iPhone" });
    }
    if (SCHEME) await page.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: SCHEME }] });
    const js = async (expr) => { const r = await page.send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
    const touch = (type, pts) => page.send("Input.dispatchTouchEvent", { type, touchPoints: pts.map(([x, y], id) => ({ x, y, id })) });
    const tap = async (x, y, hold = 0) => { await touch("touchStart", [[x, y]]); if (hold) await sleep(hold); await touch("touchEnd", []); await sleep(250); };
    const drag = async (x, y, dx, dy) => { await touch("touchStart", [[x, y]]); for (let i = 1; i <= 10; i++) { await touch("touchMove", [[x + (dx * i) / 10, y + (dy * i) / 10]]); await sleep(16); } await touch("touchEnd", []); await sleep(300); };
    const pinch = async (x, y, from, to) => { await touch("touchStart", [[x - from, y], [x + from, y]]); for (let i = 1; i <= 10; i++) { const d = from + ((to - from) * i) / 10; await touch("touchMove", [[x - d, y], [x + d, y]]); await sleep(16); } await touch("touchEnd", []); await sleep(300); };
    // (The whole page at 1 px a CSS px: a phone's 3× of a long tab is slow to make and to read.)
    const shot = async (name) => { const h = await js("document.scrollingElement.scrollHeight"); const { data } = await page.send("Page.captureScreenshot", { format: "png", captureBeyondViewport: true, clip: { x: 0, y: 0, width: WIDTH, height: Math.min(h, 6000), scale: PHONE ? 1 / 3 : 1 / 2 } }); writeFileSync(join(OUT, `${name}.png`), Buffer.from(data, "base64")); };
    const show = async (tab) => { await js(`location.hash = "#${tab}"; window.scrollTo(0, 0)`); await sleep(1200); };
    // (The center of the first visible element matching `sel`, in the viewport, scrolled to.)
    const at = (sel, where = "") => js(`(() => { const el = [...document.querySelectorAll(${JSON.stringify(sel)})].find((e) => e.getClientRects().length && e.closest(".panel:not([hidden]), #mappane")${where}); if (!el) return null; el.scrollIntoView({ block: "center" }); const r = el.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2, r.width, r.height]; })()`);
    // (A condition waited for, checked every 50 ms: the ms it took, -1 past `ms`.)
    const until = async (expr, ms = 15000) => { const t0 = Date.now(); while (Date.now() - t0 < ms) { if (await js(expr).catch(() => false)) return Date.now() - t0; await sleep(50); } return -1; };
    let held = 0;
    const mouse = (x, y, type = "mouseMoved") => { held = type === "mousePressed" ? 1 : type === "mouseReleased" ? 0 : held; return page.send("Input.dispatchMouseEvent", { type, x, y, button: type === "mouseMoved" && !held ? "none" : "left", buttons: held, clickCount: type === "mouseMoved" ? 0 : 1, pointerType: "mouse" }); };
    const click = async (x, y) => { await mouse(x, y, "mousePressed"); await mouse(x, y, "mouseReleased"); };
    // (The world map, in its own panel (#685), and a hash of its pixels; held still: no tile fading in.)
    const MAP = `document.querySelector("#mappane canvas.wmap")`;
    const pix = () => js(`(() => { const c = ${MAP}; if (!c || !c.width) return null; const d = c.getContext("2d").getImageData(0, 0, c.width, c.height).data; let h = 0; for (let j = 0; j < d.length; j += 4 * 13) h = (h * 31 + d[j] + d[j + 1] * 3 + d[j + 2] * 7) | 0; return h; })()`);
    const still = () => until(`!${MAP}?.dataset.fading`, 5000);

    await page.send("Page.addScriptToEvaluateOnNewDocument", { source: stub() });
    await page.send("Page.navigate", { url: `http://127.0.0.1:${PORT}/#overview` });
    await until(`!!document.querySelector('.panel[data-tab="overview"]')?.children.length && !!${MAP}?.width`, 20000);

    // The page's version (docs/coordinator.md §7): answers saying none (the lead away) or the
    // version it was served as leave the page open (a poll is 10 s); an answer saying another reloads it.
    {
      const mark = () => js(`window.__open ? 1 : (window.__open = 1, 0)`);
      const sameVersion = await js(`document.querySelector('meta[name="page-version"]').content`);
      await mark();
      await fetch(`http://127.0.0.1:${PORT}/__version?to=&direct`);
      await sleep(11500);
      const noneKept = await js(`!!window.__open`);
      await fetch(`http://127.0.0.1:${PORT}/__version?to=${sameVersion}&direct`);
      await sleep(11500);
      const sameKept = await js(`!!window.__open`);
      await fetch(`http://127.0.0.1:${PORT}/__version?to=v2&direct`);
      const gone = await until(`!window.__open`, 15000);
      const now = await js(`document.querySelector('meta[name="page-version"]').content`).catch(() => "");
      check("version: no reload on an answer with none or the page's own; a new version reloads into it", sameVersion === "v1" && noneKept && sameKept && gone >= 0 && now === "v2", `served ${sameVersion}, kept ${noneKept}/${sameKept}, reloaded in ${gone} ms into ${now}`);
      await fetch(`http://127.0.0.1:${PORT}/__version?to=v2`);
      await until(`!!document.querySelector('.panel[data-tab="overview"]')?.children.length && !!${MAP}?.width`, 20000);
      // (The service worker of before and its files, gone from a device that had them: the page's one-off cleanup.)
      check("version: no service worker registered, no shell- cache kept", await js(`navigator.serviceWorker.getRegistrations().then((r) => r.length === 0)`) && !(await js(`caches.keys().then((k) => k.some((n) => n.startsWith("shell-")))`)));
    }

    // The map (#685): in its own panel, no tabs over it, no fade setting, published tiles drawn
    // only for a step soloed; a step's legend item solos it while hovered (a mouse) and holds it on a click or tap,
    // its published tiles painted by age; the age controls (#629): the timeline's marks, a mark
    // hovered lights its tiles; the range's inputs swap two times out of order and refuse two spans.
    {
      errors.length = 0;
      await show("overview");
      const drawn = await until(`!!${MAP}?.width && !!document.querySelector("#mappane .wmap-steps .lg.step")`, 20000);
      check("map: in its own panel beside the tabs, no tabs over it, no fade setting", drawn >= 0 && !(await js(`!!document.querySelector(".maptabs") || /Fade completed/.test(document.getElementById("mappane").textContent) || !!document.querySelector('.panel [data-tab] canvas.wmap, .panel canvas.wmap')`)));
      // (#833: published tiles drawn only for a solo: the legend counts them, no toggle.)
      const pub = await js(`[!![...document.querySelectorAll("#mappane .wmap-legend button.lg")].find((b) => b.querySelector("i.tl.published")), +${MAP}.dataset.painted]`);
      check("map: published tiles not drawn without a solo", !pub[0] && pub[1] === 0, `published toggle: ${pub[0]}, painted ${pub[1]}`);
      await js(`document.getElementById("mappane").scrollTo(0, 0); window.scrollTo(0, 0)`);
      await shot("chrome-nosolo");
      // (The catalogues read: the age controls' marks.)
      // (Read oldest first, the agent's first read after it starts taking minutes: waited for
      // until the reading's done, 10 min at most. Not until a first mark (#901): the first ones
      // read sit at the timeline's left edge, where no label fits, so the labels' check below
      // found none while the reading went on, after a publish restarted the agent.)
      // (The status line is the view's own reading flag, said: "· reading" while it is; an error
      // ends the wait at once, the checks below then say it.)
      const catsRead = `(() => { const t = document.querySelector(".cat-status")?.textContent || ""; return /^Can't read/.test(t) || /map updates? in the map's log/.test(t) && !/reading/.test(t); })()`;
      await until(catsRead, 600000);
      const marks = await js(`document.querySelectorAll("#mappane .cat-tl g.mk").length`);
      check("ages: the timeline marks the map updates in its span", marks > 0, `${marks} marks; ${await js(`document.querySelector(".cat-status")?.textContent`)}`);
      // (The step with the most tiles built that the legend names: its published tiles painted.)
      const built = await js(`fetch("/api/built", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" }).then((r) => r.json()).then((v) => Object.entries(v.steps || {}).sort((p, q) => q[1].length - p[1].length).map(([k, t]) => [k, t.length]), () => [])`);
      const named = await js(`[...document.querySelectorAll("#mappane .wmap-steps .lg.step")].map((b) => b.dataset.name)`);
      const want = arg("--solo", null);
      const [step, nBuilt] = (want && named.includes(want) ? built.find(([k]) => k === want) || [want, 0] : null) || built.find(([k]) => named.includes(k)) || [named[0], 0];
      const btn = (q = "") => js(`(() => { const b = [...document.querySelectorAll("#mappane .wmap-steps .lg.step")].find((e) => e.dataset.name === ${JSON.stringify(step)}); if (!b) return null; ${q} b.scrollIntoView({ block: "center" }); const r = b.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
      const soloed = `(document.querySelector("#mappane .wmap-lgs")?.classList.contains("soloing") && [...document.querySelectorAll("#mappane .wmap-steps .lg.step.soloed")].map((b) => b.dataset.name).join() === ${JSON.stringify(step)})`;
      const painted = () => js(`+${MAP}.dataset.painted`);
      await still();
      const p0 = await pix();
      if (!PHONE) {
        const b = await btn();
        await mouse(b[0], b[1]);
        const on = await until(soloed, 3000);
        await still();
        const p1 = await pix(), n1 = await painted();
        check("map: a step's legend item solos it while hovered, its published tiles by age", on >= 0 && p1 !== p0 && (n1 > 0 || !nBuilt), `${step}: ${n1} painted of ${nBuilt} built, map ${p1 !== p0 ? "changed" : "unchanged"}`);
        const { data } = await page.send("Page.captureScreenshot", { format: "png" });
        writeFileSync(join(OUT, "chrome-solo-hover.png"), Buffer.from(data, "base64"));
        await mouse(2, 2);
        check("map: the solo goes as the pointer leaves", (await until(`!document.querySelector("#mappane .wmap-lgs")?.classList.contains("soloing")`, 3000)) >= 0 && (await painted()) === 0);
      }
      // (A click or a tap holds it, the pointer gone; again lets it go.)
      const hold = async () => { const b = await btn(); if (PHONE) await tap(b[0], b[1]); else { await click(b[0], b[1]); await mouse(2, 2); } };
      await hold();
      const held = await until(`${soloed} && [...document.querySelectorAll("#mappane .wmap-steps .lg.step")].find((e) => e.dataset.name === ${JSON.stringify(step)})?.getAttribute("aria-pressed") === "true"`, 3000);
      await still();
      check("map: a click or tap holds a step's solo", held >= 0 && (nBuilt === 0 || (await painted()) > 0), `${step}: ${await painted()} painted, of them ${await js(`+${MAP}.dataset.queuedWas`)} queued tiles published before`);
      await js(`document.getElementById("mappane").scrollTo(0, 0); window.scrollTo(0, 0)`);
      await shot("chrome-solo");
      { const { data } = await page.send("Page.captureScreenshot", { format: "png" }); writeFileSync(join(OUT, "chrome-solo-view.png"), Buffer.from(data, "base64")); }
      const lbls = await js(`(() => { const r = [...document.querySelectorAll("#mappane .cat-tl .lbl")].map((e) => { const b = e.getBoundingClientRect(); return [b.left, b.right, e.textContent]; }).sort((p, q) => p[0] - q[0]); const bad = r.filter((v, i) => i && v[0] < r[i - 1][1]).map((v) => v[2]); return [r.length, bad, r.filter((v) => !/^\\d+ · /.test(v[2])).length]; })()`);
      check("ages: mark labels name number and time, never overlap", lbls[0] > 0 && !lbls[1].length && !lbls[2], `${lbls[0]} labels; overlapping ${lbls[1].join(", ")}; number alone ${lbls[2]}; ${await js(`document.querySelector(".cat-status")?.textContent`)}`);
      const wide = await js(`[document.scrollingElement.scrollWidth, document.documentElement.clientWidth]`);
      check("map: no horizontal scroll", wide[0] <= wide[1], `${wide[0]} in ${wide[1]}`);
      // (The mark with the most tiles in the range, hovered by a mouse: its tiles lit over the solo.)
      const mk = await js(`(() => { const all = [...document.querySelectorAll("#mappane .cat-tl g.mk")]; const top = (g) => { const q = g.querySelector(".hit").getBoundingClientRect(); return document.elementFromPoint(q.left + q.width / 2, q.top + q.height / 2)?.closest("g.mk") === g; }; all.forEach((g) => g.scrollIntoView({ block: "center" })); const g = all.reverse().filter((e) => !e.classList.contains("out") && +e.dataset.k > 0).find(top) || all[0]; if (!g) return null; g.scrollIntoView({ block: "center" }); const r = g.querySelector(".hit").getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2, g.dataset.n]; })()`);
      if (!mk) check("ages: a mark hovered lights its tiles", false, "no mark");
      else {
        await still();
        const q0 = await pix();
        await mouse(mk[0], mk[1]);
        const lit = await until(`document.querySelector("#mappane .cat-tl g.mk.on")?.dataset.n === ${JSON.stringify(mk[2])} && !document.querySelector(".cat-tip").hidden`, 3000);
        check("ages: a mark hovered lights its tiles", lit >= 0 && (await pix()) !== q0, await js(`document.querySelector(".cat-tip").textContent`));
        // (Its tip under the timeline, off the legend and the timeline's marks above it.)
        const over = await js(`(() => { const t = document.querySelector(".cat-tip").getBoundingClientRect(); const hit = (s) => { const r = document.querySelector("#mappane " + s).getBoundingClientRect(); return t.left < r.right && r.left < t.right && t.top < r.bottom && r.top < t.bottom; }; return [hit(".cat-legend"), hit(".cat-tl")]; })()`);
        check("ages: the hover tip covers neither the legend nor the timeline", !over[0] && !over[1], `legend ${over[0]}, timeline ${over[1]}`);
        const { data } = await page.send("Page.captureScreenshot", { format: "png" });
        writeFileSync(join(OUT, "chrome-catalogues-hover.png"), Buffer.from(data, "base64"));
        await mouse(2, 2);
      }
      // (--zoom-on X,Y: the map zoomed in on world point X,Y (Web Mercator, 0–1000 each way), the solo
      // held, then let go: chrome-solo-zoom and chrome-nosolo-zoom, the viewport's.)
      const zoomShot = async (name) => {
        const [wx, wy] = ZOOM_ON;
        for (let i = 0; i < 40; i++) {
          const r = await js(`(() => { const c = ${MAP}; c.scrollIntoView({ block: "center" }); const b = c.getBoundingClientRect(); const [cx, cy, k] = c.dataset.view.split(",").map(Number); return [b.left, b.top, b.width, b.height, cx, cy, k]; })()`);
          const [l, t, w, h, cx, cy, k] = r;
          if (k * 1000 / 64 >= w / 3) break; // (a z6 tile a third of the map wide)
          const px = Math.max(l + 4, Math.min(l + w - 4, l + w / 2 + (wx - cx) * k)), py = Math.max(t + 4, Math.min(t + h - 4, t + h / 2 + (wy - cy) * k));
          await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: px, y: py, deltaX: 0, deltaY: -100, modifiers: 2, pointerType: "mouse" });
          await sleep(60);
        }
        // (Then panned so the point is at the centre: dragged there.)
        const [l, t, w, h, cx, cy, k] = await js(`(() => { const c = ${MAP}; const b = c.getBoundingClientRect(); const [cx, cy, k] = c.dataset.view.split(",").map(Number); return [b.left, b.top, b.width, b.height, cx, cy, k]; })()`);
        const sx = l + w / 2 + (wx - cx) * k, sy = t + h / 2 + (wy - cy) * k;
        if (Math.abs(sx - (l + w / 2)) + Math.abs(sy - (t + h / 2)) > 4) {
          await mouse(Math.max(l + 2, Math.min(l + w - 2, sx)), Math.max(t + 2, Math.min(t + h - 2, sy)));
          await mouse(Math.max(l + 2, Math.min(l + w - 2, sx)), Math.max(t + 2, Math.min(t + h - 2, sy)), "mousePressed");
          for (let i = 1; i <= 8; i++) await mouse(sx + ((l + w / 2 - sx) * i) / 8, sy + ((t + h / 2 - sy) * i) / 8);
          await mouse(l + w / 2, t + h / 2, "mouseReleased");
        }
        await mouse(2, 2);
        await still();
        const { data } = await page.send("Page.captureScreenshot", { format: "png" });
        writeFileSync(join(OUT, `${name}.png`), Buffer.from(data, "base64"));
        console.log(`${name}: ${await painted()} painted, ${await js(`+${MAP}.dataset.queuedWas`)} queued published before`);
      };
      if (ZOOM_ON) await zoomShot("chrome-solo-zoom");
      await hold();
      check("map: a click or tap again lets the solo go", (await until(`!document.querySelector("#mappane .wmap-lgs")?.classList.contains("soloing")`, 3000)) >= 0);
      if (ZOOM_ON) await zoomShot("chrome-nosolo-zoom");
      // The range's inputs (typed as a user would, committed by Enter).
      const typeIn = async (i, text) => {
        await js(`(() => { const e = document.querySelectorAll("#mappane input.cat-when")[${i}]; e.focus(); e.select(); })()`);
        await page.send("Input.insertText", { text });
        await page.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
        await page.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
        await until(`document.activeElement !== document.querySelectorAll("#mappane input.cat-when")[${i}]`, 2000);
        return js(`[...document.querySelectorAll("#mappane input.cat-when")].map((e) => e.value).concat(document.querySelector(".cat-msg").hidden ? "" : document.querySelector(".cat-msg").textContent)`);
      };
      const saved = await js(`localStorage.getItem("catalogues")`);
      await typeIn(1, "2026-10-20 12:00");
      const sw = await typeIn(0, "2026-10-22 12:00");
      check("ages: a left time later than the right swaps them", sw[0] === "2026-10-20 12:00" && sw[1] === "2026-10-22 12:00", sw.join(" | "));
      await typeIn(0, "48 hours");
      const two = await typeIn(1, "7 days");
      check("ages: one span at a time, the left's negative", two[0] === "-2 days" && two[1] === "2026-10-22 12:00" && /Only one/.test(two[2]), two.join(" | "));
      await js(`localStorage.${saved == null ? `removeItem("catalogues")` : `setItem("catalogues", ${JSON.stringify(saved)})`}`);
      check("map: no console errors", !errors.length, errors.slice(0, 3).join(" | ").slice(0, 300));
    }
    if (ONLY_MAP) throw Object.assign(new Error("only the map"), { done: true });

    // A pool member chosen (#622): its queued tiles counted in the legend and on the map, a card of
    // one saying when and where; then all members again.
    if (MEMBER) {
      errors.length = 0;
      await show("overview");
      const pick = (v) => js(`(() => { const e = [...document.querySelectorAll('#mappane .wmap-filters input[type=radio][value=' + ${JSON.stringify(JSON.stringify(v))} + ']')].find((x) => x.name.startsWith("mf-member")); if (!e) return false; e.click(); return true; })()`);
      check("member: its radio chosen", await pick(MEMBER));
      const lgq = `[...document.querySelectorAll("#mappane .wmap-legend .lg")].map((e) => e.textContent).find((t) => / queued$/.test(t)) || ""`;
      await until(`/^[1-9]/.test(${lgq})`, 10000);
      const lg = await js(lgq);
      check("member: the legend counts its queued tiles", /^[1-9]/.test(lg), lg || "none");
      await shot("chrome-member");
      // (A spot whose stack has a tile to come, tapped (a click on a desktop): its pinned card says
      // when and on which Mac. The spots found as a mouse names their stacks in data-also.)
      // (With --tocome, only spots holding one of FILE's tiles for the member: those its card names.)
      const want = TOCOME ? (() => { const a = JSON.parse(readFileSync(TOCOME, "utf8")), hit = Object.keys(a.macs).find((k) => k === MEMBER || MEMBER.startsWith(`${k}-`)); return hit ? Object.entries(a.macs[hit]).flatMap(([st, ts]) => ts.map(([t]) => `mt ${st} ${t}`)) : []; })() : [];
      const spots = await js(`(() => { const want = ${JSON.stringify(want)}, c = ${MAP}; c.scrollIntoView({ block: "center" }); const r = c.getBoundingClientRect(); const out = [], seen = new Set(); for (let i = 1; i < 60 && out.length < 40; i++) for (let j = 1; j < 40 && out.length < 40; j++) { const x = r.left + r.width * i / 60, y = r.top + r.height * j / 40; if (document.elementFromPoint(x, y) !== c) continue; c.dispatchEvent(new PointerEvent("pointermove", { clientX: x, clientY: y, pointerType: "mouse", bubbles: true })); const also = c.dataset.also; if (also && (want.length ? want.some((k) => also.includes(k)) : also.includes("mt ")) && !seen.has(also)) { seen.add(also); out.push([x, y]); } } c.dispatchEvent(new PointerEvent("pointerleave", { pointerType: "mouse" })); return out; })()`);
      let said = null;
      for (const [x, y] of spots) {
        if (PHONE) await tap(x, y);
        else await click(x, y);
        await until(`!!document.querySelector(".card-tip.pinned")`, 2000);
        said = await js(`(document.querySelector(".card-tip.pinned")?.textContent || "").match(/to come at ≈ \\d\\d:\\d\\d on \\S+/)?.[0] || null`);
        if (said) break;
        await js(`document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }))`);
      }
      check("member: a tile to come's card says when and where", !!said, said || `none in ${spots.length} spots`);
      if (said) {
        const { data } = await page.send("Page.captureScreenshot", { format: "png" });
        writeFileSync(join(OUT, "chrome-member-card.png"), Buffer.from(data, "base64"));
        await js(`document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }))`);
      }
      check("member: no console errors", !errors.length, errors.slice(0, 3).join(" | ").slice(0, 300));
      await pick("");
      await until(`!!document.querySelector('#mappane .wmap-filters input[value=""]:checked')`, 3000);
    }

    // A step over the bound on its gap between safe points (#897): a mark beside its name, its card's words.
    if (OVER_BOUND) {
      errors.length = 0;
      await show("jobs");
      const sel = `[...document.querySelectorAll(".stages .st .title")].find((t) => t.firstChild?.textContent === ${JSON.stringify(OVER_BOUND[0])})`;
      await until(`!!${sel}?.closest(".st")?.querySelector(".over")`, 5000);
      const mark = await js(`${sel}?.closest(".st")?.querySelector(".over")?.textContent || ""`);
      check("over the bound: the step's mark says its gap", /\d/.test(mark), mark || "no mark");
      const others = await js(`document.querySelectorAll(".stages .st .over").length`);
      check("over the bound: only that step marked", others === 1, `${others} marks`);
      const at = await js(`(() => { const t = ${sel}; t.scrollIntoView({ block: "center" }); const r = t.getBoundingClientRect(); return [r.left + 20, r.top + r.height / 2]; })()`);
      if (PHONE) await tap(at[0], at[1]);
      else await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: at[0], y: at[1] });
      await until(`[...document.querySelectorAll(".card-tip")].some((c) => !c.hidden && /safe point/i.test(c.textContent))`, 3000);
      const card = await js(`[...document.querySelectorAll(".card-tip")].find((c) => !c.hidden)?.innerText || ""`);
      check("over the bound: the step's card says the runs and the bound", /past the 5 min bound/.test(card), card.replace(/\s+/g, " ").slice(0, 300));
      await shot("chrome-over-bound");
      if (PHONE) await js(`document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }))`);
      else await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 2, y: 2 });
      check("over the bound: no console errors", !errors.length, errors.slice(0, 3).join(" | ").slice(0, 300));
    }

    // A Mac's loop stuck past its stuck threshold (#899): a chip on its card, an alert.
    if (LOOP_STUCK) {
      errors.length = 0;
      await show("machines");
      await until(`[...document.querySelectorAll(".mc .top .chip")].some((c) => /^loop stuck/.test(c.textContent))`, 5000);
      const chips = await js(`[...document.querySelectorAll(".mc .top .chip")].map((c) => c.textContent).filter((t) => /^loop stuck/.test(t))`);
      check("loop stuck: one card's chip says how long and where", chips.length === 1 && (!LOOP_STUCK[1] || chips[0].endsWith(`in ${LOOP_STUCK[1]}`)), chips.join(" | ") || "no chip");
      await shot("chrome-loop-stuck");
      await show("overview");
      const said = await js(`document.body.innerText.includes(": loop stuck ")`);
      check("loop stuck: the overview's alerts say it", said);
      await shot("chrome-loop-stuck-overview");
      check("loop stuck: no console errors", !errors.length, errors.slice(0, 3).join(" | ").slice(0, 300));
    }

    // A flag of the lead's (#1158's away, say): the overview's alerts say it as the lead does.
    if (FLAG) {
      errors.length = 0;
      await show("overview");
      const line = `${FLAG[0][0].toUpperCase()}${FLAG[0].slice(1)}: ${FLAG[2]}`;
      await until(`document.body.innerText.includes(${JSON.stringify(line)})`, 5000);
      check("flag: the overview's alerts say it", await js(`document.body.innerText.includes(${JSON.stringify(line)})`), line);
      await shot("chrome-flag");
      check("flag: no console errors", !errors.length, errors.slice(0, 3).join(" | ").slice(0, 300));
    }

    // A notice of the lead's (#1136's GC queue held): an info line of the Overview's alerts.
    if (NOTICE) {
      errors.length = 0;
      await show("overview");
      const line = `${NOTICE[0]}: ${NOTICE[1]}`;
      await until(`document.body.innerText.includes(${JSON.stringify(line)})`, 5000);
      check("notice: the overview's alerts say it", await js(`document.body.innerText.includes(${JSON.stringify(line)})`), line);
      await shot("chrome-notice");
      check("notice: no console errors", !errors.length, errors.slice(0, 3).join(" | ").slice(0, 300));
    }

    // The steps' time breakdowns (#844): a row under each step that ran in the footer's range, its
    // parts as the range says, a part's card on hover (a tap on a phone).
    if (PHASE_TIMES) {
      errors.length = 0;
      await show("jobs");
      const setRange = (v) => js(`(() => { const s = document.getElementById("range"); s.value = "${v}"; s.dispatchEvent(new Event("change")); return true; })()`);
      const rows = `[...document.querySelectorAll(".stages .tb")].map((r) => r.previousElementSibling?.querySelector(".title")?.firstChild?.textContent + ": " + [...r.querySelectorAll(".tb-part")].length)`;
      const saved = await js(`localStorage.getItem("range")`);
      await setRange(21600);
      await until(`document.querySelectorAll(".stages .tb").length > 0`, 5000);
      const six = await js(rows);
      check("time: rows under the steps that ran in 6 h", six.length > 0, six.slice(0, 6).join(", "));
      // (#870: a phase's measured wall split into its waits and computing: more segments than phases
      // where the file has `w`, the NAS's colour among them.)
      const segs = await js(`[document.querySelectorAll(".stages .tb-part").length, document.querySelectorAll(".stages .tb-seg").length, [...document.querySelectorAll(".stages .tb-seg")].filter((e) => getComputedStyle(e).backgroundColor === "rgb(61, 111, 168)").length]`);
      const measured = Object.values(JSON.parse(readFileSync(PHASE_TIMES, "utf8")).steps || {}).some((s) => s.w?.length);
      check("time: phases split into measured segments", !measured || (segs[1] > segs[0] && segs[2] > 0), `${segs[0]} phases, ${segs[1]} segments, ${segs[2]} the NAS's`);
      await js(`document.querySelector(".stages .tb")?.scrollIntoView({ block: "center" })`);
      await shot("chrome-time-6h");
      await setRange(604800);
      await until(`JSON.stringify(${rows}) !== ${JSON.stringify(JSON.stringify(six))}`, 5000);
      const week = await js(rows);
      check("time: the week's rows follow the range", week.length >= six.length && JSON.stringify(week) !== JSON.stringify(six), week.slice(0, 6).join(", "));
      await shot("chrome-time-7d");
      const at = await js(`(() => { const p = [...document.querySelectorAll(".stages .tb-part")].find((e) => [...e.querySelectorAll(".tb-l")].some((l) => l.getClientRects().length)); if (!p) return null; p.scrollIntoView({ block: "center" }); const r = p.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
      if (at) {
        if (PHONE) await tap(at[0], at[1]);
        else await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: at[0], y: at[1] });
        await until(`[...document.querySelectorAll(".card-tip")].some((c) => !c.hidden && /of the step's time/.test(c.textContent))`, 3000);
      }
      const card = await js(`[...document.querySelectorAll(".card-tip")].find((c) => !c.hidden)?.innerText || ""`);
      check("time: a part's card says its share, jobs, its segments and what it does", /of the step's time/.test(card) && /Jobs/.test(card) && /Does/.test(card) && /computing|not measured|waiting on/.test(card), card.replace(/\s+/g, " ").slice(0, 300));
      const { data } = await page.send("Page.captureScreenshot", { format: "png" });
      writeFileSync(join(OUT, "chrome-time-card.png"), Buffer.from(data, "base64"));
      if (PHONE) await js(`document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }))`);
      else await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 2, y: 2 });
      await setRange(saved == null ? 3600 : JSON.parse(saved));
      check("time: no console errors", !errors.length, errors.slice(0, 3).join(" | ").slice(0, 300));
    }

    // Pages don't help with the build (#875): no This device tab, no Help with this tab, no card
    // of pages doing tasks.
    check("no page helpers", await js(`!document.querySelector("#tab-device, #help, #device, .mc.pages")`));
    // Each tab: no sideways scroll, no console errors, screenshots.
    let machineW = null;
    for (const tab of TABS) {
      errors.length = 0;
      await show(tab);
      const wide = await js(`(() => { const w = document.documentElement.clientWidth; const over = [...document.querySelectorAll(".panel:not([hidden]) *, header *, #mappane *, #tabs *")].filter((e) => { const r = e.getBoundingClientRect(); return r.width && r.right > w + 1 && !e.closest(".twrap, [style*='overflow']"); }).slice(0, 4).map((e) => e.tagName.toLowerCase() + (e.className && typeof e.className === "string" ? "." + e.className.split(" ").join(".") : "") + " →" + Math.round(e.getBoundingClientRect().right)); return [document.scrollingElement.scrollWidth, w, over]; })()`);
      check(`${tab}: no horizontal scroll`, wide[0] <= wide[1], wide[0] > wide[1] ? `page ${wide[0]} px wide in ${wide[1]}; past the edge: ${wide[2].join(", ")}` : "");
      // (No text cut off below 720 px, where the page wraps what won't fit (dash.css, #617); a
      // desktop keeps labels on one line, ellipsis and all, as the owner asked: not checked there.
      // A region row's folders are cut short on purpose, its name whole: dash.css's `.crumbs`.)
      const cut = NARROW ? await js(`(() => [...document.querySelectorAll(".panel:not([hidden]) *, header *")].filter((e) => e.scrollWidth > e.clientWidth + 1 && e.clientWidth && e.textContent.trim() && getComputedStyle(e).overflowX !== "visible" && getComputedStyle(e).overflowX !== "auto" && getComputedStyle(e).overflowX !== "scroll" && !e.closest(".rrow .crumbs") && ![...e.childNodes].every((n) => n.nodeType === 1 && n.tagName !== "SPAN" && n.tagName !== "B" && n.tagName !== "I" && n.tagName !== "SMALL") && ![...e.childNodes].some((n) => n.nodeType === 1 && n.tagName === "CANVAS") ).slice(0, 6).map((e) => e.tagName.toLowerCase() + "." + String(e.className).split(" ").join(".") + " “" + e.textContent.trim().slice(0, 40) + "” " + e.scrollWidth + ">" + e.clientWidth))()`) : [];
      if (NARROW) check(`${tab}: no text cut off`, !cut.length, cut.join("; "));
      // (Regions: the list's rows have one fixed height, so every row's text must fit it: walked through the whole list.)
      if (tab === "regions") {
        const tall = await js(`(async () => { const R = document.querySelector(".rrow")?.parentElement; if (!R) return []; const L = R.parentElement, out = new Set(); for (let t = 0; t <= R.offsetHeight; t += 400) { L.scrollTop = t; L.dispatchEvent(new Event("scroll")); await new Promise((r) => setTimeout(r, 20)); for (const e of R.children) if (e.scrollHeight > e.clientHeight + 1) out.add(e.querySelector(".nm")?.textContent + " " + e.scrollHeight + ">" + e.clientHeight); } L.scrollTop = 0; return [...out].slice(0, 4); })()`);
        check("regions: every row's text fits its height", !tall.length, tall.join("; "));
        // (Each stage's segment says what's left there or that it's built, never a share (#685);
        // with --steps, by the lead's counts, #636.)
        await until(`document.querySelectorAll(".rrow .sbar > i").length > 0`, 5000);
        const f = await js(`(() => { const s = [...document.querySelectorAll(".rrow .sbar > i")]; return [s.length, s.filter((e) => /^[\\w-]+: ([\\d,]+ left(, building)?|built|not counted by region)$/.test(e.title)).length, s.filter((e) => /%| of /.test(e.title + e.textContent)).length]; })()`);
        check("regions: each stage's segment says what's left, no share built", f[0] > 0 && f[1] === f[0] && !f[2], `${f[0]} segments, ${f[1]} saying what's left, ${f[2]} with a share`);
        // (A row under the mouse lights its region on the map, #685.)
        if (!PHONE) {
          await js(`(async () => { const L = document.querySelector(".rlist"); L.scrollTop = 0; L.scrollIntoView({ block: "start" }); L.dispatchEvent(new Event("scroll")); await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))); })()`);
          const row = await js(`(() => { const r = [...document.querySelectorAll(".rrow")].find((e) => { const q = e.getBoundingClientRect(); return document.elementFromPoint(q.left + 40, q.top + q.height / 2)?.closest(".rrow") === e; }); if (!r) return null; const b = r.getBoundingClientRect(); return [b.left + 40, b.top + b.height / 2, r.dataset.id]; })()`);
          if (row) {
            await mouse(row[0], row[1]);
            // (Outlined on the map only where the agent gave the region's outline: /api/regions.)
            const lit = await until(`document.querySelector(".rrow.lit")?.dataset.id === ${JSON.stringify(row[2])} && ${MAP}.dataset.held === "mr " + ${JSON.stringify(row[2])}`, 3000);
            check("regions: a row under the pointer lights its region on the map", lit >= 0, `${row[2]}, ${await js(`${MAP}.dataset.outlined`)} outlined`);
            const { data } = await page.send("Page.captureScreenshot", { format: "png" });
            writeFileSync(join(OUT, "chrome-regions-hover.png"), Buffer.from(data, "base64"));
            await mouse(2, 2);
          } else check("regions: a row under the pointer lights its region on the map", false, "no row");
        }
      }
      // (Jobs: the stages count done and left in each step's noun (#685, the one place a whole is
      // counted), as the agent says them ("1,234 of 2,000 z6 tiles", #846; an over-the-bound mark after
      // it, #897), with no job squares.)
      if (tab === "jobs") {
        await until(`!!document.querySelector(".panel:not([hidden]) .stages > .st")`, 10000);
        const j = await js(`(() => { const s = document.querySelector(".panel:not([hidden]) .stages"); if (!s) return null; const rows = [...s.querySelectorAll(":scope > .st")]; return [rows.length, s.querySelectorAll(".cells, .jb").length, rows.filter((r) => !/(done|left|to come)$|^[0-9,]+ of [0-9,]+ /.test(r.querySelector(".n")?.firstChild?.textContent || "")).map((r) => r.querySelector(".n")?.firstChild?.textContent).slice(0, 3)]; })()`);
        check("jobs: the stages count done and left, no job squares", j && j[0] > 0 && !j[1] && !j[2].length, j ? `${j[0]} steps, ${j[1]} squares; not done or left: ${j[2].join(" | ")}` : "no stages");
        await js(`document.querySelector(".panel:not([hidden]) .d-stages")?.scrollIntoView({ block: "start" })`);
        const { data } = await page.send("Page.captureScreenshot", { format: "png" });
        writeFileSync(join(OUT, "chrome-jobs-stages.png"), Buffer.from(data, "base64"));
        await js(`document.getElementById("tabpane").scrollTo(0, 0); window.scrollTo(0, 0)`);
      }
      // (No share of the whole outside the Jobs tab's stages (#685): no percentage, no "x of y" in
      // the header, the Overview or the map's legend.)
      if (tab === "overview") {
        const bad = await js(`[".verdict .say", ".panel:not([hidden]) .overview", "#mappane .wmap-lgs"].map((q) => document.querySelector(q)?.textContent || "").join(" | ").match(/\\d+ ?%|\\d[\\d,]* of [\\d,]+/g)`);
        check("overview: no share of a whole in the header, the Overview or the legend", !bad, (bad || []).slice(0, 3).join(", "));
      }
      // (Machines and NAS: every measure a chart over time, the same width (the owner's 04:33 ask,
      // #634): the NAS tab's rows are the Machines tab's, no gauge left. The lead answering is the
      // agent's own business: with none, the rows are hidden and the check says so.)
      const charts = `[...document.querySelectorAll(".panel:not([hidden]) .rate canvas")].filter((c) => c.getClientRects().length).map((c) => Math.round(c.getBoundingClientRect().width))`;
      if (tab === "machines") for (let i = 0; i < 5 && machineW == null; i++) { machineW = (await js(charts))[0] ?? null; if (machineW == null) await sleep(1000); }
      if (tab === "nas") {
        await sleep(2000);
        // (Each row its chart, however many measures the tab has.)
        const n = await js(`[${charts}, document.querySelectorAll(".panel:not([hidden]) .d-nas .rate").length, document.querySelectorAll(".panel:not([hidden]) .d-nas .cbar, .panel:not([hidden]) .d-nas .chips").length, document.querySelector(".panel:not([hidden]) .d-nas .lhead")?.textContent || "", [...document.querySelectorAll(".panel:not([hidden]) .d-nas .rate")].filter((r) => ![...r.querySelectorAll("canvas")].some((c) => c.getClientRects().length)).length]`);
        check("nas: every measure a chart, no gauges", n[1] > 0 && !n[4] && !n[2], `${n[1]} rows, ${n[4]} without a chart, ${n[2]} gauges; ${n[3].slice(0, 80)}`);
        check("nas: its charts as wide as the Machines tab's (±2 px: the cards' borders)", !n[0].length ? /asking|no live/.test(n[3]) : machineW != null && n[0].every((w) => Math.abs(w - machineW) <= 2), `${n[0].join(", ") || "none shown"} against ${machineW}`);
      }
      // (Activity: the websites' table ends in the robots.txt column, each row's cell a
      // state: n/a for an API's or data's host, else not checked yet, allowed or disallowed.)
      if (tab === "activity") {
        const r = await js(`(() => { const t = document.querySelector(".panel:not([hidden]) table.xhosts"); if (!t) return null; const rows = [...t.tBodies[0].rows]; return [[...t.tHead.rows[0].cells].at(-1).textContent, rows.length, rows.filter((tr) => !/^(n\\/a: API or data|not checked yet|(allowed|disallowed) \\(checked \\d\\d:\\d\\d\\))$/.test(tr.cells[tr.cells.length - 1].textContent)).length]; })()`);
        check("activity: the websites' last column is robots.txt, each row a state", r && r[0] === "robots.txt" && !r[2], r ? `${r[1]} rows, ${r[2]} without a state` : "no table");
      }
      await shot(`chrome-${tab}`);
      check(`${tab}: no console errors`, !errors.length, errors.slice(0, 3).join(" | ").slice(0, 300));
    }

    // The header's Pause, Freeze and Resume (#673): a press opens a confirmation and asks nothing;
    // Cancel asks nothing either; the confirmed one is pending at once (its words, disabled, the
    // header still saying what the build says), the page asks again each second so the state shows
    // within a few seconds of the lag, not at the next 10 s poll; then Resume the same way. The
    // asks go to this server's own /api/pause (never the pool's).
    {
      errors.length = 0;
      await show("overview");
      const until = async (expr, ms = 15000) => { const t0 = Date.now(); while (Date.now() - t0 < ms) { if (await js(expr).catch(() => false)) return Date.now() - t0; await sleep(50); } return -1; };
      const ctl = (text) => js(`(() => { const b = [...document.querySelectorAll(".verdict .ctl button")].find((e) => e.textContent.includes(${JSON.stringify(text)})); if (!b) return null; const r = b.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
      const pop = (text) => `[...document.querySelectorAll(".card-tip.pinned")].some((e) => e.querySelector(".ct")?.textContent.includes(${JSON.stringify(text)}))`;
      const inPop = (text) => js(`(() => { const b = [...document.querySelectorAll(".card-tip.pinned button")].find((e) => e.textContent === ${JSON.stringify(text)}); if (!b) return null; const r = b.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
      const posts = async () => +(await (await fetch(`http://127.0.0.1:${PORT}/__posts`)).text());
      const verdict = () => js(`document.querySelector(".verdict .say")?.textContent || ""`);
      // (A button tapped where it is: missing, a failed check, the run going on.)
      const press = async (find, text) => { const at = await find(text); if (at) await tap(...at); else check(`pause: the "${text}" button is there`, false, find === ctl ? "not in the header" : "not on the card"); };
      check("pause: the controls are there", (await until(`!!document.querySelector(".verdict .ctl button")`)) >= 0);
      const p0 = await posts();
      await press(ctl, "Pause at a safe point");
      check("pause: a press opens a confirmation and asks nothing", (await until(pop("Pause at a safe point?"))) >= 0 && (await posts()) === p0 && !/Paused/.test(await verdict()), `${await js(`document.querySelectorAll(".card-tip.pinned").length`)} cards; ${await posts()} vs ${p0} posts; ${await verdict()}; ${errors.join(" / ").slice(0, 300)}`);
      await shot("chrome-pause-confirm");
      await press(inPop, "Cancel");
      check("pause: Cancel closes it and asks nothing", (await until(`!document.querySelector(".card-tip.pinned")`)) >= 0 && (await posts()) === p0);
      await press(ctl, "Freeze now");
      check("pause: Freeze asks too", (await until(pop("Freeze every job now?"))) >= 0);
      check("pause: the card's focus is on Cancel", (await js(`document.activeElement?.textContent`)) === "Cancel");
      await js(`document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }))`);
      check("pause: Escape closes it and asks nothing", (await until(`!document.querySelector(".card-tip.pinned")`)) >= 0 && (await posts()) === p0);
      await press(ctl, "Freeze now");
      await until(pop("Freeze every job now?"));
      await sleep(900); // (a tap's own click on the veil within 800 ms is passed over)
      await tap(WIDTH - 12, 836);
      check("pause: a tap outside closes it and asks nothing", (await until(`!document.querySelector(".card-tip.pinned")`)) >= 0 && (await posts()) === p0);
      await press(ctl, "Pause at a safe point");
      await until(pop("Pause at a safe point?"));
      const t0 = Date.now();
      await press(inPop, "Pause");
      const shown = await until(`(() => { const b = document.querySelector(".verdict .ctl button.pending"); return !!b && b.disabled && b.textContent === "Pausing…" && !document.querySelector(".card-tip.pinned") && [...document.querySelectorAll(".verdict .ctl button")].every((x) => x.disabled); })()`, 2000);
      check("pause: the press is pending at once (its words, the controls disabled, the card gone)", shown >= 0 && Date.now() - t0 < 2000 && !/Paused/.test(await verdict()), `${shown} ms`);
      await shot("chrome-pause-pending");
      const settled = await until(`/Paused/.test(document.querySelector(".verdict .say")?.textContent || "") && !document.querySelector(".verdict .ctl button.pending") && [...document.querySelectorAll(".verdict .ctl button")].some((x) => x.textContent === "Resume" && !x.disabled)`, 9000);
      check("pause: the header says Paused within seconds of the build's state, not at the next 10 s poll", settled >= 0, `${Date.now() - t0} ms after the press, lag ${PAUSE_LAG} ms`);
      await press(ctl, "Resume");
      check("resume: a press opens a confirmation and asks nothing more", (await until(pop("Resume the build?"))) >= 0 && (await posts()) === p0 + 1);
      await shot("chrome-resume-confirm");
      const t1 = Date.now();
      await press(inPop, "Resume");
      check("resume: pending at once", (await until(`document.querySelector(".verdict .ctl button.pending")?.textContent === "Resuming…"`, 2000)) >= 0 && /Paused/.test(await verdict()));
      const back = await until(`!/Paused/.test(document.querySelector(".verdict .say")?.textContent || "") && [...document.querySelectorAll(".verdict .ctl button")].some((x) => x.textContent === "Pause at a safe point" && !x.disabled)`, 9000);
      check("resume: the header drops Paused within seconds", back >= 0, `${Date.now() - t1} ms after the press`);
      check("pause: no console errors", errors.length === 0, errors.slice(0, 2).join(" | "));
    }

    // Cards pin on a tap, unpin on a tap elsewhere (the Jobs tab's).
    await show("jobs");
    // (A schedule segment only with its middle in view: the rest of its week is out of its track.)
    const c = await at("[data-card]", ` && e.tagName !== "CANVAS" && ((x) => { const r = x.getBoundingClientRect(), t = x.closest(".track")?.getBoundingClientRect(); return !t || Math.abs((r.left + r.right) / 2 - (t.left + t.right) / 2) < t.width / 2 - 2; })(e)`);
    if (!c) check("jobs: a card pins on a tap", false, "nothing with a card shown");
    else {
      await tap(c[0], c[1]);
      check("jobs: a card pins on a tap", await js(`!!document.querySelector(".card-tip.pinned")`));
      await shot("chrome-card-pinned");
      const empty = await js(`(() => { for (let y = 120; y < innerHeight - 40; y += 20) for (let x = 6; x < 40; x += 8) { const e = document.elementFromPoint(x, y); if (e && !e.closest("[data-card], a, button, input, select, .card-tip, canvas")) return [x, y]; } return null; })()`);
      if (empty) await tap(...empty);
      check("jobs: the card unpins on a tap elsewhere", !(await js(`!!document.querySelector(".card-tip.pinned")`)), empty ? "" : "no empty spot found");
      const before = await js(`!!document.querySelector(".card-tip.pinned")`);
      await tap(c[0], c[1], 700);
      const lp = await js(`!!document.querySelector(".card-tip.pinned")`);
      console.log(`INFO jobs: a long-press on a card ${lp && !before ? "pins it" : "does nothing"}`);
      await js(`document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }))`);
    }

    // Task #659: the map's legend an item per step (a solo since #685), grouped by stage; the tile levels by pack type;
    // no display names (every stage, step and job label shown is the code's name).
    {
      errors.length = 0;
      const t = await js(`fetch("/api/steps", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" }).then((r) => r.json())`);
      const steps = new Set((t.steps || []).map((s) => s.id)), stages = (t.stages || []).map((g) => g.id);
      const tiled = (t.steps || []).filter((s) => !s.of && (["area", "z3", "tile", "z6", "z10"].includes(s.scope) || /-root$/.test(s.id))).map((s) => s.id);
      await show("overview");
      const lg = await js(`(() => { const box = document.querySelector("#mappane .wmap-steps"); if (!box) return null; return [...box.querySelectorAll(".lgg")].map((g) => ({ stage: g.dataset.stage, head: g.querySelector(".lg.stage")?.dataset.name, steps: [...g.querySelectorAll(".lg.step")].map((b) => [b.dataset.name, b.textContent]) })); })()`);
      const flat = (lg || []).flatMap((g) => g.steps.map(([id]) => id));
      const order = (lg || []).map((g) => stages.indexOf(g.stage));
      const misgrouped = (lg || []).flatMap((g) => g.steps.filter(([id]) => (t.steps.find((s) => s.id === id)?.stage || "") !== g.stage).map(([id]) => id));
      check("legend: an item per step, grouped by stage in the build's order", lg && lg.length > 1 && lg.every((g) => g.head === g.stage && g.steps.length) && tiled.every((id) => flat.includes(id)) && !misgrouped.length && order.every((k, i) => k >= 0 && (!i || k > order[i - 1])),
        lg ? `${lg.length} stages, ${flat.length} steps; missing ${tiled.filter((id) => !flat.includes(id)).join(", ") || "none"}; misgrouped ${misgrouped.join(", ") || "none"}` : "no step legend");
      check("legend: each step counted", (lg || []).every((g) => g.steps.every(([id, text]) => text === `${id} ${text.slice(id.length + 1)}` && /^[\d,]+$/.test(text.slice(id.length + 1)))), (lg || []).flatMap((g) => g.steps.map(([, x]) => x)).slice(0, 4).join(" | "));
      // (A step's item clicked: its solo held, its state kept; again, let go.)
      const flip = (sel) => js(`(() => { const b = [...document.querySelectorAll(${JSON.stringify(sel)})].find((e) => e.getClientRects().length); if (!b) return null; b.click(); return [...document.querySelectorAll(${JSON.stringify(sel)})].find((e) => e.getClientRects().length)?.getAttribute("aria-pressed"); })()`);
      const s1 = await flip(`.wmap-steps .lg.step[data-name="${flat[0]}"]`), s2 = await flip(`.wmap-steps .lg.step[data-name="${flat[0]}"]`);
      check("legend: a step's item holds its solo, again lets it go", s1 === "true" && s2 === "false", `${s1} then ${s2}`);
      const areas = await js(`[...([...document.querySelectorAll(".wmap-levels")].find((e) => e.getClientRects().length)?.querySelectorAll(".lg.level") || [])].map((b) => [b.dataset.name, getComputedStyle(b.querySelector("i")).borderTopWidth])`);
      check("legend: the tile levels by pack type, each its outline", areas.map((a) => a[0]).join() === "root,lo,hi,deep" && new Set(areas.map((a) => a[1])).size >= 2, areas.map((a) => `${a[0]} ${a[1]}`).join(", "));
      const big = await js(`[...document.querySelectorAll(".wmap-levels .lg.level")].filter((e) => e.getClientRects().length).map((e) => [e.dataset.name, +e.textContent.replace(/.*· /, "").replace(/,/g, "")]).sort((p, q) => q[1] - p[1])[0]`);
      const p0 = await pix();
      const a1 = await flip(`.wmap-levels .lg.level[data-name="${big[0]}"]`);
      await still();
      const p1 = await pix();
      const a2 = await flip(`.wmap-levels .lg.level[data-name="${big[0]}"]`);
      check("legend: a tile level's item hides its tiles", a1 === "false" && a2 === "true" && (big[1] === 0 || p1 !== p0), `${big[0]} (${big[1]} tiles): ${a1} then ${a2}, map ${p1 !== p0 ? "changed" : "unchanged"}`);
      check("map: no \"Show tile areas\" radio left", !(await js(`[...document.querySelectorAll(".wmap-filters")].some((e) => /Show tile areas/.test(e.textContent))`)));
      // (Every label of a stage, step or job: the code's name. The legend's, the strip's stage cards,
      // the Jobs tab's stage and step rows, the schedule's legend, each running job on the Machines tab.)
      const names = await js(`({ legend: [...document.querySelectorAll("#mappane .wmap-legend .lg[data-name]")].map((b) => b.dataset.name), legendText: [...document.querySelectorAll(".wmap-steps .lg.step")].map((b) => b.textContent.split(" ")[0]), strip: [...document.querySelectorAll(".strip > i[data-card]")].map((e) => e.dataset.card.slice(2)) })`);
      await show("jobs");
      Object.assign(names, await js(`(() => { const txt = (e) => e.textContent.replace(" ⇄", "").trim(); return { stageRows: [...document.querySelectorAll(".stages > .sh .title")].map(txt), stepRows: [...document.querySelectorAll(".stages > .st .title")].map(txt), schedule: [...document.querySelectorAll(".sched .legend > .lgi")].map(txt) }; })()`));
      await show("machines");
      names.jobs = await js(`[...document.querySelectorAll(".mc .job .what")].map((e) => [...e.childNodes].filter((n) => n.nodeType === 3).map((n) => n.textContent).join("").trim()).filter((x) => x && !/^(Waiting|Nothing|Paused|This Mac)/.test(x))`);
      const area = new Set(["root", "lo", "hi", "deep"]);
      // (A job an older app runs, taken over at an update (the status's `old_app`), may be of a
      // step this app no longer has, e.g. terrain-z8 after #670: its name is that app's code's.)
      const sw = await js(`fetch("/api/swarm", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" }).then((r) => r.json()).catch(() => ({}))`);
      const oldJobs = new Set(JSON.stringify(sw).match(/"old_app":\[[^\]]*\]/g)?.flatMap((m) => [...m.matchAll(/"job":"([^" ]+)/g)].map((x) => x[1])) || []);
      const bad = [
        ...names.legend.filter((x) => !steps.has(x) && !stages.includes(x) && !area.has(x)).map((x) => `legend ${x}`), ...names.legendText.filter((x) => !steps.has(x)).map((x) => `legend ${x}`),
        ...names.strip.filter((x) => !stages.includes(x)).map((x) => `strip ${x}`), ...names.stageRows.filter((x) => !stages.includes(x)).map((x) => `stage row ${x}`), ...names.stepRows.filter((x) => !steps.has(x)).map((x) => `step row ${x}`),
        ...names.schedule.filter((x) => !stages.includes(x)).map((x) => `schedule ${x}`), ...names.jobs.filter((x) => !steps.has(x.split(" ")[0]) && !oldJobs.has(x.split(" ")[0])).map((x) => `Machines job ${x}`),
      ];
      const shown = Object.values(names).reduce((k, v) => k + v.length, 0);
      check("no display names: every stage, step and job label is the code's name", shown > 0 && !bad.length, `${shown} labels; not a code name: ${bad.slice(0, 5).join(" | ") || "none"}`);
      // The Jobs tab's cards: a step's (hovered by a mouse on a desktop, pinned by a tap on a phone),
      // then a job's in the schedule: the map cards' layout and width (#794: head, stat tiles, rows, a foot; a world map of its tiles); ≤ 50svh, off the pointer's line (#627).
      await show("jobs");
      // (`keep`: a phone's pinned card left open for the caller to read and shoot, then close.)
      const card = async (sel, where = "", point = null, keep = false) => {
        const p = point || (sel && (await at(sel, where)));
        if (!p) return null;
        if (PHONE) await tap(p[0], p[1]);
        else await mouse(p[0], p[1]);
        await until(`[...document.querySelectorAll(".card-tip")].some((e) => e.getClientRects().length && !e.hidden)`, 2000);
        const r = await js(`(() => { const t = [...document.querySelectorAll(".card-tip")].find((e) => e.getClientRects().length && !e.hidden); if (!t) return null; const b = t.getBoundingClientRect(), m = t.querySelector(".tc-map"); return { wide: !!t.querySelector(".tc-head.wide"), parts: [".tc-sw", ".tc-kick", ".tc-title", ".cstats", ".ckv", ".tc-foot"].filter((s) => !t.querySelector(s)), title: t.querySelector(".tc-title")?.textContent, kick: t.querySelector(".tc-kick")?.textContent, w: Math.round(b.width), top: b.top, bottom: b.bottom, h: b.height, max: innerHeight / 2, map: m ? Math.round(m.getBoundingClientRect().width) : 0 }; })()`);
        if (PHONE && !keep) await js(`document.querySelector(".card-tip.pinned .x")?.click()`);
        return { ...(r || { none: true }), y: p[1] };
      };
      const wide = Math.min(560, WIDTH - 16);
      const sc = await card(".stages > .st .title");
      check("jobs card: a step's (head, stat tiles, rows, foot; twice as wide)", sc && sc.wide && !sc.parts.length && steps.has(sc.title) && Math.abs(sc.w - wide) <= 2, sc ? `${sc.kick} / ${sc.title}, ${sc.w} px; missing ${sc.parts.join(" ") || "none"}` : "no step row");
      if (sc && !PHONE) check("jobs card: off the pointer's line, ≤ 50svh (#627)", (sc.top >= sc.y || sc.bottom <= sc.y) && sc.h <= sc.max + 1, `${Math.round(sc.top)}–${Math.round(sc.bottom)}, pointer ${Math.round(sc.y)}`);
      // (A job of a step whose targets are tiles, in the schedule (running, else ran): its map
      // drawn. The past jobs come with the history read further back: waited for, up to 20 s. None
      // then: an INFO only when the last 6 h of the history has no such job's end either (the live
      // build's state), else a FAIL.)
      // (Drawn on the tracks' canvases: found by the timeline's own spots, timeline.js.)
      const jobs = `(document.querySelector(".panel:not([hidden]) .sched .lanewrap")?.spots?.(["running", "past"]) || []).reverse()`;
      await until(`${jobs}.length > 0`, 20000);
      let jc = null;
      const nJobs = await js(`${jobs}.length`);
      // (#1105) A job there is a link to its page: under the pointer, a real link over it (a tap
      // opens it in a new tab, so a phone's job cards aren't read by tapping them).
      if (nJobs) {
        const link = await js(`(() => { const w = document.querySelector(".panel:not([hidden]) .sched .lanewrap"); w.scrollIntoView({ block: "center" }); for (const s of ${jobs}.slice(0, 30)) { const e = document.elementFromPoint(s.x, s.y); e?.dispatchEvent(new PointerEvent("pointermove", { clientX: s.x, clientY: s.y, pointerType: "mouse", bubbles: true })); const a = w.querySelector("a.seglink:not([hidden])"); if (a) return [a.getAttribute("href"), a.target]; } return null; })()`);
        if (!link) console.log("INFO jobs: no job in view has a page (packed, or from before job ids)");
        else check("jobs: a job in the schedule links to its page, in a new tab (#1105)", /^job\/\d+-\d+$/.test(link[0]) && link[1] === "_blank", link.join(" "));
        if (!PHONE) await mouse(2, 2);
      }
      for (let k = 0; k < (PHONE ? 0 : Math.min(nJobs, 15)); k++) {
        const c = await card(null, "", await js(`(() => { document.querySelector(".panel:not([hidden]) .sched .lanewrap").scrollIntoView({ block: "center" }); const s = ${jobs}[${k}]; return s ? [s.x, s.y] : null; })()`));
        if (!PHONE) await mouse(2, 2);
        if (c && !c.none && c.map > 0) { jc = c; break; }
      }
      if (PHONE) console.log("INFO jobs card: a phone's tap on a job opens its page; its card is a mouse's (#1105)");
      const ended = jc || PHONE ? 0 : await js(`(async () => { const tail = await fetch("/api/history", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" }).then((r) => r.json()); const h = await fetch("/api/history", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ since: Math.max(0, (tail.seq || 0) - 5000), max: 5000 }) }).then((r) => r.json()); const from = Date.now() / 1000 - 6 * 3600; return (h.events || []).filter((e) => ["end", "done"].includes(e.kind) && e.ok !== false && e.t >= from && ${JSON.stringify(tiled)}.includes(e.step)).length; })()`);
      if (PHONE) { /* (said above) */ } else if (!jc && !ended) console.log("INFO jobs card: no finished or running job of a tiled step in the last 6 h (the live build's state), its map not checked");
      else if (!jc) check("jobs card: a job's named as the code names it, a world map of its tiles, the map cards' layout (#794)", false, `the history has ${ended} finished jobs of tiled steps in 6 h, none shown in 20 s`);
      else if (jc.none) check("jobs card: a job's named as the code names it, a world map of its tiles, the map cards' layout (#794)", false, "no card shown on a job's box");
      else check("jobs card: a job's named as the code names it, a world map of its tiles, the map cards' layout (#794)", !jc.wide && jc.w <= 282 && steps.has(String(jc.title).split(/[ :]/)[0]) && jc.map > 0 && jc.map <= 280, `${jc.kick} / ${jc.title}, map ${jc.map} px`);
      // (#834) A job to come of a tiled step, as a job that ran: its targets named and listed, a
      // world map of them (the forecast's run of the scheduler's grants: one job a run, the next
      // hours; `/api/tocome`'s runs). Its card shot as it shows (chrome-job-to-come.png).
      const next = `(document.querySelector(".panel:not([hidden]) .sched .lanewrap")?.spots?.(["next"]) || [])`;
      let nc = null, dc = null;
      const nNext = await js(`${next}.length`);
      // (A drop looked for further: its run may sit behind a lane of many jobs.)
      for (let k = 0; k < Math.min(nNext, 200) && ((!nc && k < 40) || !dc); k++) {
        const c = await card(null, "", await js(`(() => { document.querySelector(".panel:not([hidden]) .sched .lanewrap").scrollIntoView({ block: "center" }); const s = ${next}[${k}]; return s ? [s.x, s.y] : null; })()`), true);
        // (#837) A drop to come (forecast::Stretch::drop: a run of drops, packs dropped, nothing
        // built): its own kicker and a "does" row, shot as it shows (chrome-drop-to-come.png).
        if (!dc && c && !c.none && /drop to come/.test(c.kick || "")) {
          dc = { ...c, does: await js(`[...document.querySelectorAll(".card-tip")].find((e) => e.getClientRects().length && !e.hidden)?.textContent.includes("reads and builds nothing") || false`) };
          const b = await js(`(() => { const t = [...document.querySelectorAll(".card-tip")].find((e) => e.getClientRects().length && !e.hidden); const r = t.getBoundingClientRect(); return [r.left, r.top, r.width, r.height]; })()`);
          const { data } = await page.send("Page.captureScreenshot", { format: "png", clip: { x: b[0], y: b[1], width: b[2], height: b[3], scale: 1 } });
          writeFileSync(join(OUT, "chrome-drop-to-come.png"), Buffer.from(data, "base64"));
        }
        if (!nc && k < 40 && c && !c.none && c.map > 0 && /job to come/.test(c.kick || "")) {
          nc = { ...c, chips: await js(`[...document.querySelectorAll(".card-tip")].find((e) => e.getClientRects().length && !e.hidden)?.querySelectorAll(".chips > *, .tc-chips > *").length || 0`) };
          const b = await js(`(() => { const t = [...document.querySelectorAll(".card-tip")].find((e) => e.getClientRects().length && !e.hidden); const r = t.getBoundingClientRect(); return [r.left, r.top, r.width, r.height]; })()`);
          const { data } = await page.send("Page.captureScreenshot", { format: "png", clip: { x: b[0], y: b[1], width: b[2], height: b[3], scale: 1 } });
          writeFileSync(join(OUT, "chrome-job-to-come.png"), Buffer.from(data, "base64"));
        }
        if (PHONE) await js(`document.querySelector(".card-tip.pinned .x")?.click()`);
        else await mouse(2, 2);
      }
      // (The forecast's jobs to come by step, as /api/tocome names its runs: a job of an untiled step,
      // names-todo or inputs, has no tiles for a map.)
      const comeTiled = nNext && (await js(`fetch("/api/tocome", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" }).then((r) => r.json()).then((a) => (a.runs || []).flat().map((n) => String(n).split(" ")[0]).filter((x) => ${JSON.stringify(tiled)}.includes(x)).length, () => -1)`));
      if (!nNext) console.log("INFO jobs card: no job to come in the forecast (the live build's state)");
      else if (!comeTiled) console.log("INFO jobs card: no job to come of a tiled step in the forecast (the live build's state): a job to come's map not checked");
      else check("jobs card: a job to come names its targets, a world map of them (#834)", !!nc && steps.has(String(nc.title).split(/[ :]/)[0]) && nc.title.includes("/"), nc ? `${nc.kick} / ${nc.title}, map ${nc.map} px` : `none of ${Math.min(nNext, 40)} jobs to come shows a map of its tiles`);
      if (dc) check("jobs card: a drop to come says it's a drop, its step as the code names it (#837)", dc.does && steps.has(String(dc.kick).split(" ")[0]), `${dc.kick} / ${dc.title}`);
      else console.log("INFO jobs card: no drop to come in the forecast (the live build's state)");
      if (!PHONE) await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 2, y: 2 });
      check("#659: no console errors", !errors.length, errors.slice(0, 3).join(" | ").slice(0, 300));
    }

    // The Overview's strip of the queue's stages: a tap on a segment pins the stage card.
    await show("overview");
    // (The strip comes with the lead's forecast: waited for, up to 10 s; none with nothing queued.)
    await until(`!!document.querySelector(".strip > i[data-card]")`, 10000);
    const seg = await at(".strip > i[data-card]");
    if (!seg) console.log("INFO overview: no stage with work left in the queue (the live build's state): the strip's card not checked");
    else {
      await tap(seg[0], seg[1]);
      check("overview: a stage-bar segment pins its card on a tap", (await until(`!!document.querySelector(".card-tip.pinned")`, 2000)) >= 0);
      await js(`document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }))`);
    }

    // The Overview's world map: a tap pins the card of the stack under it at once, the next tap
    // (the card let go between: a pinned card is modal, #627) the next spot's (#615: Mobile Safari
    // pinned nothing, then the tap before's), and a tap off the map pins nothing. (The stacks
    // found as a mouse names them in the canvas's data-also.)
    await show("overview");
    const spots = await js(`(() => { const c = ${MAP}; c.scrollIntoView({ block: "center" }); const r = c.getBoundingClientRect(); const out = []; for (let i = 1; i < 20 && out.length < 2; i++) for (let j = 1; j < 12 && out.length < 2; j++) { const x = r.left + r.width * i / 20, y = r.top + r.height * j / 12; if (document.elementFromPoint(x, y) !== c) continue; c.dispatchEvent(new PointerEvent("pointermove", { clientX: x, clientY: y, pointerType: "mouse", bubbles: true })); const also = c.dataset.also; if (also && !out.some((o) => o[2] === also)) out.push([x, y, also]); } c.dispatchEvent(new PointerEvent("pointerleave", { pointerType: "mouse" })); return out; })()`);
    if (spots.length < 2) check("overview: a tap on the map pins its stack's card", false, "fewer than two spots with something under them");
    else {
      const pinned = () => js(`document.querySelector(".card-tip.pinned .tc-sec") ? [...document.querySelectorAll(".card-tip.pinned .tc-sec")].length + " " + document.querySelector(".card-tip.pinned .tc-title")?.textContent : null`);
      const results = [];
      // (Taps apart by more than a double tap's time: two quick ones zoom.)
      for (const [x, y, also] of spots) { await tap(x, y); results.push([await pinned(), also]); await js(`document.querySelector(".card-tip.pinned .x")?.click()`); await sleep(500); }
      const ok = results.every(([p, also]) => p && +p.split(" ")[0] === Math.min(8, also.split("|").length) && (!also.startsWith("mt ") || p.endsWith(also.split("|")[0].split(" ").pop())));
      check("overview: a tap on the map pins its stack's card, each tap its own", ok, results.map(([p, a]) => `${p} for ${a.slice(0, 60)}`).join(" | "));
      await tap(spots[0][0], spots[0][1]);
      await shot("chrome-map-pinned");
      // (Modal: under the pinned card a veil; a swipe on it scrolls nothing behind, a tap on it only
      // lets the card go.)
      const veiled = await js(`(() => { const v = document.querySelector(".card-veil"), c = document.querySelector(".card-tip.pinned"); if (!v || !c) return null; const r = c.getBoundingClientRect(); const x = r.left > 60 ? 20 : innerWidth - 20, y = innerHeight - 60; return [x, y, document.elementFromPoint(x, y) === v]; })()`);
      if (!veiled) check("overview: a pinned card's veil blocks a scroll behind it", false, "no veil under the pinned card");
      else {
        const y0 = await js("scrollY");
        await drag(veiled[0], veiled[1], 0, -200);
        await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: veiled[0], y: veiled[1], deltaX: 0, deltaY: 400 });
        await sleep(300);
        const y1 = await js("scrollY"), still = !!(await pinned());
        check("overview: a pinned card's veil blocks a scroll behind it", veiled[2] && y1 === y0 && still, `veil on top ${veiled[2]}, scrolled ${y0} → ${y1}, card ${still ? "kept" : "gone"}`);
        await tap(veiled[0], veiled[1]);
        check("overview: a tap on the veil only lets the card go", !(await pinned()) && !(await js(`!!document.querySelector(".card-veil")`)) && (await js("scrollY")) === y0);
      }
      const off = await js(`(() => { for (let y = 120; y < innerHeight - 40; y += 20) for (let x = 6; x < 40; x += 8) { const e = document.elementFromPoint(x, y); if (e && !e.closest("[data-card], a, button, input, select, label, .card-tip, canvas")) return [x, y]; } return null; })()`);
      if (off) await tap(...off);
      check("overview: a tap off the map pins nothing", off && !(await pinned()), off ? "" : "no empty spot found");
      // (The whole map again, as the pinch below starts from it.)
      await js(`[...document.querySelectorAll(".wmap-ctl")].find((e) => e.getClientRects().length).lastChild.click()`);
    }

    // A mouse over the Overview's map: the following card never catches the pointer, every item
    // in the stack is outlined, and leaving the map (out of the window too) lets the card go (#627).
    {
      const c = `[...document.querySelectorAll("canvas.wmap")].find((e) => e.getClientRects().length)`;
      const spot = await js(`(() => { const c = ${c}; c.scrollIntoView({ block: "center" }); const r = c.getBoundingClientRect(); for (let i = 1; i < 20; i++) for (let j = 1; j < 12; j++) { const x = r.left + r.width * i / 20, y = r.top + r.height * j / 12; if (document.elementFromPoint(x, y) !== c) continue; c.dispatchEvent(new PointerEvent("pointermove", { clientX: x, clientY: y, pointerType: "mouse", bubbles: true })); const also = c.dataset.also || ""; if (also.split("|").length > 1) return [x, y]; } return null; })()`);
      if (!spot) check("overview: a mouse's card and outlines on the map", false, "no spot with two or more under it");
      else {
        // (After the scroll to it has landed: a scroll lets a following card go.)
        await js('document.querySelector(".card-tip.pinned .x")?.click()');
        await sleep(400);
        await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: spot[0] + 1, y: spot[1] });
        await sleep(300);
        const st = await js(`(() => { const c = ${c}, t = document.querySelector(".card-tip:not(.pinned):not([hidden])"); if (!t) return null; const r = t.getBoundingClientRect(); const x = r.left + Math.min(20, r.width / 2), y = r.top + Math.min(20, r.height / 2); return { stack: c.dataset.also.split("|").length, outlined: +c.dataset.outlined, pe: getComputedStyle(t).pointerEvents, through: !t.contains(document.elementFromPoint(x, y)), x, y }; })()`);
        check("overview: a following card never catches the pointer", st && st.pe === "none" && st.through, st ? `pointer-events ${st.pe}, under it ${st.through ? "what's behind" : "the card"}` : "no card shown");
        check("overview: every item in the stack is outlined", st && st.outlined === st.stack, st ? `${st.outlined} outlined of ${st.stack}` : "no card shown");
        // (Seen, not only marked hidden: the map's card is laid out by a rule of its own, which once
        // outranked [hidden] and kept it up, #627.)
        const seen = () => js(`[...document.querySelectorAll(".card-tip:not(.pinned)")].some((t) => t.getClientRects().length)`);
        const mouse = async (x, y) => { await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y }); await sleep(250); };
        const empty = await js(`(() => { for (let y = 60; y < innerHeight - 20; y += 10) for (let x = 6; x < innerWidth - 6; x += 10) { const e = document.elementFromPoint(x, y); if (e && !e.closest("[data-card], a, button, input, select, label, canvas, .card-tip")) return [x, y]; } return null; })()`);
        if (empty) await mouse(...empty);
        check("overview: the card goes on leaving the map", empty && !(await seen()) && (await js(`+${c}.dataset.outlined`)) === 0, empty ? "" : "no empty spot found");
        // (Out of the window: a pointerout to nowhere, as the browser sends one.)
        await mouse(spot[0], spot[1]);
        await js(`(() => { const c = ${c}; c.dispatchEvent(new PointerEvent("pointerout", { pointerType: "mouse", bubbles: true, relatedTarget: null })); c.dispatchEvent(new PointerEvent("pointerleave", { pointerType: "mouse" })); })()`);
        check("overview: the card goes on leaving the window", !(await seen()));
        // (A card's element, the stage bar's segment: on it, then off it.)
        const strip = await js(`[...document.querySelectorAll(".strip > i")].some((e) => e.getClientRects().length)`);
        const seg = await js(`(() => { const e = [...document.querySelectorAll("[data-card]:not(canvas)")].find((e) => e.getClientRects().length && e.getBoundingClientRect().width > 4); if (!e) return null; e.scrollIntoView({ block: "center" }); const r = e.getBoundingClientRect(), x = r.left + r.width / 2, y = r.top + r.height / 2; return document.elementFromPoint(x, y)?.closest("[data-card]") === e ? [x, y] : null; })()`);
        await sleep(300);
        const off = seg && (await js(`(() => { for (let y = 20; y < innerHeight - 20; y += 10) for (let x = 6; x < innerWidth - 6; x += 10) { const e = document.elementFromPoint(x, y); if (e && !e.closest("[data-card], a, button, input, select, label, canvas, .card-tip")) return [x, y]; } return null; })()`));
        // (On the Overview the only such elements are the stage bar's segments, there with work queued:
        // an idle build shows none. A segment shown with no card on it fails.)
        if (!seg && !strip) console.log("INFO overview: no stage bar shown, no stage with work queued (the live build's state): a card's leaving its element not checked");
        else if (!seg) check("overview: a card goes on leaving its element", false, "a stage bar shown, no segment of it carrying a card");
        else if (off) { await mouse(...seg); const on = await seen(); await mouse(...off); check("overview: a card goes on leaving its element", on && !(await seen()), on ? "" : "no card shown on it"); }
        else check("overview: a card goes on leaving its element", false, "no empty spot found");
        // (A tall card, the pointer near the window's bottom, then near its top: wholly above or
        // below the pointer's line, never across it, and no taller than 50svh.)
        for (const [where, frac] of [["bottom", 0.85], ["top", 0.15]]) {
          // (A page that scrolls (a phone's) brings the spot there; one that doesn't (beside the
          // tabs, #685) has a spot with a stack nearest that height found instead.)
          const at = await js(`(() => { const c = ${c}; if (getComputedStyle(document.body).overflow !== "hidden") { c.scrollIntoView({ block: "center" }); const ax = ${spot[0]}, ay = ${spot[1]} + scrollY; scrollTo(0, ay - innerHeight * ${frac}); const y = ay - scrollY; return y > c.getBoundingClientRect().top && y < c.getBoundingClientRect().bottom ? [ax, y] : null; }
            const r = c.getBoundingClientRect(), want = innerHeight * ${frac}; let best = null;
            for (let i = 1; i < 30; i++) for (let j = 1; j < 30; j++) { const x = r.left + r.width * i / 30, y = r.top + r.height * j / 30; if (document.elementFromPoint(x, y) !== c) continue; c.dispatchEvent(new PointerEvent("pointermove", { clientX: x, clientY: y, pointerType: "mouse", bubbles: true })); if ((c.dataset.also || "").split("|").length > 1 && (!best || Math.abs(y - want) < Math.abs(best[1] - want))) best = [x, y]; }
            c.dispatchEvent(new PointerEvent("pointerleave", { pointerType: "mouse" })); return best && Math.abs(best[1] - want) < innerHeight * 0.2 ? best : null; })()`);
          if (!at) { console.log(`INFO overview: no spot with a stack near the ${where} of the window: the card's place there not checked`); continue; }
          await js("new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))");
          await mouse(at[0] + 1, at[1]);
          await until(`[...document.querySelectorAll(".card-tip:not(.pinned)")].some((t) => t.getClientRects().length)`, 2000);
          const t = await js(`(() => { const t = [...document.querySelectorAll(".card-tip:not(.pinned)")].find((t) => t.getClientRects().length); if (!t) return null; const r = t.getBoundingClientRect(); return { top: r.top, bottom: r.bottom, h: r.height, max: innerHeight / 2 }; })()`);
          check(`overview: a card near the ${where} stays off the pointer's line, ≤ 50svh`, t && (t.top >= at[1] || t.bottom <= at[1]) && t.h <= t.max + 1, t ? `card ${Math.round(t.top)}–${Math.round(t.bottom)}, pointer ${Math.round(at[1])}, max ${Math.round(t.max)}` : "no card shown");
        }
      }
    }

    // The world map: a pinch zooms, then a one-finger sideways drag pans (fitted, the map has no
    // room to pan sideways); the canvas's pixels change, the page stays put.
    {
      await show("overview");
      const m = await js(`(() => { const c = ${MAP}; if (!c) return null; c.scrollIntoView({ block: "center" }); const r = c.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2, r.width, r.height]; })()`);
      check("world map shown", !!m);
      if (m) {
        const y0 = await js("scrollY");
        // (The map's own say: its touch-action turns "none" only once zoomed in past the fit.)
        const wasZoomed = await js(`${MAP}.style.touchAction === "none"`);
        await pinch(m[0], m[1], 20, 80);
        const zoomedNow = await js(`${MAP}.style.touchAction === "none"`);
        check("the world map zooms with a pinch", !wasZoomed && zoomedNow && (await js("scrollY")) === y0, `zoomed before ${wasZoomed}, after ${zoomedNow}`);
        // (A redraw of its own, tiles fading in after the zoom, would pass a pixel compare: held still first.)
        const held = (await still()) >= 0, b = await pix();
        await drag(m[0] + m[2] * 0.25, m[1], -m[2] * 0.3, 0);
        check("the world map pans with a drag", held && b !== (await pix()) && (await js("scrollY")) === y0, held ? "" : "the map kept fading in: the pan can't be told");
        await shot("chrome-map-moved");
        await js(`document.querySelector("#mappane .wmap-ctl").lastChild.click()`);
      }
    }

    // Every filter and legend item under the map clicked, focused as a click leaves it: the map
    // still there, sized, drawn (#627: a focused checkbox kept the old part, the map's element gone with it).
    {
      await show("overview");
      const inputs = `[...document.querySelectorAll("#mappane .wmap-filters input:not([type=text]), #mappane .wmap-legend button")]`;
      const count = await js(`${inputs}.length`);
      const bad = [];
      for (let i = 0; i < count; i++) {
        const what = await js(`(() => { const el = ${inputs}[${i}]; if (!el) return null; const t = el.closest("label")?.textContent || el.textContent; el.focus(); el.click(); return t; })()`);
        await still();
        const state = await js(`(() => { const c = ${MAP}; if (!c) return "gone"; const r = c.getBoundingClientRect(); if (r.width < 50 || r.height < 50 || !c.width) return "zero size"; const d = c.getContext("2d").getImageData(0, 0, c.width, c.height).data; for (let j = 4; j < d.length; j += 4 * 97) if (d[j] !== d[0] || d[j + 1] !== d[1] || d[j + 2] !== d[2]) return ""; return "blank"; })()`);
        if (state) bad.push(`${what}: ${state}`);
      }
      // (Back as they were: the defaults.)
      await js(`localStorage.clear()`);
      check("map: it stays drawn through every filter and legend item", count > 0 && !bad.length, count ? bad.slice(0, 4).join("; ") || `${count} clicked` : "no filters shown");
    }

    // The panels' split (#685): at phone width one under the other, the map first, no bar; at a
    // desktop's width side by side, 2:1 at first, the bar dragged by a mouse, a double click back to 2:1.
    if (NARROW) check("split: stacked at phone width, the map over the tabs, no bar", await js(`(() => { const m = document.getElementById("mappane").getBoundingClientRect(), t = document.getElementById("tabpane").getBoundingClientRect(); return !document.getElementById("splitbar").getClientRects().length && m.bottom <= t.top + 1 && Math.abs(m.width - t.width) < 2; })()`));
    await page.send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 900, deviceScaleFactor: 2, mobile: false });
    {
      await js(`localStorage.removeItem("split"); document.getElementById("splitbar").dispatchEvent(new MouseEvent("dblclick"))`);
      const shown = await until(`document.getElementById("splitbar").getClientRects().length > 0`, 3000);
      const share = `(() => { const m = document.getElementById("mappane").getBoundingClientRect(), t = document.getElementById("tabpane").getBoundingClientRect(); return Math.round(m.width / (m.width + t.width) * 1000) / 1000; })()`;
      const s0 = await js(share);
      check("split: side by side at 1280 px, 1:1 at first", shown >= 0 && Math.abs(s0 - 1 / 2) < 0.02, `map ${s0} of the width`);
      const b = await js(`(() => { const r = document.getElementById("splitbar").getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
      if (PHONE) await drag(b[0], b[1], -200, 0);
      else { await mouse(b[0], b[1]); await mouse(b[0], b[1], "mousePressed"); for (let i = 1; i <= 8; i++) await mouse(b[0] - 25 * i, b[1]); await mouse(b[0] - 200, b[1], "mouseReleased"); }
      const moved = await until(`${share} < ${s0 - 0.1}`, 2000);
      check("split: its bar drags", moved >= 0 && (await js(`+JSON.parse(localStorage.getItem("split"))`)) < s0, `map ${await js(share)} of the width`);
      await js(`document.getElementById("splitbar").dispatchEvent(new MouseEvent("dblclick"))`);
      check("split: a double click puts it back to 1:1", (await until(`Math.abs(${share} - 1 / 2) < 0.02`, 2000)) >= 0);
    }
    await page.send("Emulation.setDeviceMetricsOverride", PHONE ? { width: WIDTH, height: 844, deviceScaleFactor: 3, mobile: true } : { width: WIDTH, height: 900, deviceScaleFactor: 2, mobile: false });
    await until(`document.documentElement.clientWidth === ${WIDTH}`, 3000);

    // The Jobs schedule's timeline (#787): one finger sideways moves it, two fingers' pinch zooms
    // it, the page staying put; no "Show past tasks" dropdown.
    await show("jobs");
    check("jobs: no schedule dropdown", !(await js(`!!document.querySelector(".sched select")`)));
    const lw = await at(".sched .lanewrap");
    if (!lw) check("jobs: the schedule's timeline", false, "not shown");
    else {
      const tf = `[...document.querySelectorAll(".sched .axis > span")].map((s) => s.style.left).join(" ")`;
      const y0 = await js("scrollY"), t0 = await js(tf);
      await drag(lw[0], lw[1], 120, 0);
      const t1 = await js(tf);
      check("jobs: the schedule pans with one finger sideways", t1 !== t0 && (await js("scrollY")) === y0, `${t0} → ${t1}`);
      const span = `document.querySelector(".sched .axis").textContent`;
      const a0 = await js(span);
      await pinch(lw[0], lw[1], 20, 80);
      await sleep(400);
      check("jobs: the schedule zooms with a pinch", (await js(span)) !== a0 && (await js("scrollY")) === y0, `axis ${a0} → ${await js(span)}`);
    }

    // Settings fields (Machines): a tap focuses each without the page jumping. Never pressed Set.
    // (The fields come with the Macs' /api/settings answers, asked when the tab shows: waited
    // for, up to 10 s, rather than a fixed pause a slow answer outlasts.)
    await show("machines");
    let n = 0;
    for (let t = 0; t < 40 && !n; t++) { n = await js(`document.querySelectorAll('.panel[data-tab="machines"] input:not([type=checkbox]):not([type=radio])').length`); if (!n) await sleep(250); }
    let bad = [];
    for (let i = 0; i < Math.min(n, 4); i++) {
      const r = await js(`(() => { const el = document.querySelectorAll('.panel[data-tab="machines"] input:not([type=checkbox]):not([type=radio])')[${i}]; el.scrollIntoView({ block: "center" }); const b = el.getBoundingClientRect(); return [b.left + Math.min(20, b.width / 2), b.top + b.height / 2]; })()`);
      const y0 = await js("scrollY");
      await tap(...r);
      const [foc, y1] = await js(`[document.activeElement === document.querySelectorAll('.panel[data-tab="machines"] input:not([type=checkbox]):not([type=radio])')[${i}], scrollY]`);
      if (!foc || Math.abs(y1 - y0) > 2) bad.push(`field ${i + 1}: focused ${foc}, moved ${Math.round(y1 - y0)} px`);
      await js("document.activeElement?.blur()");
    }
    check("machines: settings fields focus on a tap without a jump", n > 0 && !bad.length, n ? bad.join("; ") || `${Math.min(n, 4)} of ${n} tried` : "no fields shown");
    await limitChecks({ js, at, touch, tap, page, check, shot, PHONE });
    if (JOB_ID) await jobPage({ js, tap, pinch, mouse, page, check, shot, until, errors });
    if (cors) console.log(`INFO ${cors} failed calls to the other Macs (CORS refused this test origin, or away; not counted)`);
    page.close();
  } catch (e) {
    if (!e.done) check("the run", false, e.message);
  } finally {
    await chrome.close();
    srv.close();
  }
  const failed = results.filter((r) => !r.ok).length;
  console.log(`${failed ? "FAIL" : "PASS"}: ${results.length - failed} of ${results.length} checks; screenshots in ${OUT}`);
  process.exit(failed ? 1 : 0);
}

// The page's settings writes recorded, never sent (see the server's note).
function stub() {
  return `(() => {
  const real = window.fetch.bind(window);
  window.__posted = [];
  window.fetch = (u, o = {}) => {
    // (Anything but a bare read to a /api/settings (or an older app's /work/settings) is recorded
    // and sent as one: a Request object, a body not JSON, a trailing slash; this test's server
    // refuses a write to its own Mac besides.)
    const url = typeof u === "string" || u instanceof URL ? String(u) : u.url;
    if (/\\/(api|work)\\/settings\\/?$/.test(new URL(url, location.href).pathname) && (typeof u === "object" && !(u instanceof URL) || (o.body != null && String(o.body).trim() !== "{}"))) {
      let b = o.body;
      try { b = JSON.parse(o.body); } catch {}
      window.__posted.push({ url, body: b });
      return real(url, { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}", signal: o.signal });
    }
    return real(u, o);
  };
})();`;
}

// The limits on the Machines tab's charts (#612): the own Mac's memory line long-pressed and dragged
// sets it (recorded by stub(), not sent), Escape gives a drag up, the ✎'s editor sets and cancels, the
// battery floor's tag is settable as this Mac's; a mouse drags the line itself (desktop width).
async function limitChecks({ js, at, touch, tap, page, check, shot, PHONE }) {
  const own = `[...document.querySelectorAll('.panel[data-tab="machines"] .live')].find((b) => b.querySelector(".reftag.set"))`;
  const tagSel = (word) => `[...${own}.querySelectorAll(".reftag.set")].find((t) => t.title.includes(${JSON.stringify(word)}))`;
  let ready = false;
  for (let t = 0; t < 40 && !ready; t++) { ready = await js(`!!(${own} && ${tagSel("memory floor")})`); if (!ready) await sleep(250); }
  if (!ready) { check("machines: the memory floor's line drags on a long press", false, "no settable memory line on this Mac's charts"); return; }
  const posted = () => js("window.__posted.length");
  const where = (word) => js(`(() => { const t = ${tagSel(word)}; t.scrollIntoView({ block: "center" }); const r = t.firstChild.getBoundingClientRect(); return [r.left + Math.min(12, r.width / 2), r.top + r.height / 2]; })()`);
  const press = async (x, y, dy, escape) => {
    await touch("touchStart", [[x, y]]); await sleep(650);
    for (let i = 1; i <= 8; i++) { await touch("touchMove", [[x, y + (dy * i) / 8]]); await sleep(30); }
    const preview = await js(`${tagSel("memory floor")}?.classList.contains("live")`);
    if (escape) await page.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    await touch("touchEnd", []); await sleep(500);
    return preview;
  };
  if (PHONE) {
    let n0 = await posted();
    const [x, y] = await where("memory floor");
    const pv = await press(x, y, 25, true);
    check("machines: Escape gives up a limit's drag", pv && (await posted()) === n0, `previewed ${pv}, ${(await posted()) - n0} sent`);
    const scroll0 = await js("scrollY");
    const [x2, y2] = await where("memory floor");
    const pv2 = await press(x2, y2, 25, false);
    const last = await js("window.__posted.at(-1)");
    check("machines: the memory floor's line drags on a long press and sets on release", pv2 && (await posted()) === n0 + 1 && last && Object.keys(last.body).join() === "memory" && Number.isInteger(last.body.memory),
      `previewed ${pv2}, sent ${JSON.stringify(last?.body)}`);
    check("machines: a limit's drag doesn't scroll the page", Math.abs((await js("scrollY")) - scroll0) <= 2);
  } else {
    const n0 = await posted();
    // (A mouse on the line itself where the plot shows it left of its tag (past the scale's
    // gutter), else on the tag's words; either at once, no long press.)
    const box = await js(`(() => { const t = ${tagSel("memory floor")}; const c = t.parentNode.querySelector("canvas"); c.scrollIntoView({ block: "center" }); const r = c.getBoundingClientRect(), q = t.getBoundingClientRect(), w = t.firstChild.getBoundingClientRect(); return [r.left + 60, q.top, q.left, w.left + 12, w.top + w.height / 2]; })()`);
    let held = 0;
    const mouse = (type, x, y) => { held = type === "mousePressed" ? 1 : type === "mouseReleased" ? 0 : held; return page.send("Input.dispatchMouseEvent", { type, x, y, button: type === "mouseMoved" && !held ? "none" : "left", buttons: held, clickCount: type === "mouseMoved" ? 0 : 1 }); };
    let line = null;
    if (box[2] - box[0] > 6) for (let dy = -6; dy <= 26 && !line; dy++) { await mouse("mouseMoved", box[0], box[1] + dy); if (await js(`${tagSel("memory floor")}.parentNode.querySelector("canvas").style.cursor === "ns-resize"`)) line = [box[0], box[1] + dy]; }
    const by = line ? "line" : "tag";
    line ||= [box[3], box[4]];
    await mouse("mouseMoved", line[0], line[1]); await mouse("mousePressed", line[0], line[1]);
    for (let i = 1; i <= 6; i++) { await mouse("mouseMoved", line[0], line[1] - 4 * i); await sleep(30); }
    await mouse("mouseReleased", line[0], line[1] - 24); await sleep(500);
    const last = await js("window.__posted.at(-1)");
    check("machines: a mouse drags the memory floor's line and sets it on release", (await posted()) === n0 + 1 && last && "memory" in last.body, `by its ${by}, sent ${JSON.stringify(last?.body)}`);
  }
  // The ✎: the editor opens on the chart; Cancel closes it, Set sends the number typed.
  const penAt = () => js(`(() => { const t = ${tagSel("disk room")} || ${tagSel("memory floor")}; t.scrollIntoView({ block: "center" }); const r = t.querySelector(".pen").getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2, t.title]; })()`);
  const pen = await penAt();
  const n1 = await posted();
  await tap(pen[0], pen[1]);
  const open = await js(`!!${own}.querySelector(".cfg input")`);
  await shot("machines-limit-editor");
  const cancel = await js(`(() => { const b = [...${own}.querySelectorAll(".cfg button")].find((x) => x.textContent === "Cancel"); b.scrollIntoView({ block: "center" }); const r = b.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
  await tap(...cancel);
  const still = await js(`!!${own}.querySelector(".cfg")`);
  check("machines: a limit's ✎ opens its editor on the chart; Cancel closes it, nothing sent", open && !still && (await posted()) === n1, `opened ${open}, still open ${still}, ${(await posted()) - n1} sent`);
  const pen2 = await penAt();
  await tap(pen2[0], pen2[1]);
  await js(`(() => { const i = ${own}.querySelector(".cfg input"); i.value = "7"; })()`);
  const setB = await js(`(() => { const b = [...${own}.querySelectorAll(".cfg button")].find((x) => x.textContent === "Set"); b.scrollIntoView({ block: "center" }); const r = b.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
  await tap(...setB); await sleep(500);
  const sent = await js("window.__posted.at(-1)");
  const key = /disk room/.test(pen[2]) ? "room" : "memory";
  check("machines: the editor's Set sends the number typed", (await posted()) === n1 + 1 && sent?.body?.[key] === 7, JSON.stringify(sent?.body));
  check("machines: the battery floor's tag is settable, not pool-wide", await js(`[...${own}.querySelectorAll(".reftag.set")].some((t) => t.title.includes("battery floor") && !/pool-wide/.test(t.textContent))`) || !(await js(`[...${own}.querySelectorAll(".reftag")].some((t) => /battery/.test(t.textContent))`)), "");
  // A limit at the chart's very top (every core) is still drawn, settable, its tag under the line.
  const top = await js(`(async () => {
    const { draw } = await import("/chart.js");
    const box = document.createElement("div"); box.id = "toptest"; box.style.cssText = "position:relative;width:420px";
    const c = document.createElement("canvas"); c.style.cssText = "display:block;width:100%;height:62px"; box.append(c);
    ${own}.append(box); box.scrollIntoView({ block: "center" });
    const now = Date.now() / 1000;
    draw(c, { from: now - 600, to: now, step: 5, axis: true, times: true, unit: "", stacked: true, max: 8, series: [], refs: [{ v: 8, label: "build's limit: 8 cores (all)", edit: { key: "in_use", title: "Cores for the build", unit: "cores", min: 1, max: 8, step: 1, label: (v) => "build's limit: " + v, set: async () => true } }] });
    const t = box.querySelector(".reftag.set");
    const r = t && t.getBoundingClientRect(), b = box.getBoundingClientRect();
    return t ? [r.top - b.top, r.bottom - b.top] : null;
  })()`);
  await shot("limit-at-top");
  check("machines: a limit at every core is drawn settable, its tag under the line, inside the chart", !!top && top[0] > 6.5 && top[1] <= 62, JSON.stringify(top));
  await js(`document.getElementById("toptest")?.remove()`);
  await js(`${own}.querySelector(".cfg")?.remove()`);
}

function sleep(ms) { return new Promise((ok) => setTimeout(ok, ms)); }
