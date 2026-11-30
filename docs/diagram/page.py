#!/usr/bin/env python3
"""The pipeline diagram (docs/diagram/pipeline.html): where the data lives, who builds it, each stage's
steps from source to map, and the curated inputs, one self-contained page drawn from the code.

    python3 docs/diagram/page.py [--steps FILE] [--out FILE]

--steps  the steps table as `scenic steps --json` prints it (default: that command, through
         `cargo run -q -p pipeline --bin scenic`)
--out    the page (default: docs/diagram/pipeline.html beside this file)

Nothing on the page is kept by hand where the code can say it: the steps, their stages, kinds,
places, reads and tasks come from the steps table; every other figure (a port, a period, a file's
name, a folder) is read out of the source file it cites (`Src.of`), and the generator stops,
naming the file, when that file no longer says it. The prose around those figures cites its files
under each box. crates/pipeline/tests/diagram.rs runs this on the table as the code has it and
fails when the committed page differs: a renamed step, a changed constant, or an edit here not
rebuilt. The page is the same bytes for the same code (no dates, no machine's names).
"""
import argparse
import html
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def fail(msg):
    sys.exit(f"docs/diagram/page.py: {msg}")


def read(path):
    p = ROOT / path
    if not p.is_file():
        fail(f"{path} isn't there any more: the diagram cites it")
    return p.read_text(encoding="utf-8")


class Src:
    """The files one box's facts come from: each fact read with `of` is cited under the box."""

    def __init__(self, *paths):
        self.paths = list(paths)

    def of(self, path, pattern, conv=str):
        """The first group of `pattern` in `path`, through `conv`; the box cites `path`."""
        m = re.search(pattern, read(path), re.M)
        if not m:
            fail(f"{path} no longer matches {pattern!r}: the fact the diagram reads there moved; "
                 "say it again here as the code has it")
        if path not in self.paths:
            self.paths.append(path)
        return conv(m.group(1))

    def has(self, path, pattern):
        """`path` still says `pattern` (a fact the box states in words); the box cites `path`."""
        self.of(path, f"({pattern})")



def dur(s):
    """Seconds in words, metric: 10 s, 10 min, 1 h, 14 days."""
    for unit, n in (("day", 86400), ("h", 3600), ("min", 60)):
        if s >= n and s % n == 0:
            k = s // n
            return f"{k} {unit}{'s' if unit == 'day' and k != 1 else ''}"
    return f"{s} s"


E = html.escape


def esc_code(s):
    """Text with `code` spans as <code>."""
    parts = s.split("`")
    return "".join(f"<code>{E(p)}</code>" if i % 2 else E(p) for i, p in enumerate(parts))


# ---- The steps table -------------------------------------------------------------------------------

def steps_json(path):
    if path:
        return json.loads(Path(path).read_text(encoding="utf-8"))
    out = subprocess.run(["cargo", "run", "-q", "-p", "pipeline", "--bin", "scenic", "--", "steps", "--json"],
                         cwd=ROOT, capture_output=True, text=True)
    if out.returncode:
        fail(f"scenic steps --json failed:\n{out.stderr}")
    return json.loads(out.stdout)


STEPS_RS = "crates/pipeline/src/agent/steps.rs"
EVERY_RS = "crates/agentcore/src/agent/every.rs"


def enum_docs(path, enum, names):
    """Each variant's first doc line of `enum` in `path`, by its name."""
    m = re.search(rf"pub enum {enum} \{{(.*?)\n\}}", read(path), re.S)
    if not m:
        fail(f"{path} has no enum {enum}")
    docs, said = {}, []
    for line in m.group(1).split("\n"):
        t = line.strip()
        if t.startswith("///"):
            said.append(t[3:].strip())
        elif re.match(r"^[A-Z]\w*", t):
            docs[re.match(r"^[A-Z]\w*", t).group(0)] = " ".join(said)
            said = []
        elif not t.startswith("#["):
            said = []
    for n in names:
        if n not in docs:
            fail(f"{path}'s {enum} has no variant {n}")
    return docs


# ---- The palette -----------------------------------------------------------------------------------

THEME = "web/buildpage/theme.css"
PALETTE = ["bg", "panel", "line", "text", "dim", "accent", "rule", "row-line"]


def palette(stages):
    """The build page's colours (its theme.css), dark and light, and each stage's hue."""
    css = read(THEME)
    light_at = css.find("@media (prefers-color-scheme: light)")
    if light_at < 0:
        fail(f"{THEME} has no light palette")
    out = {}
    for name, part in (("dark", css[:light_at]), ("light", css[light_at:])):
        v = dict(re.findall(r"--([\w-]+):\s*(#[0-9a-fA-F]{3,8})", part))
        for k in PALETTE + [f"st-{s}" for s in stages]:
            if k not in v:
                fail(f"{THEME}'s {name} palette has no --{k} (a stage's hue: one per crate::agent::steps::STAGES)")
        out[name] = {k: v[k] for k in PALETTE + [f"st-{s}" for s in stages]}
    return out


# ---- The page's parts ------------------------------------------------------------------------------

def box(title, body, src, cls=""):
    cites = " · ".join(f"<code>{E(p)}</code>" for p in src.paths)
    return (f'<section class="box {cls}"><h3>{title}</h3>{body}'
            f'<p class="src">from {cites}</p></section>')


def rows(items):
    """A box's rows: a name (code) over what it holds."""
    return '<dl>' + "".join(f"<dt>{esc_code(n)}</dt><dd>{t}</dd>" for n, t in items) + '</dl>'


def flow(arrows):
    """A connector between two boxes: its arrows, each a direction and its label."""
    return ('<div class="flow">' + "".join(
        f'<div class="ar {d}"><span class="h">{"→" if d == "fwd" else "←"}</span>'
        f'<span class="v">{"↓" if d == "fwd" else "↑"}</span><span class="t">{t}</span></div>'
        for d, t in arrows) + '</div>')


def chips(ids, cls="step"):
    return " ".join(f'<a class="{cls}" href="#s-{E(i)}">{E(i)}</a>' for i in ids)


def where_the_data_lives(t):
    """The first figure: online sources, the NAS, the lead's own disk, each Mac's own, devices."""
    fetches = [s["id"] for s in t["steps"] if s["kind"] == "fetch" and not s.get("of")]

    s_src = Src(STEPS_RS)
    src = box("Online sources",
              f"<p>Every download is made once, by a job, and kept on the NAS: by the steps that fetch what "
              f"they read, and the {len(fetches)} fetch steps:</p><p>{chips(fetches)}</p>", s_src)

    # The NAS's top folders: docs/storage.md's tree, each a prefix the code names.
    s_nas = Src("docs/storage.md")
    tree = re.search(r"```\n(.*?)```", read("docs/storage.md"), re.S)
    if not tree:
        fail("docs/storage.md has no tree")
    folders = re.findall(r"^([a-z][\w-]*)/", tree.group(1), re.M)
    said = {
        "inputs": "the curated inputs, a folder each (below), and the keys",
        "sources": "every download, made once; the OSM passes; the input check's checked copies",
        "base": "the base packs, one per z6 tile",
        "hidata": "per z6 tile: query parts, rail lines, zoomed-out summaries",
        "markdata": "the landmark points, per z6 tile, in one bundle",
        "ovdata": "per z3 tile: area and park details",
        "global": "worldwide files: road values, rail frequencies, landmark totals, heritage",
        "layers": "what the map draws: root, lo and hi packs, or one bundle a layer; the basemap",
        "work": "build intermediates, not served",
        "cache": "what z6 tiles keep for their later runs",
        "state": "the records' snapshot, the lead's declaration, backups",
    }
    if sorted(folders) != sorted(said):
        fail(f"docs/storage.md's tree has the folders {sorted(folders)}, the diagram says {sorted(said)}: "
             "say each in `said`")
    code = "\n".join(p.read_text(encoding="utf-8") for p in sorted(ROOT.glob("crates/*/src/**/*.rs")))
    for f in folders:
        if f'"{f}/' not in code:
            fail(f"no crate's code names a path under {f}/ any more, which docs/storage.md's tree lists")
    one = s_nas.of("crates/buildstore/src/records/mod.rs", r'pub const ONE: &str = "([^"]+)"')
    lead_decl = s_nas.of("crates/buildstore/src/records/lead.rs", r'pub const LEAD: &str = "([^"]+)"')
    nas = box("The NAS · the bulk data",
              rows([(f"`{f}/`", E(said[f])) for f in folders]) +
              f"<p>Every built file is named by its content (<code>&lt;logical&gt;.&lt;hash16&gt;.&lt;ext&gt;</code>) "
              f"and never rewritten. The records' snapshot is <code>{E(one)}</code>, the lead's "
              f"declaration <code>{E(lead_decl)}</code>. Nothing of the pool's coordination goes through it.</p>",
              s_nas, "nas")

    s_lead = Src()
    pool_dir = s_lead.of("crates/agentcore/src/agent/membership.rs", r'home\.join\("(pool)"\)\.join\(VIEW\)')
    records = s_lead.of("crates/agentcore/src/agent/membership.rs", r'pub const RECORDS: &str = "([^"]+)"')
    s_lead.has("crates/agentcore/src/coord/mod.rs", r'let dir = s\.dir\.join\("store"\)')
    maplog = s_lead.of("crates/agentcore/src/agent/publish.rs", r'pub const MAPLOG: &str = "([^"]+)"')
    gcq = s_lead.of("crates/store/src/map/gc.rs", r'pub const FILE: &str = "([^"]+)"')
    # The history's writer: the lead's coordinator loads and appends it in its folder, a file a day.
    s_lead.has("crates/agentcore/src/coord/mod.rs",
               r'history::History::load\(.*lead\.then\(\|\| dir\.join\(poolstore::HISTORY\)\)')
    hist = s_lead.of("crates/agentcore/src/agent/poolstore.rs", r'pub const HISTORY: &str = "([^"]+)"')
    fcs = s_lead.of("crates/agentcore/src/agent/poolstore.rs", r'pub const FORECASTS: &str = "([^"]+)"')
    ins = s_lead.of("crates/agentcore/src/agent/poolstore.rs", r'pub const INPUTS: &str = "([^"]+)"')
    rel = s_lead.of("crates/jobrt/src/appupdate.rs", r'pub const RELEASES: &str = "([^"]+)"')
    lead = box("The lead's own disk",
               rows([
                   (f"`agent/{pool_dir}/{records}`",
                    "the build's records, the truth: the manifest, the job keys, the unverified uploads, the files' sizes"),
                   ("`agent/coord/store/`",
                    "the pool's state, a snapshot and a log: leases, the members' beats, hand-offs taken, holds, settings"),
                   (f"`agent/{maplog}/`", f"the map (every file the map server reads) and the log of its updates; GC's queue, <code>{E(gcq)}</code>"),
                   (f"`agent/coord/{hist}/` · `{fcs}/` · `{ins}/`",
                    "the pool's store: the history, the forecasts and their inputs, a file a day, kept for good"),
                   (f"`{rel}/`", "the live app release and the one before"),
               ]), s_lead)

    s_mac = Src()
    s_mac.has("crates/agentcore/src/agent/plan.rs", r'self\.o\.home\.join\("cache"\)')
    s_mac.has("crates/server/src/places.rs", r'join\("mirror"\)')
    port = s_mac.of("crates/coordwire/src/net.rs", r"pub const DEFAULT_PORT: u16 = (\d+);")
    s_mac.has("crates/server/src/retire.rs", r"local\.scenic\.server")
    mac = box("Every Mac's own disk",
              rows([
                  ("`agent/cache/`", "copies of what the NAS keeps, or made from it, refilled from the NAS, never the internet"),
                  (f"`agent/{pool_dir}/`", "its held leases and its jobs' hand-offs, kept until a records snapshot the lead saved names them"),
                  ("`mirror/` · `idx/`", f"a laptop's offline map, on demand: its own map server at <code>localhost:{port}</code>, "
                                         "copying what it was asked to keep"),
              ]), s_mac)

    s_dev = Src()
    cport = s_dev.of("crates/coordwire/src/lead.rs", r"pub const PORT: u16 = (\d+);")
    s_dev.has("crates/server/src/retire.rs", r"retire")
    dev = box("Devices",
              f"<p>A phone, an iPad, any Mac: the map from the lead's Mac (the one installed map server; "
              f"one installed on another Mac retires itself), and the build page at the lead's coordinator's "
              f"root (port {cport}), over the LAN or the tailnet.</p>", s_dev)

    s_f = Src()
    beat = s_f.of("crates/agentcore/src/agent/beat.rs", r"pub const EVERY: Duration = Duration::from_secs\((\d+)\);", int)
    s_f.has("crates/agentcore/src/coord/mod.rs", r'"/pool/handoff" =>')
    chunk = s_f.of("crates/agentcore/src/agent/gc.rs", r"pub const CHUNK_NAMES: usize = (\d+);", int)
    wait = s_f.of("crates/store/src/map/feed.rs", r"pub const WAIT_S: u64 = (\d+);", int)
    flows = box("What moves between them",
                rows([
                    ("sources → NAS", "each download, once, by the job that needs it"),
                    ("NAS → a Mac", "every job reads its inputs there, through its Mac's cache"),
                    ("a Mac → NAS", "every job uploads its files there, content-named, before it hands off"),
                    ("a Mac → the lead", f"by HTTP alone: a beat every {dur(beat)} (<code>/pool/beat</code>), "
                                         "and each job's record changes as one hand-off (<code>/pool/handoff</code>)"),
                    ("the lead → NAS", f"the records' snapshot, written whole at each save; GC's removals, "
                                       f"{chunk} names a chunk"),
                    ("the lead → devices", f"the map's files; a map server follows the map's log by a "
                                           f"{dur(wait)} long poll"),
                ]), s_f, "wide")

    return (f'<div class="where">{src}{flow([("fwd", "downloads")])}{nas}'
            f'{flow([("fwd", "the map&rsquo;s files"), ("back", "records&rsquo; snapshot"), ("back", "GC&rsquo;s removals")])}'
            f'{lead}{flow([("fwd", "the map, the page")])}{dev}</div>'
            f'<div class="where2">{mac}{flows}</div>')


def who_builds_it(t):
    steps = [s for s in t["steps"] if not s.get("of")]
    tasks = [s for s in t["steps"] if s.get("of")]
    lead_only = [s["id"] for s in steps if s["place"] == "lead"]
    any_mac = [s["id"] for s in steps if s["place"] == "any"]

    s_agent = Src(STEPS_RS, EVERY_RS)
    every = s_agent.of("crates/agentcore/src/agent/publish.rs", r"pub const CATALOGUE_EVERY_S: u64 = (\d+);", int)
    agent = box("The lead's agent",
                f"<p>Plans every step from the records, and alone merges the members' hand-offs into them; "
                f"updates the map, a batch appended to its log, at most once every {dur(every)}; runs GC. "
                f"It runs the {len(lead_only)} steps kept to the lead:</p><p>{chips(lead_only)}</p>"
                f"<p>and, in its own slots, jobs as any member does.</p>", s_agent)

    s_coord = Src()
    port = s_coord.of("crates/coordwire/src/lead.rs", r"pub const PORT: u16 = (\d+);")
    ttl = s_coord.of("crates/agentcore/src/coord/mod.rs", r"pub const TTL: Duration = Duration::from_secs\((\d+)\);", int)
    durable = s_coord.of("crates/agentcore/src/pool/store.rs", r"pub const DURABLE_WAIT: Duration = Duration::from_secs\((\d+)\);", int)
    coord = box("The lead's coordinator",
                f"<p>Port {port}, for its Mac, its LAN and the tailnet. Grants every job, the lead's own "
                f"too, on leases of {dur(ttl)} renewed by the holder's beats; keeps the pool's state in one "
                f"store on the lead's disk, each change durable before its answer (or a 503 past "
                f"{dur(durable)}); serves the build page, the map's log and the app's releases.</p>", s_coord)

    s_mem = Src(STEPS_RS, EVERY_RS)
    beat = s_mem.of("crates/agentcore/src/agent/beat.rs", r"pub const EVERY: Duration = Duration::from_secs\((\d+)\);", int)
    mem = box("The members",
              f"<p>Every Mac running the agent with the NAS. Each asks the lead's coordinator for jobs that fit "
              f"its measured room, beats every {dur(beat)}, and keeps each job's hand-off on its own disk until "
              f"merged; it never leads. The {len(any_mac)} steps any Mac may run:</p><p>{chips(any_mac)}</p>",
              s_mem)

    s_task = Src(STEPS_RS)
    s_task.has("crates/agentcore/src/agent/brokering.rs", r"pub const EVERY")
    task_rows = rows([(f"`{x['id']}`", f"{E(x['does'])} <span class='dim'>· a task of</span> "
                                       f"{chips([x['of']])}") for x in tasks])
    tasks_box = box("Tasks", f"<p>Pure pieces a running job offers: each member brokers its own jobs' tasks, and "
                             f"any member's idle slot takes one. The {len(tasks)} kinds:</p>{task_rows}", s_task)

    s_page = Src()
    s_page.has("crates/agentcore/src/coord/mod.rs", r'"/api/pause" =>')
    s_page.has("docs/coordinator.md", r"A page carries none")
    page = box("The build page",
               "<p>At the coordinator's root, on any device the lead's Mac answers, with no key: it shows the "
               "build and takes the owner's asks (pause, cancel, retry, settings). A page carries no workers' "
               "token, so it runs no work: the Macs' agents are the only workers.</p>", s_page)

    s_now = Src()
    decl = s_now.of("crates/buildstore/src/records/lead.rs", r'pub const LEAD: &str = "([^"]+)"')
    now = box("Which Mac leads",
              f"<p>Data, not code: the declaration on the NAS (<code>{E(decl)}</code>), never elected; "
              f"with the lead gone, members finish what they hold and wait.</p>", s_now)

    return (f'<div class="who"><div class="lead"><h4>The lead</h4>{agent}{flow([("fwd", "the plan"), ("back", "hand-offs")])}'
            f'{coord}</div>{flow([("fwd", "jobs, leases"), ("back", "beats, hand-offs"), ("back", "the page&rsquo;s asks")])}'
            f'<div class="side">{mem}{tasks_box}{page}</div></div>'
            f'<div class="who2">{now}</div>')


def stage_graph(t, order):
    """Stage to stage: an arc from a stage to each stage reading one of its steps, the stages in the
    build's order (an inline SVG, its sizes in its own units; names in mono, 0.6 em a character)."""
    stage_of = {s["id"]: s["stage"] for s in t["steps"]}
    edges = {}
    for s in t["steps"]:
        for r in s.get("reads", []):
            a, b = stage_of.get(r), s["stage"]
            if a is None:
                fail(f"step {s['id']} reads {r}, which the table doesn't have")
            if a != b:
                edges[(a, b)] = edges.get((a, b), 0) + 1
    idx = {s: i for i, s in enumerate(order)}
    counts = {s: [x for x in t["steps"] if x["stage"] == s and not x.get("of")] for s in order}
    row, top, fs = 30, 14, 12.5
    gx = 30 + 18 * max(1, max((abs(idx[b] - idx[a]) for a, b in edges), default=1))
    w, h = gx + 400, top + row * len(order)
    y = {s: top + row * i + row / 2 for i, s in enumerate(order)}
    arcs = []
    for (a, b), n in sorted(edges.items(), key=lambda e: abs(idx[e[0][1]] - idx[e[0][0]]), reverse=True):
        ya, yb = y[a], y[b]
        r = abs(yb - ya) / 2
        x0 = gx - 8
        back = idx[b] < idx[a]
        d = f"M{x0},{ya:.1f} C{x0 - r * 1.15:.1f},{ya:.1f} {x0 - r * 1.15:.1f},{yb:.1f} {x0},{yb:.1f}"
        arcs.append(f'<path class="arc{" back" if back else ""}" d="{d}" stroke="var(--st-{a})" '
                    f'stroke-width="{1 + min(n, 6) * 0.35:.2f}" marker-end="url(#g-a)">'
                    f'<title>{E(a)} → {E(b)}: {n} read{"s" if n != 1 else ""}</title></path>')
    nodes = []
    for s in order:
        steps = counts[s]
        lead = sum(1 for x in steps if x["place"] == "lead")
        nodes.append(
            f'<a href="#st-{E(s)}"><circle cx="{gx}" cy="{y[s]:.1f}" r="5" fill="var(--st-{s})"/>'
            f'<text class="gn" x="{gx + 14}" y="{y[s] + 4:.1f}">{E(s)}</text>'
            f'<text class="gc" x="{gx + 14 + 0.6 * fs * 11:.1f}" y="{y[s] + 4:.1f}">{len(steps)} step{"s" if len(steps) != 1 else ""}'
            f'{f" · {lead} the lead’s" if lead else ""}</text></a>')
    marker = ('<marker id="g-a" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="5" markerHeight="5" '
              'orient="auto-start-reverse"><path d="M0,1 L10,5 L0,9 z" fill="var(--dim)"/></marker>')
    return (f'<svg class="graph" viewBox="0 0 {w:.0f} {h:.0f}" width="{w:.0f}" role="img" '
            f'aria-label="The stages in the build’s order, an arc from each stage to each stage reading its steps">'
            f'<defs>{marker}</defs>{"".join(arcs)}{"".join(nodes)}</svg>'), len(edges)


def stages(t, kinds_doc, places_doc):
    order = [s["id"] for s in t["stages"]]
    by_id = {s["id"]: s for s in t["steps"]}
    read_by = {}
    for s in t["steps"]:
        for r in s.get("reads", []):
            read_by.setdefault(r, []).append(s["id"])
    out = []
    for st in t["stages"]:
        rows_ = []
        for s in t["steps"]:
            if s["stage"] != st["id"] or s.get("of"):
                continue
            each = "the world" if s["scope"] == "world" else f"a {s['noun']}" if s["noun"][0] not in "aeiou" else f"an {s['noun']}"
            reads = chips(s.get("reads", []))
            ins = " ".join(f'<span class="in">{E(i)}</span>' for i in s.get("inputs", []))
            readers = chips(read_by.get(s["id"], []))
            offers = [x["id"] for x in t["steps"] if x.get("of") == s["id"]]
            rows_.append(
                f'<div class="row" id="s-{E(s["id"])}"><div class="id"><code>{E(s["id"])}</code></div>'
                f'<div class="meta"><span class="kind k-{s["kind"]}" title="{E(kinds_doc[s["kind"]])}">{s["kind"]}</span>'
                f'<span class="each">{E(each)}</span>'
                f'<span class="place p-{s["place"]}" title="{E(places_doc[s["place"]])}">'
                f'{"the lead" if s["place"] == "lead" else "any Mac"}</span></div>'
                f'<div class="does">{E(s["does"])}'
                + (f'<div class="rd"><span class="dim">reads</span> {reads}</div>' if reads else "")
                + (f'<div class="rd"><span class="dim">inputs</span> {ins}</div>' if ins else "")
                + (f'<div class="rd"><span class="dim">offers</span> {chips(offers, "task")}</div>' if offers else "")
                + (f'<div class="rd"><span class="dim">read by</span> {readers}</div>' if readers else "")
                + '</div></div>')
        out.append(f'<section class="stage" id="st-{E(st["id"])}" style="--hue:var(--st-{st["id"]})">'
                   f'<h3><span class="dot"></span>{E(st["id"])}</h3><p class="sd">{E(st["does"])}</p>'
                   f'{"".join(rows_)}</section>')
    for s in t["steps"]:
        if s.get("of") and s["of"] not in by_id:
            fail(f"task {s['id']} is offered by {s['of']}, which the table doesn't have")
    return "".join(out)


def curated_inputs():
    """The inputs folders (inputs::inputs::UNITS), each with its module's own first words."""
    mod = "crates/inputs/src/inputs/mod.rs"
    s = Src(mod)
    units = s.of(mod, r"pub const UNITS: \[&str; \d+\] = \[([^\]]*)\];")
    mods = re.findall(r"(\w+)::UNIT", units)
    items = []
    for m in mods:
        path = f"crates/inputs/src/inputs/{m}.rs"
        if not (ROOT / path).exists():
            path = f"crates/inputs/src/inputs/{m}/mod.rs"
        unit = s.of(path, r'pub const UNIT: &str = "([^"]+)"')
        doc = " ".join(l[3:].strip() for l in read(path).split("\n") if l.startswith("//!"))
        # "The X (docs/inputs.md §n): a declare input…", or "The X' inputs folder, `inputs/x/` (…)".
        head = re.match(r"([A-Z][^(`]+?)(?:' inputs folder)?(?:, `inputs/[^`]*`)?\s*\(docs/inputs\.md (§[\d.]+)[^)]*\)"
                        r"(?::\s*(a [\w–-]+(?: [\w–-]+)? inputs?(?: folder)?|source declarations)(?=[,.:\s]))?", doc)
        if not head:
            fail(f"{path}'s first words no longer read '<Name> (docs/inputs.md §n)'")
        name, kind = head.group(1).strip(), head.group(3) or ""
        for label in (name, kind):
            if label and (re.search(r"[(\[{,;:–-]$|\b(a|an|the|of|per|one|and|or|to|by|in|its)$", label)
                          or label.count("(") != label.count(")")):
                fail(f"{path}: the label {label!r} ends mid-phrase; tighten curated_inputs' pattern")
        items.append((f"`inputs/{unit}/`", f"{esc_code(name)}{f' <span class=dim>· {E(kind)}</span>' if kind else ''} "
                                         f"<span class='dim'>docs/inputs.md {E(head.group(2))}</span>"))
    s.has("crates/inputs/src/inputs/mod.rs", r"The build reads only the accepted")
    body = (f"<p>The owner's own data, a folder each on the NAS. A change is checked by the <a class=step "
            f"href='#s-inputs'>inputs</a> step before it's taken in; the build reads only the accepted version, "
            f"checked copies under <code>sources/inputs/</code>. The {len(items)} folders:</p>{rows(items)}")
    return box("The curated inputs", body, s, "wide")


CSS = """
:root{--fs-s:11px;--fs-b:13px;--fs-l:15px;%(dark)s color-scheme:dark}
@media (prefers-color-scheme:light){:root{%(light)s color-scheme:light}}
*{box-sizing:border-box}
html,body{margin:0;background:var(--bg);color:var(--text)}
body{font:var(--fs-b)/1.45 -apple-system,BlinkMacSystemFont,"SF Pro Text",system-ui,sans-serif;
  font-variant-numeric:tabular-nums;-webkit-text-size-adjust:100%%}
code,.step,.task,.in,.gn,.gc{font-family:ui-monospace,"SF Mono",Menlo,monospace;font-size:0.92em}
main{max-width:1480px;margin:0 auto;padding:18px 16px 32px}
h1{font-size:var(--fs-l);font-weight:600;margin:0 0 2px}
h2{font-size:var(--fs-s);letter-spacing:.08em;text-transform:uppercase;color:var(--dim);font-weight:600;margin:26px 0 8px}
h3{font-size:var(--fs-b);font-weight:600;margin:0 0 6px}
h4{font-size:var(--fs-s);letter-spacing:.06em;text-transform:uppercase;color:var(--dim);margin:0 0 6px;font-weight:600}
p{margin:0 0 6px}
.sub{color:var(--dim);max-width:1100px}
a{color:inherit}
.dim{color:var(--dim)}
.box{background:var(--panel);border:1px solid var(--line);border-radius:8px;padding:10px 12px;min-width:0}
.box.nas{border-color:var(--rule);box-shadow:inset 0 0 0 1px var(--rule)}
.src{color:var(--dim);font-size:var(--fs-s);margin:8px 0 0;overflow-wrap:anywhere}
.src code{font-size:1em}
dl{margin:0 0 6px}
dt{overflow-wrap:anywhere}
dd{margin:0 0 5px;color:var(--dim)}
.wide dl,.legend dl{display:grid;grid-template-columns:max-content 1fr;gap:3px 12px}
.wide dt,.legend dt{white-space:nowrap}
.wide dd,.legend dd{margin:0}
.step,.task{display:inline-block;text-decoration:none;border:1px solid var(--line);border-radius:4px;padding:0 4px;margin:1px 0;white-space:nowrap}
.step:hover,.task:hover{border-color:var(--accent);color:var(--accent)}
.task{border-style:dashed}
.in{color:var(--dim);border:1px dotted var(--line);border-radius:4px;padding:0 4px;white-space:nowrap;display:inline-block;margin:1px 0}
.where{display:grid;grid-template-columns:1fr 92px 1.5fr 120px 1.35fr 92px 1fr;align-items:start}
.where2{display:grid;grid-template-columns:1fr 1.6fr;gap:12px;margin-top:12px}
.who{display:grid;grid-template-columns:1.6fr 120px 1fr;align-items:start}
.who .lead{display:grid;grid-template-columns:1fr 92px 1fr;align-items:start;border:1px dashed var(--rule);border-radius:10px;padding:10px}
.who .lead h4{grid-column:1/-1}
.who .side{display:grid;gap:12px}
.who2{margin-top:12px}
.flow{display:flex;flex-direction:column;justify-content:center;gap:10px;padding:34px 6px 0;color:var(--dim);font-size:var(--fs-s)}
.ar{display:flex;flex-direction:column;align-items:center;text-align:center;line-height:1.25}
.ar .h{font-size:var(--fs-l);color:var(--text)}
.ar .v{display:none;font-size:var(--fs-l);color:var(--text)}
.graphwrap{display:grid;grid-template-columns:auto 1fr;gap:16px;align-items:start}
.graph{max-width:100%%;height:auto}
.graph .arc{fill:none;opacity:.75}
.graph .arc.back{stroke-dasharray:3 3}
.graph .gn{fill:var(--text);font-size:12.5px}
.graph .gc{fill:var(--dim);font-size:11px}
.graph a:hover .gn{fill:var(--accent)}
.stages{columns:2 640px;column-gap:12px}
.stage{background:var(--panel);border:1px solid var(--line);border-left:3px solid var(--hue);border-radius:8px;padding:10px 12px;min-width:0;break-inside:avoid;margin:0 0 12px}
.stage h3{display:flex;align-items:center;gap:6px}
.dot{width:8px;height:8px;border-radius:50%%;background:var(--hue)}
.sd{color:var(--dim)}
.row{display:grid;grid-template-columns:140px 190px 1fr;gap:4px 10px;padding:6px 0;border-top:1px solid var(--row-line)}
.row:target{background:color-mix(in srgb,var(--accent) 12%%,transparent)}
.row .id code{font-weight:600}
.meta{display:flex;flex-wrap:wrap;gap:4px;align-items:baseline;font-size:var(--fs-s)}
.kind,.place,.each{border-radius:4px;padding:0 5px;border:1px solid var(--line);color:var(--dim)}
.k-fetch{color:var(--text);border-color:var(--rule)}
.k-pack,.k-publish{color:var(--accent);border-color:var(--accent)}
.p-lead{color:var(--text);border-style:dashed}
.rd{margin-top:3px;font-size:var(--fs-s)}
.wide{grid-column:auto}
@media (max-width:1100px){
  .where,.who,.who .lead{grid-template-columns:1fr}
  .where2{grid-template-columns:1fr}
  .flow{flex-direction:row;flex-wrap:wrap;justify-content:center;padding:6px 0;gap:14px}
  .ar{flex-direction:row;gap:4px}
  .ar .h{display:none}
  .ar .v{display:inline}
  .graphwrap{grid-template-columns:1fr}
}
@media (max-width:640px){
  .row{grid-template-columns:1fr}
  .wide dl,.legend dl{display:block}
  .wide dd,.legend dd{margin-bottom:5px}
  .wide dt,.legend dt{white-space:normal}
}
"""


def page(t):
    order = [s["id"] for s in t["stages"]]
    if not order:
        fail("the table has no stages")
    for s in t["steps"]:
        if s["stage"] not in order:
            fail(f"step {s['id']}'s stage {s['stage']} isn't a stage")
    pal = palette(order)
    kinds_doc = {k.lower(): v for k, v in enum_docs(STEPS_RS, "Kind", ["Fetch", "Derive", "Pack", "Publish", "Keep"]).items()}
    places_doc = {k.lower(): v for k, v in enum_docs(EVERY_RS, "Place", ["Lead", "Any"]).items()}
    for s in t["steps"]:
        if s["kind"] not in kinds_doc or s["place"] not in places_doc:
            fail(f"step {s['id']}: kind {s['kind']} or place {s['place']} unknown to steps.rs or every.rs")

    steps = [s for s in t["steps"] if not s.get("of")]
    tasks = [s for s in t["steps"] if s.get("of")]
    graph, n_edges = stage_graph(t, order)
    legend = Src(STEPS_RS, EVERY_RS)
    legend_box = box("Reading the stages",
                     rows([(f"`{k}`", esc_code(v)) for k, v in kinds_doc.items()]
                          + [("`the lead`", E(places_doc["lead"])), ("`any Mac`", E(places_doc["any"]))])
                     + f"<p>An arc goes from a stage to each other stage that reads one of its steps (the "
                       f"steps' <code>reads</code>; {n_edges} pairs), thicker for more reads; dashed where a "
                       f"stage reads a later one.</p>", legend, "legend")

    def vars_(p):
        return "".join(f"--{k}:{v};" for k, v in p.items())

    css = CSS % {"dark": vars_(pal["dark"]), "light": vars_(pal["light"])}
    lead_n = sum(1 for s in steps if s["place"] == "lead")
    return f"""<!doctype html>
<html lang="en-CA">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="dark light">
<title>Scenic Roads Pipeline</title>
<style>{css}</style>
</head>
<body>
<main>
<header>
<h1>Scenic Roads · the pipeline</h1>
<p class="sub">A pool of Macs builds the map. {len(steps)} steps in {len(order)} stages, {lead_n} of them kept to
the lead and {len(steps) - lead_n} any Mac's, and {len(tasks)} kinds of task. Drawn from the code by
<code>docs/diagram/page.py</code> (the steps from <code>scenic steps --json</code>, every other figure from
the file cited under it); <code>crates/pipeline/tests/diagram.rs</code> fails when the page and the code disagree.</p>
</header>
<h2>Where the data lives</h2>
{where_the_data_lives(t)}
<h2>Who builds it</h2>
{who_builds_it(t)}
<h2>The stages, from source to map</h2>
<div class="graphwrap">{graph}{legend_box}</div>
<h2>Each stage's steps</h2>
<div class="stages">{stages(t, kinds_doc, places_doc)}</div>
<h2>The curated inputs</h2>
{curated_inputs()}
</main>
</body>
</html>
"""


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--steps", help="the steps table as `scenic steps --json` prints it")
    ap.add_argument("--out", default=str(Path(__file__).with_name("pipeline.html")))
    a = ap.parse_args()
    Path(a.out).write_text(page(steps_json(a.steps)), encoding="utf-8")
    print(f"wrote {a.out}")


if __name__ == "__main__":
    main()
