//! The coordinator (docs/coordinator.md): the lead's agent hands work to any worker over HTTP and
//! takes the results back. One planner, many workers: the agent plans from the build's records,
//! which it alone writes; a worker only asks for work that fits it, does it, and hands it back.
//!
//! Two kinds of work, by what a worker can reach (§2):
//! - **Jobs** of the plan (crate::agent::steps::SHARED: z6 tiles, terrain, slope, tree cover,
//!   landmark candidates and peaks), for workers that mount the NAS (a member's agent). A
//!   worker's job saves through the coordinator: its hand-off (its manifest changes and done record,
//!   one per job) is journaled on this Mac's disk, written whole, then merged into the records by the
//!   agent (buildstore::handoff::merge_from), all of it or none.
//! - **Tasks** (`task`): pure work a running job offers, for any worker.
//!
//! Leases (`lease`) say who does what; this Mac's own jobs hold them too, so a job is never done
//! twice and a worker that goes quiet (or pauses for its conditions: it doesn't beat) gives its work
//! back; while the build is paused, every lease is held. A hand-off
//! for a lease that's gone is refused (410): its work was offered again, and a late save could put
//! an older build in the manifest. The token, the jobs' leases and what each z6 tile cost are kept on
//! this Mac's disk, so the agent restarting (a new app) is a pause to every worker, nothing more.
//!
//! Workers find it as coordwire::lead says (the lead each Mac's agent keeps, from its beats'
//! answers, `Coordinator::reach`; else the declared lead's host's addresses): its addresses
//! (Tailscale's first, then the LAN's) and the token the Macs' agents carry. Its addresses: the workers' under `/work/`, the
//! build page at its root and the page's data and the owner's asks under `/api/` (`API`), asked with
//! no key: it reads the build and takes the owner's asks (pausing, settings), never work. It answers
//! this Mac, its LAN and the
//! tailnet only, also through a proxy on this Mac from those alone (coordwire::net::reached), a request
//! naming this Mac and from no web page elsewhere (coordwire::net::ours, from_the_page); a running job's
//! (`/task/…`) from this Mac itself, through no proxy (coordwire::net::own).

pub mod asks;
pub mod beats;
pub mod brief;
pub mod broker;
pub mod brokers;
pub mod budgets;
pub mod client;
pub mod handoffs;
pub mod held;
pub mod history;
pub mod inbox;
pub mod jobspans;
pub mod kept;
pub mod lease;
pub mod maproutes;
pub mod memberpage;
pub mod notes;
pub mod releases;
pub mod sched;
pub mod task;

pub use broker::{Broker, Brokering};
// How workers reach the coordinator, and the headers its answers carry: the client side's
// (coordwire, task #916 step 6c).
pub use coordwire::{Contact, POOL_EPOCH, POOL_MEMBER};

use crate::agent::memguard::Floor;
use crate::agent::poolstore;
use anyhow::Result;
use buildstore::handoff::Handoff;
use lease::{Lease, Leases, Work};
pub use sched::{ask_cores, outside_cores, JOB_S};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The coordinator's port.
pub const PORT: u16 = coordwire::lead::PORT;
/// The address a coordinator (or a member's broker, or viewer) listens on: every interface, for
/// the other Macs; loopback alone in a unit test (`buildstore::out::testing`), whose members are in
/// the same process and reach it at 127.0.0.1 (coordwire::net::urls): a freshly built test binary is no
/// app a Mac's firewall lets its Tailscale or LAN addresses reach (#596).
pub fn listen_ip() -> &'static str {
    if buildstore::out::testing() {
        "127.0.0.1"
    } else {
        "0.0.0.0"
    }
}
/// How often a coordinator whose 127.0.0.1 is held tries again (`Coordinator::loopback_beside`).
const LOOPBACK_RETRY: std::time::Duration = std::time::Duration::from_secs(2);

/// A coordinator's listeners: on its port, and on 127.0.0.1 beside a wildcard one (its jobs'
/// address, `Coordinator::loopback_beside`), once it holds that.
pub struct Listeners {
    pub listener: std::net::TcpListener,
    pub loopback: Option<std::net::TcpListener>,
}

impl From<std::net::TcpListener> for Listeners {
    fn from(listener: std::net::TcpListener) -> Listeners {
        Listeners { listener, loopback: None }
    }
}

/// A test program's listeners of each port a coordinator, broker or viewer of it answered on,
/// kept open as it stopped (and those of `test_port`, from the start): the next of the program
/// on that port takes them (`listeners_on`), so no test running beside takes the port between.
/// (Let go, a test's port was taken by another test while its agent turned its viewer into a
/// coordinator, which then never started: #914.) A test only: a Mac's agent changes role by
/// restarting its process (docs/agent-parts.md §9.1), and a port kept open with nothing taking its
/// connections would leave every member's, page's and job's connection to a Mac that just
/// stopped hanging in its backlog where it is refused at once. (So filled only in a unit test,
/// `buildstore::out::testing`, where `close_kept_connections` takes and closes what a kept port is
/// sent meanwhile, as a refusal would.)
static KEPT: Mutex<BTreeMap<u16, Listeners>> = Mutex::new(BTreeMap::new());

/// The listeners for `port`, listened on anew; in a test program, the ones it kept for the port
/// (`KEPT`), and it never listens anew on a port of its own choosing (another test running beside
/// may hold it by now): refused, loudly, at once (#914; port 0 is any free port).
pub fn listeners_on(port: u16) -> std::io::Result<Listeners> {
    if buildstore::out::testing() {
        if let Some(l) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).remove(&port) {
            return Ok(l);
        }
        assert!(
            port == 0,
            "a test listened anew on port {port}, which this process kept no listener of: another test's may \
             hold it by now (#914); take a port from coord::test_port, which this process keeps"
        );
    }
    Ok(store::spawn::listen((listen_ip(), port))?.into())
}

/// A stopped coordinator's listeners: a test program keeps them for the next of it on their port
/// (`KEPT`); else closed (dropped), so a connection to the port is refused at once.
fn keep_listeners(l: Listeners) {
    if buildstore::out::testing() {
        if let Ok(a) = l.listener.local_addr() {
            for s in std::iter::once(&l.listener).chain(&l.loopback) {
                s.set_nonblocking(true).ok();
            }
            KEPT.lock().unwrap_or_else(|e| e.into_inner()).insert(a.port(), l);
            static KEEPER: std::sync::Once = std::sync::Once::new();
            KEEPER.call_once(|| {
                std::thread::Builder::new().name("kept-listeners".into()).spawn(close_kept_connections).ok();
            });
        }
    }
}

/// A test program's kept listeners (`KEPT`) take each connection and close it at once, as a port
/// nothing listens on refuses it: a client of a stopped coordinator fails then, as a Mac's does,
/// not after its own timeout with its connection waiting in the backlog (#1112: 15 s a request,
/// 15-60 s of each test asking a stopped lead).
fn close_kept_connections() {
    loop {
        {
            let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
            for s in kept.values().flat_map(|l| std::iter::once(&l.listener).chain(&l.loopback)) {
                // (Nonblocking: it takes only what waits, then lets the lock go.)
                while let Ok((c, _)) = store::spawn::accept(s) {
                    store::spawn::sockets(|| drop(c));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

thread_local! {
    /// Whether a unit test's coordinator (`buildstore::out::testing`) waits for its 127.0.0.1 held
    /// by another process (`loopback_beside`): only the test of that wait says so; any other fails
    /// at once.
    static LOOPBACK_WAITS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// How long `/api/hold` waits for this Mac's agent to answer (its control takes this Mac's own up
/// at once) before it says "asked": another member's waits for the agent's next round.
const HOLD_WAIT: Duration = Duration::from_secs(2);
/// How long a lease lasts without a heartbeat (workers beat every minute).
pub const TTL: Duration = Duration::from_secs(600);
/// How long a worker counts as around after its last request.
const AROUND: Duration = Duration::from_secs(120);

/// Why lease `l` lapsed, in the lead's history (a "lapse" event's note): what it was for, and that
/// its worker said nothing for a whole `TTL` (its agent stopped or out of the pool, or this
/// coordinator out of its reach), its work offered again.
pub fn lapse_why(l: &Lease) -> String {
    format!(
        "{}: no word from {} for {} min (its agent stopped, or couldn't reach this coordinator); offered again",
        l.what(),
        l.worker,
        TTL.as_secs() / 60
    )
}
/// How long a worker counts as looking for work after its last ask (an agent's idle slot asks
/// every few seconds): a task's `takers`.
const ASKING: Duration = Duration::from_secs(30);
/// The most of what a worker says it's doing (its progress, a failure's why) kept: characters.
const WHAT_MAX: usize = 200;
const WHY_MAX: usize = 3000;
/// The build page's data and the owner's asks, each at `/api/<name>` (the workers' calls are under
/// `/work/`).
pub const API: &[&str] = &[
    "live", "swarm", "history", "steps", "regions", "catalogs", "tocome", "built", "pause", "inputs", "act",
    "settings", "hold", "asked", "timings", "floors", "redo", "needs",
];

/// What a job's target cost last time (a z6 tile's, another shared step's, a task's): its peak memory
/// (MB) and its wall time, the worker it was measured on (None: the lead, or not said), and
/// the way its step was run then (`cost_version`), and its inputs' measures then (buildstore::costin;
/// none from a job before them, and a reader before them ignores them).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cost {
    pub peak_mb: u64,
    pub secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    /// The job run that measured it (jobrt::jobid). None: measured before job ids, or by a job of
    /// no lease.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<jobrt::jobid::JobId>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub v: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sizes: BTreeMap<String, u64>,
    /// Its target's run before's peak (MB), where that run was of the same way of its step, the way
    /// it runs now, on as many threads (`moved_from`): what `Coordinator::not_raised` weighs this
    /// run's peak against, a step's code moving its memory with its cost version unchanged showing as
    /// most of its reruns off their runs before on one side. Set by the lead as it takes the cost;
    /// None on a worker's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was_mb: Option<u64>,
}

/// The peak of `kept`, the run before of the target `new` measures (cost key `key`), when both are
/// of the way its step runs now (`cost_version`) on as many threads (as their sizes say them) and
/// neither is a drop: `Cost::was_mb`.
fn moved_from(the_plan: &dyn crate::agent::seam::Plan, kept: Option<&Cost>, new: &Cost, key: &str) -> Option<u64> {
    let k = kept?;
    let v = the_plan.cost_version(CostKey::parse(key).step);
    let threads = |c: &Cost| c.sizes.get("threads").copied();
    let same = k.v == v
        && new.v == v
        && threads(k) == threads(new)
        && !crate::needs::is_drop(k)
        && !crate::needs::is_drop(new);
    (same && k.peak_mb > 0 && new.peak_mb > 0).then_some(k.peak_mb)
}

/// A step whose reruns of the way it runs now show its memory moved with its cost version unchanged
/// (`Coordinator::not_raised`): its way, on which side (`lower`: they took less than their runs
/// before), how many targets moved so and of how many reruns that count, and the one off the most,
/// with its peaks before and now (MB) and the Mac of its run now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NotRaised {
    pub step: String,
    pub v: u32,
    pub lower: bool,
    pub targets: usize,
    pub reruns: usize,
    pub target: String,
    pub was_mb: u64,
    pub now_mb: u64,
    pub mac: String,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

fn is_zero64(v: &u64) -> bool {
    *v == 0
}

/// The way a step runs now, as far as its memory and time go (crate::agent::steps::cost_version:
/// a hash of the code versions its outputs are keyed by): a cost or floor measured another way
/// says nothing of what a run takes now. Ways are equal or not, never ordered. A task's kind: its
/// offering step's way and its own memory version's. A step or task kind that declares no
/// versions, or a name the table doesn't know: 0.
#[cfg(test)]
pub fn cost_version(step: &str) -> u32 {
    crate::agent::seam::for_tests().cost_version(step)
}

/// A z6 tile's predicted peak memory (MB): what it took last time, else about ten times its extract (the
/// densest measured: 6.6 GB for 668 MB), and never under 3.7 GB (the canopy step's).
pub fn unit_peak(unit_v: u32, costs: &BTreeMap<String, Cost>, unit: &str, piece: u64) -> u64 {
    costs
        .get(unit)
        .filter(|c| c.v == unit_v)
        .map(|c| c.peak_mb)
        .unwrap_or_else(|| (piece >> 20).saturating_mul(10).max(3700))
}

/// What a task of `kind` for `unit` (its spec's) costs is kept under: "tail 6/x/y", "bldtile 8/x/y",
/// "treeblock 8/x/y" (a row's first block), "terrainsub 8/x/y" (a group's first subtree).
pub fn task_cost_key(kind: &str, unit: &str) -> String {
    CostKey { step: kind, target: unit }.to_string()
}

/// What a job of `step` for `target` costs is kept under (`CostKey`): a z6 tile's by its target
/// alone (as before other steps were offered), another step's as "<step> <target>".
pub fn cost_key(step: &str, target: &str) -> String {
    CostKey { step, target }.to_string()
}

/// A cost key: the step (or task kind) and target a cost is kept under, written as `cost_key` and
/// `task_cost_key` write it, and read back by `parse` alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CostKey<'a> {
    pub step: &'a str,
    pub target: &'a str,
}

impl<'a> CostKey<'a> {
    /// `key` read back: "<step> <target>", or a z6 tile alone, unit's. Any other key without a
    /// space is a step's own, of no target: never unit's.
    pub fn parse(key: &'a str) -> Self {
        match key.split_once(' ') {
            Some((step, target)) => CostKey { step, target },
            None if codecs::tile::TileId::parse(key).is_some_and(|u| u.z == 6) => CostKey { step: "unit", target: key },
            None => CostKey { step: key, target: "" },
        }
    }
}

impl std::fmt::Display for CostKey<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.step == "unit" {
            f.write_str(self.target)
        } else {
            write!(f, "{} {}", self.step, self.target)
        }
    }
}

/// The memory a job of `step` for `target` is predicted to take (MB), by its step's model
/// (crate::needs, its costs alone; `size` sizes its first guess, `first_guess`).
#[cfg(test)]
pub fn job_peak(
    the_plan: &'static dyn crate::agent::seam::Plan,
    costs: &BTreeMap<String, Cost>,
    step: &str,
    target: &str,
    size: u64,
) -> u64 {
    crate::needs::Book::new(the_plan, costs)
        .need(step, target, 0, first_guess(the_plan.cost_version("unit"), costs, step, target, size))
        .mem_mb
}

/// The memory a job of `step` for `target` is guessed to take (MB) when none of its step has been
/// measured (crate::needs' last resort): a z6 tile's by `unit_peak` (`size` its extract's bytes);
/// candidates' as the z6 tile's (they read the same extract, with one of the z6 tile's programs: `size` its
/// bytes too); another step's `size`, the estimate it was offered with (a step offered by an input
/// measure, crate::needs::OFFERED_BY: that measure, read by crate::needs::Book::mem as such).
pub fn first_guess(unit_v: u32, costs: &BTreeMap<String, Cost>, step: &str, target: &str, size: u64) -> u64 {
    match step {
        "unit" | "pois" => unit_peak(unit_v, costs, target, size),
        _ => size,
    }
}

/// A step's work offered to the workers that mount the NAS: its targets in plan order (target, key,
/// size: a z6 tile's or candidates' extract bytes, the 3D buildings' rows (crate::needs::OFFERED_BY),
/// another step's predicted peak memory in MB where its plan derives one, else 0). A job
/// takes as many as fit the batch length by their measured times (`pick_every`), but the lead's own planned
/// job (`job`: its id), granted whole and to the lead alone, a portable step's to any member by fit
/// (crate::agent::every::grants), with the arguments its plan chose that aren't a Mac's (`args`:
/// content names, the pass's date; crate::agent::job_cmd builds its command from them on every Mac).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub step: String,
    pub targets: Vec<(String, String, u64)>,
    pub job: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

/// How a grant was sized, for its log line (`Shared::pack`): "; sized to N min at its Mac's
/// speed", or, its Mac's speed (or a target's own run's Mac's) not measured, at the lead's (another
/// Mac's run counted twice; crate::needs::Book::secs_on).
fn sized_words(p: &sched::Pick, worker: &str) -> String {
    match p.sized {
        Some((s, true)) => format!("; sized to {:.1} min at its Mac's speed", s as f64 / 60.0),
        Some((s, false)) => format!(
            "; sized to {:.1} min at the lead's speed: {}'s isn't measured (another Mac's run of {} counted twice)",
            s as f64 / 60.0,
            crate::paces::mac_of(worker),
            p.step
        ),
        None => String::new(),
    }
}

/// What a job's "lease" event keeps of its grant (docs/formats.md, The history; the job's page,
/// "Predicted and placed"): the time it was sized to and whether by its Mac's own runs (`sized_s`,
/// `own`: its needs over its Mac's supply, `sched::Sched::batch_secs`), the threads and memory it
/// was granted (`threads`, `mem_mb`, MB, on its threads) and its disk (`disk_mb`), why it went
/// to its Mac (`why`, placement's words: `sched::Sched::placed_start`), and the NAS weight it was
/// granted under (`nas_w`, thousandths of the NAS, and `nas_measured`, whether by its targets'
/// measured rates: `sched::Pick::nas`; neither with the NAS budget off).
fn granted_data(p: &sched::Pick) -> serde_json::Value {
    let mut v = serde_json::json!({ "threads": p.threads, "mem_mb": p.mem_mb, "disk_mb": p.disk_mb });
    if let Some((s, own)) = p.sized {
        v["sized_s"] = s.into();
        v["own"] = own.into();
    }
    if let Some((w, measured)) = p.nas {
        v["nas_w"] = w.into();
        v["nas_measured"] = measured.into();
    }
    if let Some(w) = &p.why {
        v["why"] = w.clone().into();
    }
    v
}

/// A worker, as its requests describe it.
#[derive(Clone, Debug, Serialize)]
pub struct Worker {
    /// "native": an agent (the only kind since pages stopped helping, #875).
    pub kind: String,
    pub label: String,
    /// The work it does (the shared steps it builds: crate::agent::steps::SHARED; "tail", "bldtile": tasks),
    /// the memory it spares (MB) and its cores.
    pub can: Vec<String>,
    pub mem_mb: u64,
    pub cores: u32,
    /// The app it runs (an agent's: jobrt::sys::app_version), when it says.
    pub app: Option<String>,
    /// Its Mac's capacity, as its last ask said (an older agent's: none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cap: Option<Capacity>,
    /// Its last ask, for why it gets no work (`/api/swarm`).
    #[serde(skip)]
    pub ask: Option<Ask>,
    #[serde(skip)]
    pub seen: Instant,
    /// When it last asked for work.
    #[serde(skip)]
    pub asked: Option<Instant>,
    pub what: String,
    pub done: u32,
    pub failed: u32,
}

/// The `gc` job's ask of `/gc/removing` (the content names a sweep is about to remove) and of
/// `/gc/orphans` (those the orphan sweep found).
#[derive(Deserialize)]
struct GcRemoving {
    names: Vec<String>,
}

/// The newest complete OSM pass the records it serves name (`sources/osm/<date>/pass`,
/// inputs::osmpass::latest_pass_in): what GC takes a pass's sources by (crate::agent::gc::by_the_queue),
/// never a pass's summary on the NAS, there before its hand-off is merged. None while it serves none.
fn newest_pass_of(s: &Shared) -> Option<String> {
    s.brief.as_ref().and_then(|b| inputs::osmpass::latest_pass_in(&b.held.brief.manifest))
}

/// The `gc` job's ask of `/gc/chunk` (crate::agent::gc::Lead::chunk).
#[derive(Deserialize)]
struct GcChunk {
    max: usize,
    #[serde(default)]
    dry: bool,
}

/// The `gc` job's word of `/gc/gone`: what it removed, and what it was told and didn't (it yielded).
#[derive(Deserialize)]
struct GcGone {
    #[serde(default)]
    gone: Vec<String>,
    #[serde(default)]
    released: Vec<String>,
}

/// The newest lease granted (its epoch's, the next's number less one).
fn newest_lease(s: &Shared) -> jobrt::jobid::JobId {
    jobrt::jobid::JobId { epoch: s.leases.epoch, n: s.leases.next().saturating_sub(1) }
}

/// What the request handlers and the agent share.
#[derive(Debug)]
pub struct Shared {
    /// The scheduler's state (`sched::Sched`): what every grant is decided from, by its rules alone.
    pub sched: sched::Sched,
    /// The pass, and the plan's work a worker that mounts the NAS may do, a step at a time in plan
    /// order. A worker's come from the far end; this Mac's own jobs take the near end.
    pub pass: String,
    /// The number of the lead's plan the offers came from (crate::agent::plan::PlanView::n): each
    /// grant carries it (`Grant::plan`).
    pub plan: u64,
    /// The number of the lead's plan running now (`Coordinator::plan_started`; 0: none yet): a
    /// cancel told meanwhile is noted at it, so that plan's offers, set after, leave its target
    /// out (lease::Cancelled).
    pub planning: u64,
    /// A resumable job offered to the one worker whose Mac holds its progress (its name, and the
    /// job as an offer: its step, its target and key, `offer_resume`; crate::agent::resume), to
    /// no other, whatever pass is offered.
    pub resume: Option<(String, Offer)>,
    pub tasks: task::Tasks,
    /// The build's pause (jobrt::control), while it's paused: no work is given, a worker's beat is
    /// told (its job pauses too), and no lease lapses. Kept in `pause.json`, so a restart keeps it.
    pub paused: Option<jobrt::control::Pause>,
    /// When the pause last changed, as the ask said (unix seconds): an ask older than that (a Mac's
    /// held while it couldn't reach this one) is passed over.
    pub pause_at: u64,
    /// What happened, the last week's (`history`): the build page's activity.
    pub history: history::History,
    /// The history's days let go (`history::History::let_go`) when the scheduler's discounts were
    /// last made from it whole (`note`).
    lefts_at: u64,
    /// The jobs' spans, logs and records by job id (jobspans: the lead's alone).
    pub jobspans: Option<Arc<jobspans::Store>>,
    /// The pool's lead (docs/pool.md §6.6): why it grants nothing now (its view not fresh, no longer
    /// leading), workers told to ask again in a moment.
    pub moving: Option<String>,
    /// When the pool's agent last said whether it grants (`set_moving`; this Mac's wall clock, unix
    /// s): None out of the pool. Not told for `UNTOLD_S` (its process held up, or its Mac asleep
    /// and just woken, its step not run yet), it grants nothing, as if moving: its agent may have
    /// lost the lead since (the declaration naming another member).
    pub told: Option<u64>,
    /// The app the newer of the readers' switches was recorded on (the regions', the elevation
    /// datasets': inputs::inputs::regions::read::switch_app), as the lead's agent last read it: no
    /// work for an older app, whatever else it matches.
    pub min_app: Option<String>,
    /// The pool's member this coordinator is (its agent's), while it leads: every answer says so,
    /// with its epoch (`POOL_MEMBER`, `POOL_EPOCH`), so a member tells its lead's coordinator from
    /// another's (its reach, crate::pool::reachable). None while its Mac has lost the NAS.
    pub pool_member: Option<String>,
    /// The epoch its agent's driver leads in and its member, as its last step said
    /// (`Coordinator::set_led`): every beat's answer carries the member while it's the epoch the
    /// leases are granted in and `pool_member` is said (`held::Answer::leading`), so a member learns
    /// its lead without the NAS (docs/coordination.md steps 8a, 8c).
    pub led: Option<(u64, crate::pool::Member)>,
    /// Its addresses and page as its agent last asked (`Coordinator::reach`): what its beats'
    /// answers give the members while it leads.
    pub reach: Option<held::Reach>,
    /// The records' brief its agent last saved whole while leading (`Coordinator::set_brief`),
    /// served by `GET /pool/brief` (crate::coord::brief, docs/coordination.md step 8d); None
    /// before the first save, or not leading.
    pub brief: Option<Arc<brief::Served>>,
    /// Where the members' messages to this Mac's member go (`/pool/mail`, `inbox`): its agent's
    /// (`Coordinator::set_inbox`); None, refused (the member keeps them queued).
    pub inbox: Option<std::sync::Arc<inbox::Inbox>>,
    /// Where the members' hand-offs go (`/pool/handoff`, crate::coord::handoffs): its agent's
    /// (`Coordinator::set_handoffs`); None, refused (the member keeps them).
    pub handoffs: Option<std::sync::Arc<handoffs::Handoffs>>,
    /// The owner's asks it keeps (`/pool/hold`, `/pool/settings`; crate::coord::asks), in its store.
    pub asks: asks::Lead,
    /// The Wikimedia budget's windows, the answers' lease and the members' resume progress
    /// (crate::coord::budgets): the last two in its store.
    pub small: budgets::Small,
    /// Its Mac's name, the build in a line and its flags (crate::agent::flags) as its agent last
    /// said them (`Coordinator::set_said`): each beat's answer carries them to the members' menu
    /// bars (`held::Answer::lead`).
    pub said: Option<(String, crate::agent::Verdict, Vec<crate::agent::flags::Flag>)>,
    /// The members' beats its agent's pool side hears by HTTP (`/pool/beat`, crate::coord::beats):
    /// its (`Coordinator::set_beats`); None, the beats' heartbeats and statuses not taken.
    pub beats: Option<std::sync::Arc<beats::Beats>>,
    /// The page's files its agent hands it on the lead (`Coordinator::page`, docs/coordination.md
    /// step 4): the forecast's input and the page's regions, each with when it was handed (unix ms).
    pub page: PageFiles,
    /// The build page's acceptances of the gate's warnings (`/api/inputs`), for the agent to write
    /// (inputs::inputs::apply_ask).
    pub inputs_asks: Vec<inputs::inputs::Ask>,
    /// The owner's asks to build targets again (`/api/redo`: `scenic redo`), for the agent to keep
    /// and run (crate::agent::redo).
    pub redo_asks: Vec<crate::agent::redo::Ask>,
    /// The lead's own Mac's capacity (`Coordinator::set_capacity`), as its members' asks carry theirs.
    pub own_cap: Option<Capacity>,
    /// The probes failed in a row, the last first (0: the last landed): at `NAS_FAILED_RUN` or more
    /// the lead's slots' ramp holds and its stretch starts again (crate::agent's `tend_ramp`); one
    /// alone (a hiccup every few hours, probes being half an hour apart) is neither.
    pub nas_failures: u32,
    /// The pacing of the pool's NAS work (jobrt::budget::nas::Pace): its window is `nas`'s and
    /// `nas_own`'s (`Limits::window`); read by the lead's waiting lines (`Coordinator::nas_paced`).
    pub nas_pace: jobrt::budget::nas::Pace,
    /// The probes the lead's prober keeps (`nas_prober`'s, as read from and written to its store,
    /// `kept::PROBES`), and the disks' busy shares it read last (%): the status's.
    pub nas_probes: Vec<jobrt::budget::nas::Probe>,
    pub nas_disks: Vec<f64>,
    /// The NAS's mount as the prober last read it (`NasMount`), each `MOUNT_EVERY_S`.
    pub nas_mount: Option<NasMount>,
    /// Why each worker's last ask was granted fewer jobs than it wanted (`pack`: the packing's
    /// refusal, in words), and when (unix s); none once an ask got all it wanted. The status's
    /// (`Coordinator::refusals_with`): why nothing more runs on a Mac.
    pub refused: BTreeMap<String, (u64, sched::Held)>,
    /// Of the work done (`sched::Sched::done`), which job did each (step, target) and on which
    /// worker (the worker's name it asked under; this Mac's own, `me`): the lead's merge refusing a
    /// job's hand-off lets go of the done entries that job made alone (`Coordinator::merged`), and
    /// holds its targets in backoff against that worker. Kept as `done` is: let go with it.
    pub done_by: BTreeMap<(String, String), (jobrt::jobid::JobId, String)>,
    /// The targets whose hand-offs the lead's merge refused, one after another with none taken
    /// between (step, target) → `HandoffRefusal`: the status's `handoffs_refused`, flagged 2+ times
    /// (crate::agent::flags, refused). Gone once a hand-off of it is merged, or the plan offers it
    /// no more. Counted again from the history at the lead's start (`seed_backoff`), as the
    /// failures' holds are.
    pub handoffs_refused: BTreeMap<(String, String), HandoffRefusal>,
    /// Each Mac's failed jobs of each step lately and its good ones, toward its brake on the step
    /// (`job_failed`, sched::Brakes): counted again from the history at the lead's start
    /// (`seed_backoff`).
    pub brakes: sched::Brakes,
    /// Each worker's asks answered over the last `ANSWERS_S`, oldest first (`answered`): what the
    /// lead's departure lines name (crate::agent::forecast::departures, `Coordinator::answers`).
    pub answers: BTreeMap<String, std::collections::VecDeque<Answer>>,
    /// Tasks brokered by every member (docs/pool.md §8; crate::agent::brokering): the members and
    /// their brokers, as the agent last read their heartbeats. None: the switch off, the
    /// coordinator as it was (no page from elsewhere, a take-up's leases in place
    /// of its own).
    pub brokers: Option<brokers::Brokers>,
    /// Where the token, leases, costs and journal are kept.
    dir: PathBuf,
    /// The time its leases, workers' paces and their being around are reckoned in (a test's
    /// virtual one).
    pub clock: std::sync::Arc<dyn store::clock::Clock>,
    /// How long a request's headers may take, and an idle kept-alive connection stay open, in ms
    /// (`http::HEADERS_MAX`; a test's shorter, set before it connects). Read by the accept loop
    /// without this lock (#1112 review: a handler holding it never holds up a connection).
    pub headers_max_ms: Arc<std::sync::atomic::AtomicU64>,
    /// The page's view of the lead (crate::agent::pageview, the lead's in the pool): `/api/swarm`
    /// and `/api/regions` answered from it once it has the lead's view (the forecast, `page`, and
    /// the history's parts from this coordinator's memory).
    pub pageview: Option<Arc<crate::agent::pageview::PageView>>,
    /// This Mac's live store (crate::agent::live): `/api/live`. None: not given one (503).
    pub live: Option<Arc<crate::agent::live::Store>>,
    /// The build page's Catalogues map (crate::agent::cataloguesview): `/api/catalogs`. None: not
    /// given one (503).
    pub catalogues: Option<Arc<crate::agent::cataloguesview::CataloguesView>>,
    /// The map and its log's batches (store::map::feed, the lead's log writer's): `/map/changes`,
    /// `/map/snapshot` (maproutes). None: not the lead (503).
    pub maplog: Option<Arc<store::map::feed::Feed>>,
    /// GC's queue beside the map's log (store::map::gc, the lead's): the `gc` job's chunks taken and
    /// marked deleted in it before they go (`/gc/chunk`, crate::agent::gc::Lead). None: not the
    /// lead (503).
    pub gc: Option<Arc<store::map::gc::GcQueue>>,
    /// The build page's map's finished tiles (crate::agent::builtview): `/api/built`. None: not
    /// given one (503).
    pub built: Option<Arc<crate::agent::builtview::BuiltView>>,
    /// The build page's regions as this Mac's agent last made them (crate::agent::regionsview):
    /// `/api/regions` out of the pool. None: not made yet (`making`).
    pub regions: Option<Arc<serde_json::Value>>,
    /// Each region's targets built of all by step (crate::agent::build::region_steps), as this
    /// Mac's agent last counted them (`{at, regions: {id: {step: [built, all]}}}`), and when a page
    /// last asked: the lead (or a Mac out of the pool) counts them only while asked
    /// (`REGION_STEPS_ASKING`). `/api/regions` with `steps`.
    pub region_steps: Option<Arc<serde_json::Value>>,
    pub region_steps_asked: Option<Instant>,
    /// Each Mac's tiles to come in the lead's last forecast (crate::agent::forecast::ToCome), and in
    /// the one before it: `/api/tocome` (a page that read the swarm's forecast just before a new one
    /// came still gets its tiles). None: this Mac made none (a member's: the page asks the lead).
    pub tocome: Option<Arc<crate::agent::forecast::ToCome>>,
    pub tocome_before: Option<Arc<crate::agent::forecast::ToCome>>,
    /// A viewer alone (`Coordinator::viewer`): a member's port with no broker (tasks brokered by
    /// every member off): its live store and settings, nothing else.
    pub viewer: bool,
    /// A member's broker (`Broker`): the tasks of its Mac's own jobs alone. Its answers say epoch 0
    /// and its member (`http::stamp`): no lead, so a member that kept its way here after a change
    /// of lead reads the lead's contact again.
    pub broker: bool,
    /// The app's releases it keeps and serves (crate::coord::releases, its Mac's
    /// `<home>/app/releases/`), as its agent set them (`set_releases`); None: none (a test's).
    pub releases: Option<PathBuf>,
    /// This Mac's agent's folder and the NAS's project folder (None: away), where the owner's
    /// settings lie (`/api/settings`, crate::agent::settings; `set_settings`). None: not said yet.
    pub settings: Option<(PathBuf, Option<store::nasfs::NasRoot>)>,
    /// How long `/api/hold` waits for this Mac's agent to answer before it says "asked"
    /// (`HOLD_WAIT`; a test's, long enough that only an answer ends it).
    pub hold_wait: Duration,
    /// The build pages' asks to cancel a job or try a target again (`/api/act`), for this Mac's
    /// agent to act on (crate::pool::driver::Act).
    pub page_acts: Vec<crate::pool::driver::Act>,
    /// Its state in the pool's store on this Mac's disk (`kept`, docs/coordination.md §4; task
    /// #878): told of each change saved, opened by `Coordinator::start_on`.
    pub keep: Arc<kept::Kept>,
}

/// How long a target waits on the NAS budget before the status says so (s).
pub const NAS_WAIT_SAY_S: u64 = 30 * 60;

impl Shared {
    /// A job of `step` failed on `worker` now (the backoff's: `finish_failed`, "/work/fail",
    /// "/work/done" failed), held on `held`, not `excused` (its Mac's fault: `Fail::excused`):
    /// toward its Mac's brake on the step once those are built well on another Mac
    /// (sched::Brakes, `job_done`).
    fn job_failed(&mut self, worker: &str, step: &str, held: &[&String], excused: &str) {
        if excused.is_empty() {
            let (b, unix) = (self.asks.settings.backoff(), self.wall_s());
            self.brakes.job_failed(&b, worker, step, held, unix);
        }
    }

    /// A job of `step` done well on `worker` at `at` (unix s), its targets `done`: the other Macs'
    /// failed jobs it leaves counted (sched::Brakes), those that reach their brake keeping the
    /// whole step from their Mac as a target's failure keeps the target (`sched::brake_key`,
    /// doubling as those do), said in the log and the history ("brake"), as the asks it refuses
    /// say (`sched::brake_words`).
    fn job_done(&mut self, worker: &str, step: &str, done: &[String], at: u64) {
        let now = self.now();
        let b = self.asks.settings.backoff();
        let key = sched::brake_key(step);
        let braked: Vec<String> = self
            .failed
            .keys()
            .filter(|(m, k)| *k == key && self.braked(m, step, now))
            .map(|(m, _)| m.clone())
            .collect();
        for mac in self.brakes.job_done(&b, worker, step, done, at, |m| braked.iter().any(|x| x == m)) {
            let e = self.sched.failed.entry((mac.clone(), key.clone())).or_insert((now, 0));
            *e = (now, e.1 + 1);
            let hold = b.hold(e.1);
            let said = format!(
                "{}, for {}",
                sched::brake_words(step, &b).replace("this Mac", &mac),
                jobrt::timings::secs(hold.as_secs_f64())
            );
            eprintln!("coordinator: {said}");
            self.history.add(history::Event {
                worker: Some(mac),
                step: Some(step.to_string()),
                note: said,
                ..history::Event::new("brake")
            });
        }
    }

    /// `e` in the history (`history::History::add`); its number. A job's end that held its progress
    /// estimates to its end (`history::Event::left`) moves how the scheduler discounts them
    /// (`sched::Sched::set_lefts`, task #1505 review): its ratios put in among them, and all made
    /// again from the week the history keeps once its file is rewritten (its older events gone).
    fn note(&mut self, e: history::Event) -> u64 {
        let ratios = history::left_ratios_of(&e).map(|(step, r)| (step.to_string(), r));
        // (A job's end sets or clears what is left of its targets' stopped runs, task #1454: a good
        // end that stopped nothing part way clears its targets; any other is read from the week's
        // history again, forecast::partials.)
        let ended = e.job.is_some() && matches!(e.kind.as_str(), "end" | "done" | "fail");
        let part_way = e.progress.as_ref().is_some_and(|p| p.done > p.since && p.done < p.total && p.secs > 0.0);
        let cleared = (e.ok == Some(true) && !e.targets.is_empty() && !part_way)
            .then(|| (e.step.clone().unwrap_or_default(), e.targets.clone()));
        // (A job ended well: its Mac does its step, its targets built well, toward the others'
        // brakes on it.)
        let good = sched::good_job(&e).map(|(w, step)| (w.to_string(), step.to_string(), e.targets.clone()));
        let at = if e.t > 0 { e.t } else { self.wall_s() };
        let n = self.history.add(e);
        if let Some((w, step, done)) = good {
            self.job_done(&w, &step, &done, at);
        }
        // (A day let go of by the history's memory drops its events older than the week: the stops
        // among them leave with them, read again as the discounts below are.)
        let rewritten = self.history.let_go() != self.lefts_at;
        match cleared.filter(|_| ended && !rewritten) {
            Some((step, targets)) => self.sched.clear_stopped(&step, &targets),
            None if ended || rewritten => {
                let events = self.history.all();
                self.sched.set_stopped(&events);
            }
            None => {}
        }
        if rewritten {
            self.lefts_at = self.history.let_go();
            let by = self.history.left_ratios();
            self.sched.set_lefts(by);
        } else if let Some((step, r)) = ratios {
            self.sched.lefts.add(&step, &r);
        }
        n
    }

    /// Each member's fresh capacity (`Coordinator::capacities`): `me`'s own first.
    fn capacities(&self, me: &str) -> Vec<(String, Capacity)> {
        let now = self.now();
        // (A capacity is refreshed only by an ask: a busy member's, older than `CAP_FRESH_S`, left out.)
        let unix = self.wall_s();
        let fresh = |c: &Capacity| unix.saturating_sub(c.at) < CAP_FRESH_S;
        let own = self.own_cap.clone().filter(fresh).map(|c| (me.to_string(), c));
        let others = self
            .workers
            .iter()
            .filter(|(_, w)| now.saturating_duration_since(w.seen) < AROUND)
            .filter_map(|(n, w)| Some((n.clone(), w.cap.clone().filter(fresh)?)));
        own.into_iter().chain(others).collect()
    }

    pub fn now(&self) -> Instant {
        self.clock.now()
    }

    /// One reading of the pacing (jobrt::budget::nas::Pace, task #1417), the lead's prober's every
    /// `Tuning::read_s`, by the bounds the pool's settings give (`k`): every Mac's NAS answers
    /// (`pool_answers`: the capacities of `me` and of the workers around, whatever their asks' age,
    /// as each beat keeps their answers new and a reading judges them by their own `nas_at`, a
    /// stale one only from a Mac holding leased jobs; `me`'s read from this Mac's live store now),
    /// whether a Mac holding leased jobs whose app sends answers (`nas_at` set) gave none fresh,
    /// and the NAS's disks (`disks`; None: not read)
    /// against the target `pct`, beside the weight the pool's leased jobs hold now (weighed by the
    /// limits as probed) and the least room a job held back for the budget needed of the window, as
    /// its refusal weighed it (`Sched::nas_wants`);
    /// the window it gives, and whether a job beside nothing goes (`Pace::lone`), set in `nas` and
    /// `nas_own`.
    fn pace_nas(&mut self, me: &str, disks: Option<&[f64]>, pct: u32, k: &jobrt::budget::nas::Tuning) {
        let (now, t) = (self.now(), self.wall_s());
        if let (Some(l), Some(c)) = (&self.live, self.own_cap.as_mut()) {
            l.answer_in(c, t, k);
        }
        let (in_use, wants) =
            self.nas_room(now, true).map_or((0, None), |(_, running, _, _)| (running, self.nas_wants(now)));
        let own = self.own_cap.iter().map(|c| (me.to_string(), c.clone()));
        let caps: Vec<(String, Capacity)> =
            own.chain(self.workers_around().filter_map(|(n, w)| Some((n.clone(), w.cap.clone()?)))).collect();
        let holding: BTreeSet<&str> = self.leases.live(now).map(|l| crate::paces::mac_of(&l.worker)).collect();
        let answers = pool_answers(&caps, &holding, t, k);
        let moving = self.sched.nas.as_ref().map_or_else(Vec::new, |l| pool_moving(&caps, l, t, k));
        // (A Mac whose capacity no live store set (`nas_at` 0: a dry run's, a test's) says nothing
        // of the NAS.)
        let sends = |m: &str| caps.iter().any(|(n, c)| crate::paces::mac_of(n) == m && c.nas_at != 0);
        let blind = holding.iter().any(|m| sends(m) && !answers.iter().any(|a| a.mac == *m && a.fresh));
        let s = jobrt::budget::nas::Sample {
            t,
            answers: &answers,
            blind,
            busy: disks,
            pct,
            in_use,
            moving: &moving,
            wants,
        };
        self.nas_pace.read(&s, k);
        let (window, alone, sc) = (self.nas_pace.window(), self.nas_pace.lone(), &mut self.sched);
        for l in [&mut sc.nas, &mut sc.nas_own].into_iter().flatten() {
            (l.window, l.small, l.alone) = (window, k.small, alone);
        }
    }

    /// The Macs whose room the scheduler weighs a target against (`Sched::too_big`, its spread's
    /// bound: `Sched::set_step_rooms`): the workers heard from within `AROUND` by their last asks,
    /// this Mac's own with its capacity (`own_cap`), as a member's carries its (its ask is kept
    /// without it, `ask_own`). A paused Mac still beating is among them.
    fn macs(&self) -> Vec<(String, Ask)> {
        let me = &self.sched.lead_name;
        let own =
            self.workers.get(me).and_then(|w| w.ask.as_ref()).map(|a| Ask { cap: self.own_cap.clone(), ..a.clone() });
        self.workers_around()
            .filter_map(|(n, w)| Some((n.clone(), if n == me { own.clone()? } else { w.ask.clone()? })))
            .collect()
    }

    /// The scheduler's spreads bounded by the rooms of the Macs around now (`macs`).
    fn take_rooms(&mut self) {
        let macs = self.macs();
        self.sched.set_step_rooms(macs.iter().map(|m| &m.1));
    }

    /// The workers heard from within `AROUND`, by name.
    fn workers_around(&self) -> impl Iterator<Item = (&String, &Worker)> {
        let now = self.now();
        self.workers.iter().filter(move |(_, w)| now.saturating_duration_since(w.seen) < AROUND)
    }

    /// Its wall clock now (unix s): the real one, or a test's (`clock`).
    pub fn wall_s(&self) -> u64 {
        held::wall(self)
    }

    /// The worker the job of hand-off `a` ran on, under the name it asked by: as its done entries
    /// say (`done_by`), else its lease while it lives, else the Mac of its "done" event (a member's
    /// job) or "end" event (a lead's own: this Mac's, or a lead's before it, moved since) in the
    /// history. None: none of them names it.
    fn refused_worker(&mut self, a: &crate::pool::records::Again) -> Option<String> {
        let by = a.targets.iter().find_map(|(t, _)| {
            self.done_by.get(&(a.step.clone(), t.clone())).filter(|(j, _)| *j == a.job).map(|(_, w)| w.clone())
        });
        let now = self.now();
        by.or_else(|| self.leases.live(now).find(|l| l.job() == a.job).map(|l| l.worker.clone())).or_else(|| {
            self.history
                .all()
                .iter()
                .rev()
                .find(|e| e.job == Some(a.job) && matches!(e.kind.as_str(), "done" | "end"))
                .and_then(|e| e.worker.as_deref().map(|w| crate::paces::mac_of(w).to_string()))
        })
    }

    /// The jobs' leases saved: in the store's memory at once, on its disk by its writer (a handler
    /// answers once they are: `http::json`).
    fn save_leases(&self) {
        let (meta, each) = self.leases.kept();
        self.keep.leases(meta, each);
    }

    /// The measures saved (`save_leases`).
    fn save_costs(&self) {
        self.keep.measures(&self.costs, &self.floors, &self.disks, &self.job_disks, &self.fills);
    }

    /// Disk floors seen (by cost key, MB): each kept where it's more than the one kept. One of the
    /// OSM pass (`osm-pass <date>`) puts the earlier passes' away. True when any changed.
    fn add_disks(&mut self, disks: &[(String, u64)]) -> bool {
        self.needs_rev += 1;
        let mut any = false;
        for (u, mb) in disks {
            // (A target measured at 0 MB keeps its 0: its own measure, not its step's prior.)
            if self.disks.get(u).is_some_and(|old| old >= mb) {
                continue;
            }
            if u.starts_with("osm-pass ") {
                self.disks.retain(|k, _| !k.starts_with("osm-pass ") || k == u);
            }
            self.disks.insert(u.clone(), *mb);
            any = true;
        }
        any
    }

    /// The disk a job of `step` took over its run (MB): one of its step's last `JOB_PEAKS`.
    fn add_job_disk(&mut self, step: &str, mb: u64) -> bool {
        if step.is_empty() || mb == 0 {
            return false;
        }
        let v = self.job_disks.entry(step.to_string()).or_default();
        v.push(mb);
        let n = v.len().saturating_sub(JOB_PEAKS);
        v.drain(..n);
        true
    }

    /// A job of `step` over `targets` took `mb` on the disk over its run: when that's past its
    /// targets' own output by `FILL_MIN` or more, and at least half the fill kept, it filled its
    /// shared cache (crate::needs::CACHES), the excess that cache's fill (a warm run's leaves it, a
    /// part refilled after an eviction too). True when it changed.
    fn note_fill(&mut self, step: &str, targets: &[String], mb: u64) -> bool {
        let Some(cache) = crate::needs::cache_of(step) else { return false };
        let own = targets.iter().map(|t| self.measured(step, t).map_or(0, |m| m.disk_mb));
        let extra = mb.saturating_sub(crate::needs::batch_disk(step, own));
        if extra < FILL_MIN || extra.saturating_mul(2) < self.fill_mb(cache) {
            return false;
        }
        self.fills.insert(cache.to_string(), extra);
        true
    }

    /// Costs measured (by `worker`): each in place of what was kept, and of its target's floor;
    /// a rerun of the same way on as many threads noting its run before's peak (`Cost::was_mb`).
    fn add_costs(&mut self, costs: impl IntoIterator<Item = (String, Cost)>, worker: &str) {
        self.needs_rev += 1;
        for (u, c) in costs {
            self.floors.remove(&u);
            let was_mb = moved_from(self.the_plan, self.costs.get(&u), &c, &u);
            self.costs.insert(u, Cost { worker: Some(worker.to_string()), was_mb, ..c });
        }
    }

    /// The steps whose memory moved with its cost version unchanged (`NotRaised`). Each rerun of the way
    /// its step runs now (`Cost::was_mb`) counts where the larger of its two peaks is past its
    /// step's bar by its runs alone (`needs::Book::move_bar_mb`: what a thread of it holds, the needs
    /// model's memory percentile of their peaks over their threads, none scaled to a target's size,
    /// at least the fitted memory per thread; where no run said more than one thread, the lightest
    /// quarter's peak): a move smaller than that sizes nothing that matters in packing. One off its
    /// run before by more than the needs model's `off` times is moved, on the
    /// side it went; a step is flagged on a side where the moved are `relearn` or more and most of
    /// the reruns that count.
    fn not_raised(&self) -> Vec<NotRaised> {
        let book = self.book();
        let off = self.tuning.off;
        let mut by: BTreeMap<(String, bool), NotRaised> = BTreeMap::new();
        let mut most: BTreeMap<(String, bool), f64> = BTreeMap::new();
        let mut reruns: BTreeMap<String, usize> = BTreeMap::new();
        for (k, c) in &self.costs {
            let Some(was) = c.was_mb.filter(|&w| w > 0 && c.peak_mb > 0) else { continue };
            let key = CostKey::parse(k);
            let v = self.the_plan.cost_version(key.step);
            if c.v != v || book.move_bar_mb(key.step).is_some_and(|t| was.max(c.peak_mb) < t) {
                continue;
            }
            *reruns.entry(key.step.to_string()).or_default() += 1;
            let ratio = (was as f64 / c.peak_mb as f64).max(c.peak_mb as f64 / was as f64);
            if ratio <= off {
                continue;
            }
            let lower = c.peak_mb < was;
            let side = (key.step.to_string(), lower);
            let e = by.entry(side.clone()).or_insert_with(|| NotRaised {
                step: side.0.clone(),
                v,
                lower,
                ..Default::default()
            });
            e.targets += 1;
            if most.get(&side).is_none_or(|&m| ratio > m) {
                most.insert(side, ratio);
                (e.target, e.was_mb, e.now_mb) = (key.target.to_string(), was, c.peak_mb);
                e.mac = c.worker.as_deref().map(|w| crate::paces::mac_of(w).to_string()).unwrap_or_default();
            }
        }
        let relearn = usize::try_from(self.tuning.relearn).unwrap_or(usize::MAX).max(1);
        let mut out: Vec<NotRaised> = by
            .into_values()
            .map(|n| NotRaised { reruns: reruns.get(&n.step).copied().unwrap_or(0), ..n })
            .filter(|n| n.targets >= relearn && 2 * n.targets > n.reruns)
            .collect();
        out.sort_by(|a, b| a.step.cmp(&b.step).then(b.targets.cmp(&a.targets)));
        out
    }

    /// Floors seen (by cost key): each kept where its target has none, one of another way of its
    /// step than the way it runs now (`cost_version`) where the new one is of it, or a lower one; or
    /// where it was learned alone and the one kept wasn't (a batch's floor may be its earlier
    /// targets' caches). A floor of another way never takes the place of one of the way it runs now.
    /// A floor of the OSM pass (`osm-pass <date>`) puts the earlier passes' away. True when any
    /// changed.
    fn add_floors(&mut self, floors: &[(String, Floor)]) -> bool {
        self.needs_rev += 1;
        let mut any = false;
        for (u, f) in floors {
            let take = match self.floors.get(u) {
                None => true,
                Some(old) if old.v != f.v => f.v == self.the_plan.cost_version(CostKey::parse(u).step),
                Some(old) => f.mb > old.mb || (f.alone && !old.alone),
            };
            if take {
                if u.starts_with("osm-pass ") {
                    self.floors.retain(|k, _| !k.starts_with("osm-pass ") || k == u);
                }
                self.floors.insert(u.clone(), *f);
                any = true;
            }
        }
        any
    }

    /// The threads `worker`'s running jobs run on as its Mac's capacity `cap` says them, heard now
    /// (docs/pool.md §7.1, Threads controlled live: its agent controls them), counted for each
    /// one's lease (`Leases::running_on`).
    fn note_threads(&mut self, worker: &str, cap: &Capacity) {
        let now = self.now();
        let mine: Vec<u64> = self.sched.job_leases(worker, now).iter().map(|l| l.id).collect();
        for u in cap.threads.iter().filter(|u| mine.contains(&u.lease)) {
            self.sched.leases.running_on(u.lease, u.threads, u.granted);
        }
    }

    /// The pool's settings the scheduler reads, as the lead's asks hold them: the batch length, the
    /// needs model's tuning and the failures' backoff. Taken as it packs, as a setting is asked and
    /// as its store opens.
    fn take_settings(&mut self) {
        self.sched.batch_s = self.asks.settings.batch_s().unwrap_or(0);
        self.sched.set_tuning(self.asks.settings.needs());
        self.sched.fail_hold = self.asks.settings.backoff();
    }

    /// The jobs `a`'s worker is granted: the scheduler's decision (`sched::Sched::pack`, on this
    /// coordinator's clock), then what a grant does outside it: the leases saved, each grant logged
    /// and in the history, the refusal kept for the status (`refused`), the answer kept
    /// (`answered`). None: no job.
    fn pack(&mut self, a: &Ask, offers: &[Offer], lead: bool, now: Instant) -> Option<Grant> {
        self.take_settings();
        self.take_rooms();
        let unix = self.wall_s();
        let (picks, mut why) = self.sched.pack(a, offers, lead, sched::Clock { now, unix });
        // (Nothing granted for a rule that doesn't weigh the disk (memory held back, the load, …:
        // `sched::Rule::decides_disk`): the job its last answer held back for its disk is held for
        // still, its caches freed toward it through the wait (task #1477 review: the mini under
        // memory pressure ended its hold each answer, and the freeing for it midway).)
        // (Only while that job waits: its target offered still, not done nor leased, nor in backoff
        // against this worker, which nothing grants it meanwhile.)
        if let Some(w) = why.as_mut().filter(|w| picks.is_empty() && !w.rule.decides_disk() && w.disk_mb.is_none()) {
            let last = self.refused.get(&a.worker).map(|(_, h)| h).filter(|h| {
                h.held_for.as_ref().is_some_and(|(step, t)| {
                    let offered = offers.iter().any(|o| {
                        o.step == *step
                            && o.targets.iter().any(|(ot, k, _)| ot == t && self.sched.done.get(&(step.clone(), t.clone())) != Some(k))
                    });
                    let leased = self.sched.leases.live(now).any(|l| {
                        matches!(&l.work, lease::Work::Job { step: s, targets } if s == step && targets.iter().any(|x| x.0 == *t))
                    });
                    offered && !leased && !self.sched.backoff(&a.worker, step, t, now)
                })
            });
            (w.disk_mb, w.held_for) = (last.and_then(|h| h.disk_mb), last.and_then(|h| h.held_for.clone()));
        }
        let mut offered: Vec<String> = Vec::new();
        for o in offers {
            if !offered.contains(&o.step) {
                offered.push(o.step.clone());
            }
        }
        let answer =
            Answer { at: unix, want: a.want.max(1), got: picks.len(), offered, held: why.clone(), refused: None };
        self.answered(&a.worker, answer);
        match why {
            Some(w) => self.refused.insert(a.worker.clone(), (unix, w)),
            None => self.refused.remove(&a.worker),
        };
        if !picks.is_empty() {
            self.save_leases();
        }
        let mut grants = picks.into_iter().map(|p| {
            eprintln!(
                "coordinator: {} took {} {} ({} threads{})",
                a.worker,
                p.step,
                p.targets.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join(" "),
                p.threads,
                sized_words(&p, &a.worker)
            );
            self.history.add(history::Event {
                worker: Some(a.worker.clone()),
                job: self.sched.leases.job_of(p.lease),
                step: Some(p.step.clone()),
                targets: p.targets.iter().map(|t| t.0.clone()).collect(),
                data: Some(granted_data(&p)),
                ..history::Event::new("lease")
            });
            Grant {
                lease: p.lease,
                epoch: self.sched.leases.epoch,
                ttl_s: TTL.as_secs(),
                work: Granted::Job { step: p.step, targets: p.targets, pass: self.pass.clone(), args: p.args },
                more: Vec::new(),
                threads: p.threads,
                peak_mb: p.mem_mb,
                thread_mb: p.thread_mb,
                thread_covers: p.thread_covers,
                disk_mb: p.disk_mb,
                job: p.job,
                plan: self.plan,
            }
        });
        let mut first = grants.next()?;
        first.more = grants.collect();
        Some(first)
    }

    /// Placement on (crate::agent::placement): the task to give `a`'s worker, as `Tasks::pick` but
    /// a task of a kind it's measured slower at given while its head start covers it
    /// (`Tasks::covered`), and each task drawn among the workers that could take it now
    /// (`takers`), weighted by their measured speed at its kind (one over their pace; one not
    /// measured, this Mac's), passed by when drawn to another.
    fn pick_task_placed(&self, a: &Ask, now: Instant) -> Option<u64> {
        use crate::agent::placement;
        let (_, since) = self.placement.as_ref()?;
        let window = now.saturating_duration_since(*since).as_secs();
        let mut ids: Vec<&task::Task> =
            self.tasks.by_id.values().filter(|t| self.tasks.may_take(t, &a.worker, &a.can, a.mem_mb, now)).collect();
        ids.sort_by_key(|t| (t.offered, t.id));
        // (The others around and asking, once an ask: each task then by its kind and memory.)
        // (Each by its own last ask, as `placed_start`'s: an agent on another app than this one's
        // gets nothing.)
        let around: Vec<(&String, &Ask)> = self
            .workers
            .iter()
            .filter(|(n, w)| {
                *n != &a.worker
                    && now.duration_since(w.seen) < AROUND
                    && w.asked.is_some_and(|at| now.duration_since(at) < ASKING)
            })
            .filter_map(|(n, w)| {
                w.ask.as_ref().filter(|x| x.app.as_ref().is_none_or(|v| *v == self.app)).map(|x| (n, x))
            })
            .collect();
        ids.into_iter()
            .find(|t| {
                let mut who: Vec<(String, f64)> = around
                    .iter()
                    .filter(|(n, x)| self.tasks.may_take(t, n, &x.can, x.mem_mb, now))
                    .map(|(n, _)| {
                        let n = n.to_string();
                        let w = self.tasks.pace(&n, &t.kind).map_or(1.0, |p| 1.0 / p.max(1e-6));
                        (n, w)
                    })
                    .collect();
                who.push((a.worker.clone(), self.tasks.pace(&a.worker, &t.kind).map_or(1.0, |p| 1.0 / p.max(1e-6))));
                placement::draw(&placement::key(&format!("task {}", t.id), window), &who) == Some(a.worker.as_str())
            })
            .map(|t| t.id)
    }

    /// Why a worker gets the plan's work it does, or doesn't: for each step it does that's offered
    /// to it, the targets offered, then those held by another, done, kept from it after it failed
    /// them, too large for the memory it spares, and those left that it may take, counted.
    fn fit(&self, a: &Ask, now: Instant) -> Vec<serde_json::Value> {
        self.offers
            .iter()
            .filter(|o| a.can.contains(&o.step) && o.job.is_none())
            .map(|o| {
                let held = self.leases.held(&o.step, now);
                let (mut h, mut d, mut b, mut big, mut fits) = (0, 0, 0, 0, 0);
                for (t, k, size) in &o.targets {
                    match () {
                        _ if held.contains(t) => h += 1,
                        _ if self.done.get(&(o.step.clone(), t.clone())) == Some(k) => d += 1,
                        _ if self.backoff(&a.worker, &o.step, t, now) => b += 1,
                        _ if self.peak_of(&o.step, t, *size, a.cores) <= a.mem_mb => fits += 1,
                        _ => big += 1,
                    }
                }
                serde_json::json!({ "step": o.step, "offered": o.targets.len(), "held": h, "done": d, "kept_from": b, "too_big": big, "fits": fits })
            })
            .collect()
    }

    /// Marks `worker`'s request (what it said, and itself as `a` describes it). A worker first
    /// heard from: the history says so, and those not heard from for a day, holding nothing, go.
    /// How many workers could take task `t` now: around, asking for work lately (`ASKING`), doing
    /// its kind, sparing its memory, and not ones it failed on.
    /// Each with its pace at the kind (None: not measured) and whether a job may wait for it to take
    /// one while its pace isn't measured (once an hour: task::EXPLORE_EVERY).
    fn takers(&self, t: &task::Task, now: Instant) -> Vec<serde_json::Value> {
        let fits = |(n, w): &(&String, &Worker)| {
            now.duration_since(w.seen) < AROUND
                && w.asked.is_some_and(|a| now.duration_since(a) < ASKING)
                && w.can.contains(&t.kind)
                && w.mem_mb >= t.mem_mb
                && !t.failed_on.contains(*n)
        };
        self.workers
            .iter()
            .filter(fits)
            .map(|(n, _)| {
                let pace = self.tasks.pace(n, &t.kind);
                serde_json::json!({ "worker": n, "pace": pace, "explore": pace.is_none() && self.tasks.may_explore(n, now) })
            })
            .collect()
    }

    /// `worker`'s ask answered (`answers`): kept `ANSWERS_S`, the older let go.
    fn answered(&mut self, worker: &str, answer: Answer) {
        let since = answer.at.saturating_sub(ANSWERS_S);
        let q = self.answers.entry(worker.to_string()).or_default();
        while q.front().is_some_and(|x| x.at < since) {
            q.pop_front();
        }
        q.push_back(answer);
    }

    /// Grant `g` to `worker`'s ask as its answer's body, with the disk a job held back for its disk
    /// needs (`HELD_DISK`, `sched::Held::disk_mb`) when the ask held one back beside it: its agent
    /// frees toward it as the lead's own does, whatever it was granted. An older member reads the
    /// grant alone.
    fn granted(&self, worker: &str, g: &Grant) -> Result<serde_json::Value> {
        let mut v = serde_json::to_value(g)?;
        if let (Some(mb), Some(o)) = (self.refused.get(worker).and_then(|(_, h)| h.disk_mb), v.as_object_mut()) {
            o.insert(HELD_DISK.to_string(), mb.into());
        }
        Ok(v)
    }

    /// `worker`'s ask refused before any packing, `why` (the lead moving, the build paused, another
    /// app), kept as its answer (`answered`). Its last packing's refusal let go: it was of offers
    /// this ask wasn't weighed against (the status says the pause or the app itself).
    fn refused_ask(&mut self, worker: &str, want: usize, why: &str) {
        self.refused.remove(worker);
        let at = self.wall_s();
        let answer =
            Answer { at, want: want.max(1), got: 0, offered: Vec::new(), held: None, refused: Some(why.to_string()) };
        self.answered(worker, answer);
    }

    fn seen(&mut self, worker: &str, what: String, a: Option<&Ask>, now: Instant) {
        if !self.workers.contains_key(worker) {
            let note = a.and_then(|a| a.label.as_deref()).map(|l| l.chars().take(80).collect()).unwrap_or_default();
            self.history.add(history::Event {
                worker: Some(worker.to_string()),
                note,
                ..history::Event::new("worker")
            });
            let holding: BTreeSet<String> = self.leases.all(now).iter().map(|l| l.worker.clone()).collect();
            self.workers.retain(|n, w| now.duration_since(w.seen) < Duration::from_secs(86400) || holding.contains(n));
        }
        let w = self.workers.entry(worker.to_string()).or_insert_with(|| Worker {
            kind: String::new(),
            label: worker.to_string(),
            can: Vec::new(),
            mem_mb: 0,
            cores: 0,
            app: None,
            cap: None,
            ask: None,
            seen: now,
            asked: None,
            what: String::new(),
            done: 0,
            failed: 0,
        });
        w.seen = now;
        w.what = what.chars().take(WHAT_MAX).collect();
        if let Some(a) = a {
            (w.kind, w.can, w.mem_mb, w.cores, w.app) =
                (a.kind.clone(), a.can.clone(), a.mem_mb, a.cores, a.app.clone());
            w.cap = a.cap.clone();
            w.ask = Some(a.clone());
            w.asked = Some(now);
            if let Some(l) = &a.label {
                w.label = l.chars().take(80).collect();
            }
        }
        // (Its jobs' threads as its ask says them, before it's packed: a grow its agent decided
        // since its last beat is counted in this packing, `Sched::grown_mb`.)
        if let Some(cap) = a.and_then(|a| a.cap.as_ref()) {
            self.note_threads(worker, cap);
        }
    }
}

// (The scheduler's state read and changed through the coordinator's as its own fields: the
// request handlers keep the state it's decided from up to date; `sched::Sched::pack` decides.)
impl std::ops::Deref for Shared {
    type Target = sched::Sched;
    fn deref(&self) -> &sched::Sched {
        &self.sched
    }
}

impl std::ops::DerefMut for Shared {
    fn deref_mut(&mut self) -> &mut sched::Sched {
        &mut self.sched
    }
}

pub struct Coordinator {
    pub shared: Arc<Mutex<Shared>>,
    pub contact: Contact,
    /// What this agent's jobs carry to offer tasks (`/task/…`), never published (`http::job_token`).
    pub job_token: String,
    port: u16,
    /// This Mac's name: its own jobs' leases are held under it.
    me: String,
    /// The NAS's project folder while the agent has it, for its NAS probe (`nas_prober`).
    root: Arc<Mutex<Option<store::nasfs::NasRoot>>>,
    /// Set when it stops (`stop`, or dropped): its listener woken (`wake`) and closed, its port free
    /// once `stop` returns (a member that took the lead in its process starts one; one that lost it
    /// stops it): `closed` hears from its thread as its listener is gone.
    stopped: Arc<std::sync::atomic::AtomicBool>,
    wake: Arc<tokio::sync::Notify>,
    closed: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// The requests' `route` calls under way (each holds it read) and whether it has stopped: `stop`
    /// takes it to write, so it returns only once none runs, and none starts after (`http::json`):
    /// no request writes its state (leases, costs, …) into its folder once `stop` has returned.
    routes: Arc<std::sync::RwLock<bool>>,
    /// The origins whose pages may call it from elsewhere (CORS: the members' addresses, while
    /// tasks are brokered by every member; None: none, as before).
    cors: Arc<std::sync::RwLock<Option<BTreeSet<String>>>>,
    /// The lead's phase shares and times, kept by their own thread (`phase_sharer`); None for a
    /// member's broker or a viewer, which run none.
    phases: Option<Phases>,
    /// The connections it has taken (`http::accept`): a test's measure of how many its clients
    /// open (coordwire::client keeps them alive).
    #[cfg_attr(not(test), allow(dead_code))]
    taken: Arc<std::sync::atomic::AtomicU64>,
}

/// Each step's phase shares over its last runs (jobrt::timings::PhaseShares), its time by phase
/// over the page's chart ranges (jobrt::timings::PhaseTimes) and each Mac's speed
/// (jobrt::timings::Speeds), kept by `phase_sharer`, apart from the pool's lock.
#[derive(Clone, Default)]
struct Phases {
    shares: Arc<Mutex<BTreeMap<String, jobrt::timings::PhaseShares>>>,
    times: Arc<Mutex<Option<Arc<jobrt::timings::PhaseTimes>>>>,
    speeds: Arc<Mutex<Option<jobrt::timings::Speeds>>>,
}

/// What a coordinator started as (`Coordinator::start_with`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The lead's (or a coordinator out of the pool): everything.
    Lead,
    /// A member's broker (`Broker`): its jobs' tasks; no store kept, no phase sharer.
    Broker,
    /// A viewer alone (`Coordinator::viewer`).
    Viewer,
}

impl Drop for Coordinator {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A request for work.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub worker: String,
    /// When its agent sent it (held::Sent): a beat sent before it releases no lease it was granted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<held::Sent>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub label: Option<String>,
    /// The kinds of work it does: a shared step's jobs (crate::agent::steps::SHARED: it mounts
    /// the NAS), "tail", "bldtile", "treeblock" or "terrainsub" (tasks: a z6 tile's tail, a 3D
    /// buildings' z8 tile, a row of tree cover's z8 blocks, a terrain z6 tile's z8 subtrees).
    pub can: Vec<String>,
    /// The memory it spares now (MB).
    pub mem_mb: u64,
    #[serde(default)]
    pub cores: u32,
    /// The app it runs (an agent's, jobrt::sys::app_version).
    #[serde(default)]
    pub app: Option<String>,
    /// The disk it has room for a job on (MB: its free space and what its caches can free, less
    /// the owner's room target), measured as it asks: it's offered only targets
    /// whose measured disk fits (`pick_every`). None: not said (the lead's own ask while it runs
    /// nothing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_mb: Option<u64>,
    /// Its whole Mac's capacity now (`Capacity`). None: not said, its room the fields above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<Capacity>,
    /// The jobs it would start now (its free slots). The lead grants up to that many at once
    /// (`Grant::more`); none said, one.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub want: usize,
}

/// The most `a`'s Mac's jobs could hold, as its capacity says (MB); None when it doesn't.
pub fn ask_limit(a: &Ask) -> Option<u64> {
    a.cap.as_ref().map(|c| c.limit_mb).filter(|&l| l > 0)
}

fn is_zero_usize(n: &usize) -> bool {
    *n == 0
}

/// A Mac's disk in words (task #391): its free space, what's left of it for jobs (`for_jobs_mb`:
/// the free space less the owner's room target and its jobs' reservations), and what keeps the
/// rest: "38 GB free · 18 GB for jobs (20 GB room target)"; nothing kept, no parentheses.
pub fn disk_words(c: &Capacity, for_jobs_mb: u64) -> String {
    let gb = |mb: u64| format!("{} GB", (mb as f64 / 1024.0).round() as u64);
    let mut kept = Vec::new();
    if c.target_mb > 0 {
        kept.push(format!("{} room target", gb(c.target_mb)));
    }
    if c.reserved_mb > 0 {
        kept.push(format!("{} reserved by its jobs", gb(c.reserved_mb)));
    }
    let kept = if kept.is_empty() { String::new() } else { format!(" ({})", kept.join(", ")) };
    format!("{} free · {} for jobs{kept}", gb(c.free_mb), gb(for_jobs_mb))
}

/// A Mac's memory in words (task #932): what's available against its floor (what compressing
/// frees among it, task #945), what's reserved for its running jobs' growth, and what's left for a
/// new job's peak (`for_new_mb`): "9.3 GB available (3.4 GB by compressing) · 6.0 GB floor · 3.0 GB
/// reserved for its jobs' growth · 0.0 GB for a new job"; with its memory not read, `MEM_UNREAD` alone.
pub fn mem_words(c: &Capacity, for_new_mb: u64) -> String {
    let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
    if c.mem_held_back.as_deref() == Some(MEM_UNREAD) {
        return MEM_UNREAD.to_string();
    }
    let mut v = vec![if c.mem_compress_mb > 0 {
        format!("{} available ({} by compressing)", gb(c.avail_mb), gb(c.mem_compress_mb))
    } else {
        format!("{} available", gb(c.avail_mb))
    }];
    if c.swap_grown_mb > 0 {
        v.push(format!("swap grew {}", gb(c.swap_grown_mb)));
    }
    v.push(format!("{} floor", gb(c.mem_floor_mb)));
    if c.mem_reserved_mb > 0 {
        v.push(format!("{} reserved for its jobs' growth", gb(c.mem_reserved_mb)));
    }
    v.push(format!("{} for a new job", gb(for_new_mb)));
    v.join(" · ")
}

/// Why no job starts on a Mac whose memory its agent can't read (`Capacity::mem_held_back`): its
/// memory's fields are then none of its own.
pub const MEM_UNREAD: &str = "this Mac's memory can't be read";

/// How long a capacity stands (s): older, `Coordinator::capacities` leaves it out.
pub const CAP_FRESH_S: u64 = 120;

/// The key of a member's answer naming a job held back for its disk alone: the disk it needs (MB,
/// `sched::Held::disk_mb`), with nothing granted (`/work/ask`'s 202) or beside a grant (its 200,
/// `Shared::granted`).
pub const HELD_DISK: &str = "held_disk_mb";

/// The key of a member's answer with nothing granted saying no work was offered it at all
/// (`sched::Rule::offers_none`): nothing waits for its cores (crate::agent::threads, the next
/// thread's rule). A 202 then, as for `HELD_DISK`.
pub const NOTHING_HERE: &str = "nothing_here";

/// A Mac's capacity as its agent measured it (docs/pool.md §7.1): its whole Mac's, where an ask's
/// `mem_mb`, `cores` and `disk_mb` are one job's. Carried by each ask (a member's) and set each
/// loop by the lead for its own Mac (`Coordinator::set_capacity`); the coordinator keeps the last
/// per member (`capacities`). Every field defaults, so a capacity of a newer agent's parses.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capacity {
    /// When it was measured (unix s).
    pub at: u64,
    /// The most its jobs could hold together (MB: its memory less its memory floor, nothing else on
    /// it; crate::agent's `jobs_ceiling`).
    pub limit_mb: u64,
    /// What its running jobs hold now, as the guard's sampler last saw them (MB), and each one's
    /// (its lease and what it holds): the lead counts each job at the larger of that and its
    /// expected peak (`sched::pack`).
    pub held_mb: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub held_each: Vec<WaitingJob>,
    /// The memory its jobs may hold together for one to start (MB: what they hold and what's
    /// available, less its memory floor; none under the brake, the floor or a give-back's
    /// cool-down: crate::agent::memguard's `Reading::admit_mb`).
    pub build_mb: u64,
    /// `build_mb` less each running job's need (the larger of what it holds and the peak its grant
    /// was packed at, `Grant::peak_mb`: the lead's measure, on the lead and a member alike) (MB): what
    /// a new job's peak may be.
    pub mem_mb: u64,
    /// Its memory against its floor (MB, docs/pool.md §7.1; memguard::Reading): what's available
    /// (jobrt::sys::memory_available) and what compressing frees among it, the floor, the swap
    /// grown lately (off what's available), and what's reserved for its running jobs' growth to
    /// come (each one's predicted need less what it holds).
    pub avail_mb: u64,
    pub mem_compress_mb: u64,
    pub mem_floor_mb: u64,
    pub swap_grown_mb: u64,
    pub mem_reserved_mb: u64,
    /// Why no job starts on it now whatever it needs (memguard::Reading::held_back: the brake, its
    /// memory under the floor, a give-back's cool-down); the lead grants it nothing then
    /// (`sched::pack`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_held_back: Option<String>,
    /// Its cores, and those its last minute's CPU left free (the agent's live store's busy cores,
    /// rounded up; not sampled yet, the load average).
    pub cores: u32,
    pub cores_free: u32,
    /// The disk's free space less the owner's room target and the running jobs' reservations (MB).
    pub disk_mb: u64,
    /// The disk's free space (MB) and the owner's room target (0: none): what `disk_mb` is taken
    /// from (`disk_words`).
    pub free_mb: u64,
    pub target_mb: u64,
    /// The disk its jobs have reserved and not taken yet (MB): each granted or running job's
    /// measured disk less what it has written so far (docs/pool.md §7.1).
    pub reserved_mb: u64,
    /// What its agent can free of its caches for a job held back for its disk, past what `disk_mb`
    /// counts (MB: every kind a freeing toward a held room empties, as last counted on a thread of
    /// its own, crate::agent's `towardable`; 0 for a member with a room target, whose `disk_mb`
    /// counts them). The lead names a job's disk to free toward (`sched::Held::disk_mb`) and holds
    /// room for it (`sched`'s `room_wait`) only within it. None: not counted yet: no room held for
    /// a job's disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub freeable_mb: Option<u64>,
    /// Its owner used it within the last five minutes (cond::AWAY_S), or publish's tests hold it
    /// (`test_hold`): its `kept_cores` kept.
    pub in_use: bool,
    /// The cores it keeps free of its jobs now (crate::agent::share::kept: its in-use share's while
    /// its owner uses it, publish's tests' hold's, the more): left out of its grants' threads while
    /// `in_use`.
    pub kept_cores: u32,
    /// The cores publish's tests hold while they run on it (crate::agent::share::Hold), for the
    /// build page and `scenic status` to say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_hold: Option<u32>,
    /// On mains power, and the battery's charge when it has one.
    pub ac: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery: Option<u8>,
    /// The NAS mounted and answering, and by its LAN name (at home).
    pub nas: bool,
    pub home: bool,
    /// The leases of its running jobs.
    pub leases: Vec<u64>,
    /// Those of its running jobs that only wait on a worker (::offload's WAITING_ENV), each
    /// with the memory it holds now: packed at that and none of their cores (task #462).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<WaitingJob>,
    /// The leases of its running jobs that left its cores idle (under a core-minute of CPU in the
    /// last `crate::agent::IDLE_CPU_S`: a job waiting on the network): packed at their measures but
    /// none of their cores, so CPU work goes beside them (task #665).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub idle: Vec<u64>,
    /// Its running jobs whose threads its agent controls (docs/pool.md §7.1, Threads controlled
    /// live; crate::agent::threads), each with the threads it runs on now and what it used on them:
    /// the lead counts each at the more of those and its file's (`Leases::running_on`). A job it
    /// says none of keeps its grant.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<JobThreads>,
    /// Its running jobs an agent of an older app started and this one took over
    /// (crate::agent::jobs::adopt), running that app's programs still: each one's job and app
    /// (task #688: terrain jobs on a release before #665's rolling fetch crawled over GSI's tiles
    /// for hours after the update). Said in the lead's status (agent::notices).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub old_app: Vec<OldAppJob>,
    /// What it holds of each shared cache (crate::needs::CACHES, by name; task #392), measured on
    /// its disk as it asks: the first job reading one is reserved its fill less that; with a room
    /// target, a job reading none counts them free on a member while no job of its reads them
    /// (sched's `Copies`: its room-making frees them).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub caches: BTreeMap<String, CacheHere>,
    /// Its jobs' NAS traffic a second (crate::agent::live::NAS_TRAFFIC's order and units: each
    /// series' mean over the pacing's span, as its NAS answers are, crate::agent::live::Store::
    /// answer_in): the lead sums the members' (`Coordinator::nas_view`), and paces by them weighed
    /// (`pool_moving`). None: not measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nas_traffic: Option<[f64; 7]>,
    /// Its NAS calls now (crate::agent::live::Store::calls_now: in flight, missed a second, its cap
    /// of calls held): the lead sums the members' into its live store (task #634). None: not measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nas_calls: Option<[f64; 3]>,
    /// The NAS's answer time as it measures it (ms: crate::agent::live::NAS_MS, the lower quartile
    /// of its listings over the pacing's span, jobrt::budget::nas::answer_of) and its floor (ms:
    /// the least such answer over the pacing's floor span on its link,
    /// crate::agent::live::Store::nas_answers), as of `nas_at` (unix s, its clock): the lead
    /// paces the pool's NAS work by every Mac's against its own best (jobrt::budget::nas::Pace),
    /// the floor young (`nas_young`) while its link has too little history (it may cut, never
    /// grow). Set as each beat goes (crate::agent::beat), so a Mac too busy to ask still answers
    /// fresh. None: not measured then (no build running there); `nas_at` 0, never set (no live
    /// store: a dry run's or a test's agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nas_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nas_floor_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nas_young: bool,
    #[serde(default)]
    pub nas_at: u64,
    /// Its room at its quietest sustained state over the last 48 hours (crate::agent::live::Store::best,
    /// task #951): what the forecast takes it to have from now on; the scheduler never reads it.
    /// None: not measured (not 30 minutes of samples yet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best: Option<crate::agent::forecast::MacRoom>,
}

/// A target whose hand-offs the lead's merge refused one after another, none taken between
/// (`Shared::handoffs_refused`; the status's `handoffs_refused`): its step and target, how many
/// times, the last's time (unix s), the Mac its job ran on and why it was refused.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HandoffRefusal {
    pub step: String,
    pub target: String,
    pub times: u32,
    pub at: u64,
    pub mac: String,
    pub why: String,
}

/// The offered targets of a step whose measure fits no Mac that runs it at its best
/// (`Coordinator::too_big`; the status's `too_big`, crate::agent::flags::too_big): how many, the
/// first and its measure (MB; its step's disk floor among its disk), and the Mac with the most
/// memory for jobs at its best among those that run it, with its room then (MB, sched's
/// `best_room`: its memory less its floor, `ask_limit`; its disk for jobs with what its jobs
/// reserve and its caches can free, None: its ask bounds none, which any disk fits). No packing grants it nor
/// holds room for it (`Sched::room_wait`: room isn't held for what fits no Mac): it waits, so it's
/// said.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TooBig {
    pub step: String,
    pub targets: usize,
    pub target: String,
    pub mem_mb: u64,
    pub disk_mb: u64,
    pub mac: String,
    pub mac_mem_mb: u64,
    pub mac_disk_mb: Option<u64>,
}

/// An ask answered (`Shared::answers`): when (unix s), the jobs it wanted and was granted, the
/// steps it was offered (in plan order), and why it got fewer: the packing's rule
/// (`sched::Held`), or the ask refused before any packing (the lead moving, the build paused,
/// another app: in words).
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub at: u64,
    pub want: usize,
    pub got: usize,
    pub offered: Vec<String>,
    pub held: Option<sched::Held>,
    pub refused: Option<String>,
}

/// How long each worker's asks are kept answered (`Shared::answers`, s): the span a departure line
/// looks over at most (crate::agent::forecast::GRANTS_S).
pub const ANSWERS_S: u64 = crate::agent::forecast::GRANTS_S as u64;

/// A job of a Mac's on an older app than its agent's (`Capacity::old_app`): its id and that app.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OldAppJob {
    pub job: String,
    pub app: String,
}

/// A running job whose threads its agent controls (`Capacity::threads`): its lease, the threads its
/// target under way runs on, and the CPU time it took (ms) over the time it has run on them since
/// its agent last decided on it (ms, its stops left out: crate::agent's `watch_threads`); the
/// threads its agent has told it (its threads file: its next target's), and the most it can run on
/// (its Mac's cores less those its owner keeps). All of them said, as a lead before task #1420
/// reads every one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct JobThreads {
    pub lease: u64,
    pub threads: u32,
    pub cpu_ms: u64,
    pub ran_ms: u64,
    pub granted: u32,
    pub most: u32,
}

/// A job of a Mac's that only waits on a worker (`Capacity::waiting`): its lease, and what it holds
/// now (MB, its memory guard's last sample).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingJob {
    pub lease: u64,
    pub held_mb: u64,
}

/// The NAS as the lead sees it, for the status (`Coordinator::nas_view`): the day's probes kept
/// (its store's, `kept::PROBES`), the limits they give the lead's own jobs, the pacing (the
/// busiest disk smoothed and its target, its last reading, its window, and its bounds as the
/// pool's settings give them, `tuning`) and the disks' last busy shares, and the pool's NAS
/// traffic, the fresh members' summed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NasView {
    pub probes: Vec<jobrt::budget::nas::Probe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<jobrt::budget::nas::Limits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_pct: Option<f64>,
    pub target_pct: u32,
    /// The pacing's last reading; one this app can't read (a lead on another app's way of writing
    /// it) is None, never read as some other reading.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "reading_or_none")]
    pub pace: Option<jobrt::budget::nas::Reading>,
    pub window: u32,
    pub tuning: jobrt::budget::nas::Tuning,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub disks_pct: Vec<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub traffic: Option<[f64; 7]>,
    /// The NAS's mount (the project folder's filesystem), as the prober last read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mount: Option<NasMount>,
}

/// `NasView::pace` as written, or None where this app can't read it.
fn reading_or_none<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<jobrt::budget::nas::Reading>, D::Error> {
    let v: Option<serde_json::Value> = Deserialize::deserialize(d)?;
    Ok(v.and_then(|v| serde_json::from_value(v).ok()))
}

/// The filesystem holding the NAS's project folder (store::sys::mount_of): the server's name as
/// mounted (`//user@fishandchips.local/personal` gives `fishandchips`), its protocol (`SMB`, `NFS`,
/// `AFP`, else the filesystem's kind) and the bytes free on the share.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NasMount {
    pub name: String,
    pub proto: String,
    pub free: u64,
}

/// How often the prober reads the NAS's mount (`NasMount`): its free space moves slowly.
const MOUNT_EVERY_S: u64 = 60;

impl NasMount {
    /// From statfs's mounted-from name and filesystem kind.
    pub fn of(from: &str, kind: &str, free: u64) -> NasMount {
        let host = from.trim_start_matches('/');
        let host = host.split('/').next().unwrap_or(host);
        let host = host.rsplit('@').next().unwrap_or(host);
        // (`host:/path` for NFS; a port or `.local` dropped.)
        let host = host.split(':').next().unwrap_or(host);
        let name = host.strip_suffix(".local").unwrap_or(host).to_string();
        let proto = match kind {
            "smbfs" => "SMB",
            "nfs" => "NFS",
            "afpfs" => "AFP",
            k => k,
        }
        .to_string();
        NasMount { name, proto, free }
    }
}

/// What a Mac holds of a shared cache (`Capacity::caches`): its files' bytes on its disk (MB), and
/// of those the bytes in use (task #1173: held by a running process, the pool's or not, so no
/// freeing deletes them until it ends; buildstore::localread::Held).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheHere {
    pub have_mb: u64,
    #[serde(skip_serializing_if = "is_zero64")]
    pub in_use_mb: u64,
}

/// The pool's NAS traffic (crate::agent::live::NAS_TRAFFIC's order): each member's with a
/// measure, summed. None while none has one.
pub fn pool_traffic(caps: &[(String, Capacity)]) -> Option<[f64; 7]> {
    caps.iter().filter_map(|(_, c)| c.nas_traffic).reduce(|a, b| std::array::from_fn(|i| a[i] + b[i]))
}

/// What the pool's jobs move on the NAS for the lead's pacing at `t` (jobrt::budget::nas::Sample's
/// `moving`), each Mac's (crate::paces::mac_of, in name order): its capacities' traffic
/// (`Capacity::nas_traffic`, its mean over the pacing's span as its beat or ask sent it, from those
/// sent within the span and a beat, as `pool_answers` takes an answer fresh) weighed as a job is
/// by the NAS's `limits` (jobrt::budget::nas::Limits::weight: bytes read and written, files made,
/// entries listed, files statted and deleted, each over the NAS's), summed. Empty: none measured.
pub fn pool_moving(
    caps: &[(String, Capacity)],
    limits: &jobrt::budget::nas::Limits,
    t: u64,
    k: &jobrt::budget::nas::Tuning,
) -> Vec<(String, u32)> {
    const MIB: f64 = (1u64 << 20) as f64;
    let fresh_s = k.span_s + crate::agent::beat::EVERY.as_secs();
    let mut by: BTreeMap<String, u32> = BTreeMap::new();
    for (n, c) in caps.iter().filter(|(_, c)| c.nas_at + fresh_s >= t) {
        let Some(tr) = c.nas_traffic else { continue };
        let w = limits.weight(jobrt::budget::nas::Rate {
            bytes_s: (tr[0] + tr[2]) * MIB,
            creates_s: tr[3],
            listed_s: tr[4],
            stats_s: tr[5],
            deletes_s: tr[6],
        });
        let m = by.entry(crate::paces::mac_of(n).to_string()).or_default();
        *m = m.saturating_add(w);
    }
    by.into_iter().collect()
}

/// The pool's NAS calls (crate::agent::live::POOL_CALLS' order): each member's with a measure,
/// summed. None while none has one.
pub fn pool_calls(caps: &[(String, Capacity)]) -> Option<[f64; 3]> {
    caps.iter().filter_map(|(_, c)| c.nas_calls).reduce(|a, b| std::array::from_fn(|i| a[i] + b[i]))
}

/// Each Mac's NAS answers at `t` (unix s; jobrt::budget::nas::Answer), by its name, from its
/// capacity: those measuring them, a stale one (older than the pacing's span and a beat,
/// crate::agent::beat::EVERY: each beat sets them) only from a Mac `holding` leased jobs (a paused
/// Mac, or one gone quiet, holding none says nothing of the NAS now: it neither cuts nor holds the
/// window); fresh when not stale and its floor not young (`nas_young`), its calls missed when it
/// missed any a second lately (`nas_calls`).
pub fn pool_answers(
    caps: &[(String, Capacity)],
    holding: &BTreeSet<&str>,
    t: u64,
    k: &jobrt::budget::nas::Tuning,
) -> Vec<jobrt::budget::nas::Answer> {
    let fresh_s = k.span_s + crate::agent::beat::EVERY.as_secs();
    caps.iter()
        .filter_map(|(n, c)| {
            let mac = crate::paces::mac_of(n);
            let new = c.nas_at + fresh_s >= t;
            if !new && !holding.contains(mac) {
                return None;
            }
            Some(jobrt::budget::nas::Answer {
                mac: mac.to_string(),
                home: c.home,
                ms: c.nas_ms?,
                floor_ms: c.nas_floor_ms?,
                missed: c.nas_calls.is_some_and(|x| x[1] > 0.0),
                fresh: new && !c.nas_young,
            })
        })
        .collect()
}

/// The NAS probes failed in a row from which they count as failing (`Coordinator::nas_failing`).
pub const NAS_FAILED_RUN: u32 = 2;

/// Work granted.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Grant {
    pub lease: u64,
    /// The epoch it's granted in (0: the pool off): its id there is `<epoch>-<lease>`. Under the key
    /// `term`, as when leases were numbered by the pool's terms (docs/coordination.md step 8c).
    #[serde(rename = "term", default, skip_serializing_if = "is_zero64")]
    pub epoch: u64,
    pub ttl_s: u64,
    #[serde(flatten)]
    pub work: Granted,
    /// More jobs granted with this one, the ask wanting more than one (`Ask::want`): each its own
    /// lease, packed into the ask's room beside the others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more: Vec<Grant>,
    /// The worker threads its job runs with (RAYON_NUM_THREADS): its measured cores within those
    /// its Mac has left (`job_threads`). 0: a task's, the agent's own rule.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub threads: u32,
    /// The memory its job's peak was packed at (MB: `sched::Pick::mem_mb`, the lead's measure of its
    /// targets, a cold start's provisional need; a task's, its predicted memory): its agent
    /// counts the job at the larger of this and what it holds, the rest reserved for its growth
    /// (`Capacity::mem_reserved_mb`; docs/pool.md §7.1). 0: no figure (what it holds alone). (Not
    /// `mem_mb`: the flattened `Granted::Task` has one.)
    #[serde(default, skip_serializing_if = "is_zero64")]
    pub peak_mb: u64,
    /// What each of its job's threads past `thread_covers` adds to its memory (MB:
    /// `sched::Sched::thread_mb`: a target with its own run, that run's peak over its threads by
    /// its step's rule (the fitted memory per thread, at least `needs-thread-share` of that, or
    /// that whole where none is fitted); one without, its step's memory per thread by the
    /// needs model; 0: no figure, a cold start's, so its job grows
    /// past none of them), and the threads the memory it was packed
    /// at covers (its threads and those its memory was read at, the more): its agent reserves that a thread for each one it
    /// grows the job past them (crate::agent::threads), as the lead counts it
    /// (`sched::Sched::grown_mb`). A task's: none of either, so it grows past none.
    #[serde(default, skip_serializing_if = "is_zero64")]
    pub thread_mb: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub thread_covers: u32,
    /// The disk its job is measured to take (MB: `Coordinator::measured_batch`'s), which its agent
    /// reserves until it hands the job off or gives it back (docs/pool.md §7.1). 0: a cold start,
    /// or a task.
    #[serde(default, skip_serializing_if = "is_zero64")]
    pub disk_mb: u64,
    /// The lead's own planned job granted (`Offer::job`: its id), to the lead's own agent alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    /// The number of the lead's plan its work was offered by (`Shared::plan`): a cancel taken after
    /// that plan drops it (docs/agent-parts.md §5.4). 0: no plan.
    #[serde(default, skip_serializing_if = "is_zero64")]
    pub plan: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Granted {
    /// A job of the plan: its step, targets with keys, the pass they're built from (the worker's
    /// own view of the NAS may lag), and a portable own job's plan's arguments that aren't a Mac's
    /// (`Offer::args`): its command is crate::agent::job_cmd's of them on whichever Mac.
    Job {
        step: String,
        targets: Vec<(String, String)>,
        pass: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
    },
    /// A task: what to run and fetch (task::Task::spec), its kind (task::Task::kind,
    /// crate::agent::steps::TASKS) and its predicted memory.
    Task { id: u64, task: serde_json::Value, task_kind: String, mem_mb: u64 },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Beat {
    pub worker: String,
    pub lease: u64,
    #[serde(default)]
    pub progress: Option<String>,
    /// What its job is doing now (crate::agent::jobs::Live), when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<crate::agent::jobs::Live>,
    /// The slot of its Mac running the job (crate::coord::lease::Lease::slot), when it says (an
    /// older app doesn't).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u32>,
}

/// Work done: a job's one hand-off (its saves and done record) and what its z6 tiles cost, or a task's
/// uploaded outputs, time and peak memory.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Done {
    pub worker: String,
    pub lease: u64,
    #[serde(default)]
    pub handoff: Option<Handoff>,
    /// Its job failed after the targets its hand-off says it did: the lease's others are held
    /// against the worker (as a failure's), those it failed on alone when it names them
    /// (`failed_on`).
    #[serde(default)]
    pub failed: bool,
    /// The targets its job failed on (crate::agent's `failed_on`): only these held; none (an older
    /// app's too), every target not done.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_on: Vec<String>,
    /// Failed, why it isn't its Mac's fault (as `Fail::excused`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub excused: String,
    #[serde(default)]
    pub costs: Vec<(String, Cost)>,
    /// What its targets took at least, as it saw them (crate::agent::memguard: cost key, floor).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floors: Vec<(String, Floor)>,
    /// The disk its targets took at least, as it saw them (cost key, MB), and the most it took over
    /// its whole run (MB).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<(String, u64)>,
    #[serde(default, skip_serializing_if = "is_zero64")]
    pub job_disk_mb: u64,
    #[serde(default)]
    pub outputs: Vec<task::Output>,
    /// Inputs a task's programs removed.
    #[serde(default)]
    pub removed: Vec<String>,
    #[serde(default)]
    pub secs: f64,
    #[serde(default)]
    pub peak_mb: u64,
    /// A job's hand-off its member wrote to the pool's journal itself (docs/pool.md §7.3): its lease
    /// ends and its targets are kept out of offers, but nothing is journaled here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub journaled: bool,
    /// Its run's timings (jobrt::timings), kept in `timings.jsonl` (an older worker sends none).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "jobrt::timings::lenient")]
    pub timings: Option<jobrt::timings::RunRec>,
}

/// Work failed: why, and for a task out of memory, the peak it reached (MB).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Fail {
    pub worker: String,
    pub lease: u64,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub oom_mb: Option<u64>,
    /// Stopped, not failed (the build paused, the Mac slept, its agent restarted, it couldn't start
    /// there): its targets aren't kept from the worker.
    #[serde(default)]
    pub interrupted: bool,
    /// What a job's targets took at least, as it saw them (crate::agent::memguard: cost key, floor):
    /// a job stopped past its Mac's limit says what it held.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floors: Vec<(String, Floor)>,
    /// The disk its targets took at least, as it saw them (cost key, MB), and the most it took over
    /// its whole run (MB).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<(String, u64)>,
    #[serde(default, skip_serializing_if = "is_zero64")]
    pub job_disk_mb: u64,
    /// The targets a failed job failed on (crate::agent's `failed_on`): only these held; none (an
    /// older app's too), every target of its lease.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_on: Vec<String>,
    /// Why its failure isn't its Mac's fault (crate::agent's `excused`: `SQUEEZED`, `SOURCE_DOWN`),
    /// none when it may be: an excused one holds its targets all the same, but counts nothing
    /// toward its Mac's brake on its step (sched::Brakes).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub excused: String,
}

/// `Fail::excused` of a job the memory guard stopped: a squeeze by the Mac's other work.
pub const SQUEEZED: &str = "stopped by the memory guard (a squeeze, not a fault of the Mac)";
/// `Fail::excused` of a job that failed on z6 tiles set aside alone: a server giving no answer.
pub const SOURCE_DOWN: &str = "it failed only on z6 tiles set aside (a server giving no answer)";

impl Coordinator {
    /// A viewer alone, from birth, answering on `listener`: a member's port with no broker
    /// (docs/pool.md §10, The build page): the page refused (it's the lead's, crate::coord::memberpage); `/api/live`,
    /// from the live store; this Mac's settings and hold; every other call refused. No state of a coordinator's: nothing loaded nor kept (its token,
    /// the one thing it makes, in a scratch folder of its own, emptied as it starts), no history,
    /// no background loop, no page address written.
    pub fn viewer(
        the_plan: &'static dyn crate::agent::seam::Plan,
        listeners: impl Into<Listeners>,
        me: &str,
        app: &str,
    ) -> Result<Coordinator> {
        let listeners = listeners.into();
        let dir = std::env::temp_dir().join(format!(
            "scenic-viewer-{}-{}",
            std::process::id(),
            listeners.listener.local_addr()?.port()
        ));
        std::fs::remove_dir_all(&dir).ok();
        // (Those of viewers whose process is gone: removed.)
        if let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let pid = name.strip_prefix("scenic-viewer-").and_then(|r| r.split('-').next()?.parse::<i32>().ok());
                // (Gone: no such process, as kill 0 tells; one of another user's is alive.)
                if pid.is_some_and(|p| unsafe { libc::kill(p, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)) {
                    std::fs::remove_dir_all(e.path()).ok();
                }
            }
        }
        Coordinator::start_with(the_plan, &dir, Some(listeners), me, app, Mode::Viewer, store::clock::real())
    }

    /// Starts answering on `port`, keeping its state in `dir`; `app`: the app this Mac's agent
    /// runs, the one an agent asking for work must run too.
    pub fn start(
        the_plan: &'static dyn crate::agent::seam::Plan,
        dir: &Path,
        port: u16,
        me: &str,
        app: &str,
    ) -> Result<Coordinator> {
        // (Listening first: a port in use writes nothing of its state. One a coordinator of this
        // process stopped on is free as its `stop` returned (a test's kept and taken over,
        // `listeners_on`); another process's is no reason to wait, and isn't waited for.)
        let listeners = anyhow::Context::with_context(listeners_on(port), || format!("listen on port {port}"))?;
        Coordinator::start_on(the_plan, dir, listeners, me, app)
    }

    /// The loopback address beside a wildcard `listener`, on its port: its jobs' address
    /// (`SCENIC_COORD`, 127.0.0.1). A wildcard listener leaves it to any process that binds it
    /// beside (SO_REUSEADDR, as std sets it), which then takes every connection this Mac's jobs
    /// make and refuses their token (a test's coordinator on the pool's port, #906); held here, no
    /// other can. None for a listener on one address. Held by another process (the agent before a
    /// restart, still letting go): said once, tried again every `LOOPBACK_RETRY` till it's free,
    /// never served beside; an error only when the agent is asked to stop meanwhile.
    fn loopback_beside(listener: &std::net::TcpListener) -> Result<Option<std::net::TcpListener>> {
        let at = listener.local_addr()?;
        if !at.ip().is_unspecified() {
            return Ok(None);
        }
        let mut said = false;
        loop {
            match store::spawn::listen((std::net::Ipv4Addr::LOCALHOST, at.port())) {
                Ok(l) => {
                    if said {
                        eprintln!("coordinator: 127.0.0.1:{} free: starting", at.port());
                    }
                    return Ok(Some(l));
                }
                Err(e) if !said => {
                    // (A test's doesn't wait: one beside it holding the port would leave it
                    // waiting for good, #914.)
                    if buildstore::out::testing() && !LOOPBACK_WAITS.with(|w| w.get()) {
                        anyhow::bail!(
                            "127.0.0.1:{} is another process's ({e}): a test's coordinator doesn't wait for it",
                            at.port()
                        );
                    }
                    eprintln!(
                        "coordinator: 127.0.0.1:{p} is another process's ({e}; lsof -nP -iTCP:{p} -sTCP:LISTEN): \
                         this Mac's jobs would reach it, not this coordinator; waiting for it to be free",
                        p = at.port()
                    );
                    said = true;
                }
                Err(_) => {}
            }
            if crate::agent::stopping() {
                anyhow::bail!("127.0.0.1:{} still another process's as the agent stops", at.port());
            }
            std::thread::sleep(LOOPBACK_RETRY);
        }
    }

    /// `start`, answering on `listeners`, already listening (a test's, on a port it held from the
    /// start: no other can take it between).
    pub fn start_on(
        the_plan: &'static dyn crate::agent::seam::Plan,
        dir: &Path,
        listeners: impl Into<Listeners>,
        me: &str,
        app: &str,
    ) -> Result<Coordinator> {
        let c =
            Coordinator::start_with(the_plan, dir, Some(listeners.into()), me, app, Mode::Lead, store::clock::real())?;
        c.open_store()?;
        Ok(c)
    }

    /// The lead's coordinator in this process alone, answering no port, on `clock`: its requests
    /// come by `call` (the pool's simulator, crate::pool's `sim`, over its network). No background
    /// thread of its own (no NAS probe, no phase sharer, no listener), its store open as
    /// `start_on`'s.
    #[cfg(test)]
    pub(crate) fn in_process(
        the_plan: &'static dyn crate::agent::seam::Plan,
        dir: &Path,
        me: &str,
        app: &str,
        clock: Arc<dyn store::clock::Clock>,
    ) -> Result<Coordinator> {
        let c = Coordinator::start_with(the_plan, dir, None, me, app, Mode::Lead, clock)?;
        c.open_store()?;
        Ok(c)
    }

    /// Whether it grants now (the pool's simulator's check that two leads never do at once): the
    /// build not paused, and its agent's last step said it may, within `UNTOLD_S` (`moving_now`).
    #[cfg(test)]
    pub(crate) fn granting(&self) -> bool {
        let s = self.shared.lock().unwrap();
        s.paused.is_none() && s.moving_now(s.wall_s()).is_none()
    }

    /// Its jobs' leases live now: their job runs' ids (epoch, n: `Lease::job`), worker, targets.
    #[cfg(test)]
    pub(crate) fn live_jobs(&self) -> Vec<(u64, u64, String, Vec<String>)> {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        s.leases
            .live(now)
            .filter(|l| matches!(l.work, Work::Job { .. }))
            .map(|l| (l.job().epoch, l.job().n, l.worker.clone(), l.targets().iter().map(|t| t.0.clone()).collect()))
            .collect()
    }

    /// The keys of the hand-offs its store holds taken and not yet merged (crate::coord::handoffs).
    #[cfg(test)]
    pub(crate) fn handoffs_taken(&self) -> Vec<String> {
        let h = self.shared.lock().unwrap().handoffs.clone();
        h.map(|h| h.taken().iter().filter_map(crate::pool::Entry::key).collect()).unwrap_or_default()
    }

    /// A JSON request to an in-process coordinator (`in_process`), from `from`, answered as
    /// `http::json` answers it: `answer_json`, refused once it has stopped.
    #[cfg(test)]
    pub(crate) fn call(&self, path: &str, body: &[u8], from: &str) -> Result<(u16, serde_json::Value)> {
        let stopped = self.routes.read().unwrap_or_else(|e| e.into_inner());
        if *stopped {
            return Ok((503, serde_json::json!({ "error": "this coordinator has stopped" })));
        }
        let journal = self.journal();
        let caller = Caller { local: false, page: false, from: from.to_string() };
        answer_json(path, body, &self.shared, &journal, &caller)
    }

    /// `start_on`, a member's broker (`Broker`) or a viewer alone (`viewer`): a coordinator on a
    /// wildcard `listener` answers the same on 127.0.0.1 beside it (`loopback_beside`), its jobs'
    /// address.
    /// `listeners` None: in this process alone (`in_process`), no port served. `clock`: its time
    /// (`Shared::clock`).
    #[allow(clippy::too_many_arguments)]
    fn start_with(
        the_plan: &'static dyn crate::agent::seam::Plan,
        dir: &Path,
        listeners: Option<Listeners>,
        me: &str,
        app: &str,
        mode: Mode,
        clock: Arc<dyn store::clock::Clock>,
    ) -> Result<Coordinator> {
        let viewer = mode == Mode::Viewer;
        let listening = match listeners {
            Some(Listeners { listener, loopback }) => {
                let loopback = match loopback {
                    None if !viewer => Self::loopback_beside(&listener)?,
                    l => l,
                };
                Some((listener, loopback))
            }
            None => None,
        };
        let port = match &listening {
            Some((l, _)) => l.local_addr()?.port(),
            None => 0,
        };
        if viewer {
            std::fs::create_dir_all(dir)?;
        } else {
            std::fs::create_dir_all(dir.join("journal"))?;
        }
        let token = http::token(dir)?;
        let now = clock.now();
        // The files of an agent before the store (crate::coord::kept), read by the lead's alone as
        // its store's first fill: a member's broker keeps no store, and a viewer's folder is its own
        // scratch (docs/agent-parts.md §9.5: a member's agent removes them).
        let lead = mode == Mode::Lead;
        let first_fill = |f: &str| if lead { std::fs::read(dir.join(f)).ok() } else { None };
        let mut leases = Leases::load(first_fill("leases.json"), TTL, now, clock.wall());
        // (What releases a target held for a newer app: this one, `Hold`.)
        leases.app = app.to_string();
        leases.me = me.to_string();
        // This Mac's own: its jobs ended with the agent that ran them.
        for l in leases.drop_where(|l| l.worker == me) {
            eprintln!("coordinator: {}'s lease ended with the agent before this one", l.what());
        }
        let costs = first_fill("costs.json").and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let floors = first_fill("floors.json").and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut disks: BTreeMap<String, u64> =
            first_fill("disks.json").and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        // (Measures of an old step shape dropped, `old_shape`: written without them at the next save.)
        let mut costs: BTreeMap<String, Cost> = costs;
        let mut floors: BTreeMap<String, Floor> = floors;
        costs.retain(|k, _| !old_shape(k));
        floors.retain(|k, _| !old_shape(k));
        disks.retain(|k, _| !old_shape(k));
        let (job_disks, fills) = if lead { job_disks_load(dir, &mut disks) } else { Default::default() };
        // The build's pause, as it was when the agent before this one stopped (`{pause, at}`; an older
        // agent's, the pause alone).
        let kept: serde_json::Value =
            first_fill("pause.json").and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let (paused, pause_at): (Option<jobrt::control::Pause>, u64) = match kept.get("at") {
            Some(at) if kept.get("pause").is_some() => {
                (serde_json::from_value(kept["pause"].clone()).ok().flatten(), at.as_u64().unwrap_or(0))
            }
            _ => {
                let p: Option<jobrt::control::Pause> = serde_json::from_value(kept).ok();
                let at = p.as_ref().map_or(0, |p| p.at);
                (p, at)
            }
        };
        // (No later than a minute from now: an ask's time past that is passed over, `AHEAD_S`.)
        let pause_at = pause_at.min(unix_now() + AHEAD_S);
        // (The lead's history on its disk; a member's broker's in its memory alone, its agent
        // noting its tasks to the lead: crate::coord::notes.)
        // (The lead's file of before the days folded into them first: crate::agent::nasimport.)
        if lead {
            crate::agent::nasimport::fold_history_file(dir);
        }
        let mut history = history::History::load(the_plan, lead.then(|| dir.join(poolstore::HISTORY)).as_deref());
        // (No lease number its history names given again: a job's id, docs/pool.md §7.5, whatever
        // the clock or the files lost.)
        if let Some(n) = history.highest_lease() {
            leases.past(n);
        }
        if lead {
            history.add(history::Event {
                worker: Some(me.to_string()),
                note: format!("app {app}"),
                ..history::Event::new("agent")
            });
        }
        // (The devices a page once had to be accepted as: no more, `devices.json` with them.)
        std::fs::remove_file(dir.join("devices.json")).ok();
        let mut shared = Shared {
            sched: sched::Sched {
                the_plan,
                leases,
                offers: Vec::new(),
                offered: Default::default(),
                drops: Default::default(),
                done: BTreeMap::new(),
                failed: BTreeMap::new(),
                fail_hold: Default::default(),
                workers: BTreeMap::new(),
                step_rooms: BTreeMap::new(),
                sustained_rooms: BTreeMap::new(),
                costs,
                floors,
                disks,
                job_disks,
                fills,
                needs: Default::default(),
                needs_rev: 0,
                app: app.to_string(),
                placement: None,
                nas: None,
                nas_own: None,
                lead_name: me.to_string(),
                nas_waits: Default::default(),
                nas_reserved_at: Default::default(),
                quiet_since: Default::default(),
                quiet_waits: Default::default(),
                last: BTreeMap::new(),
                measured_steps: Default::default(),
                measured_of: Default::default(),
                drop_needs: Default::default(),
                kept_leases: Default::default(),
                packing: Default::default(),
                placed: Default::default(),
                provisional_at: Default::default(),
                paces: Default::default(),
                records: Default::default(),
                tuning: Default::default(),
                batch_s: 0,
                lefts: sched::Lefts::of(history.left_ratios()),
                stopped: BTreeMap::new(),
                event_jobs: Default::default(),
            },
            pass: String::new(),
            plan: 0,
            planning: 0,
            resume: None,
            tasks: task::Tasks::new(dir.join("tasks")),
            paused,
            pause_at,
            history,
            lefts_at: 0,
            jobspans: lead.then(|| Arc::new(jobspans::Store::new(dir.join(jobspans::DIR)))),
            moving: None,
            told: None,
            min_app: None,
            pool_member: None,
            led: None,
            reach: None,
            brief: None,
            inbox: None,
            handoffs: None,
            asks: asks::Lead::default(),
            small: budgets::Small::default(),
            said: None,
            beats: None,
            page: PageFiles::default(),
            inputs_asks: Vec::new(),
            redo_asks: Vec::new(),
            nas_failures: 0,
            nas_pace: Default::default(),
            nas_probes: Vec::new(),
            nas_disks: Vec::new(),
            nas_mount: None,
            refused: BTreeMap::new(),
            done_by: BTreeMap::new(),
            handoffs_refused: BTreeMap::new(),
            brakes: sched::Brakes::default(),
            answers: BTreeMap::new(),
            brokers: None,
            pageview: None,
            live: None,
            catalogues: None,
            maplog: None,
            gc: None,
            built: None,
            regions: None,
            region_steps: None,
            region_steps_asked: None,
            tocome: None,
            tocome_before: None,
            viewer,
            broker: mode == Mode::Broker,
            releases: None,
            settings: None,
            hold_wait: HOLD_WAIT,
            page_acts: Vec::new(),
            keep: Default::default(),
            own_cap: None,
            dir: dir.to_path_buf(),
            clock,
            headers_max_ms: Arc::new((http::HEADERS_MAX.as_millis() as u64).into()),
        };
        if !viewer {
            shared.save_leases();
        }
        let events = shared.history.all();
        shared.sched.set_stopped(&events);
        let shared = Arc::new(Mutex::new(shared));
        // This agent's jobs' own token (they offer tasks): never published; kept (`jobs-token`), so
        // a job outlives its coordinator's restart with it (an agent restarted into an update that
        // took its running jobs over, a member's broker become its lead's coordinator). A viewer's
        // is its own: it takes no job's offers.
        let job_token = if viewer { http::random()? } else { http::job_token(dir)? };
        let root = Arc::new(Mutex::new(None));
        let stopped: Arc<std::sync::atomic::AtomicBool> = Default::default();
        let wake: Arc<tokio::sync::Notify> = Default::default();
        let (closed_tx, closed) = std::sync::mpsc::channel();
        let routes: Arc<std::sync::RwLock<bool>> = Default::default();
        let cors: Arc<std::sync::RwLock<Option<BTreeSet<String>>>> = Default::default();
        let ctx = http::Ctx {
            shared: shared.clone(),
            token: token.clone(),
            job_token: job_token.clone(),
            journal: dir.join("journal"),
            routes: routes.clone(),
            cors: cors.clone(),
        };
        let taken: Arc<std::sync::atomic::AtomicU64> = Default::default();
        let Some((listener, loopback)) = listening else {
            // (In this process alone: no listener, no thread of its own.)
            drop((ctx, closed_tx));
            return Ok(Coordinator {
                shared,
                contact: Contact { urls: Vec::new(), token, page: None },
                job_token,
                port,
                me: me.to_string(),
                root,
                stopped,
                wake,
                closed: Mutex::new(None),
                routes,
                cors,
                phases: None,
                taken,
            });
        };
        let urls = http::serve(listener, loopback, port, ctx, stopped.clone(), wake.clone(), taken.clone(), closed_tx)?;
        if !viewer {
            nas_prober(shared.clone(), root.clone(), stopped.clone(), me.to_string());
        }
        let phases = (mode == Mode::Lead).then(|| {
            let p = Phases::default();
            phase_sharer(dir.join("timings.jsonl"), p.clone(), shared.clone(), me.to_string(), stopped.clone());
            p
        });
        let c = Coordinator {
            shared,
            contact: Contact { urls, token, page: None },
            job_token,
            port,
            me: me.to_string(),
            root,
            stopped,
            wake,
            closed: Mutex::new(Some(closed)),
            routes,
            cors,
            phases,
            taken,
        };
        if !viewer {
            c.write_page();
        }
        Ok(c)
    }

    /// The connections it has taken so far.
    #[cfg(test)]
    pub(crate) fn connections_taken(&self) -> u64 {
        self.taken.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many leases are out now (jobs' and tasks').
    pub fn leases_out(&self) -> usize {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        s.leases.all(now).len()
    }

    /// Whether work was held back for the NAS budget in the last two minutes (`Sched::nas_waiting`):
    /// the lead's agent samples the NAS's answers then too (crate::agent's `tend_live`), as with
    /// leases out. With nothing running anywhere no Mac lists the NAS, and a pacing reading no
    /// answers never sees it has room, to end a lone job's hold or grow the window for the work
    /// waiting.
    pub fn nas_waiting(&self) -> bool {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        s.nas_waiting(now)
    }

    /// Stops answering (this process no longer leads): its runtime shut down, its listeners closed
    /// (a test program's kept for the next of it on the port, `KEPT`) once this returns (its thread
    /// says so, `closed`: no clock decides it), whatever a blocking task of it waits on. Its state stays on disk, as the
    /// requests under way left it: the JSON routes under way are let finish (local and short: the
    /// state's lock and its files), and none starts after, so no JSON route writes once this
    /// returns (an upload's rename already under way, `/work/out`, may still land).
    pub fn stop(&self) {
        self.stopped.store(true, std::sync::atomic::Ordering::Relaxed);
        *self.routes.write().unwrap_or_else(|e| e.into_inner()) = true;
        // (Once no route is under way: what they saved is on disk.)
        let keep = self.shared.lock().unwrap_or_else(|e| e.into_inner()).keep.clone();
        keep.stop();
        self.wake.notify_one();
        if let Some(rx) = self.closed.lock().unwrap_or_else(|e| e.into_inner()).take() {
            // (Its thread gone already, its listener with it: the sender dropped.)
            rx.recv().ok();
        }
        // (A viewer's scratch folder goes with it; its locks taken though a panic poisoned them, as
        // a drop runs this while a panic unwinds, where a second panic aborts the process.)
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if s.viewer {
            std::fs::remove_dir_all(&s.dir).ok();
        }
    }

    /// Writes the build page's address for this Mac's status bar (tools/status): over HTTPS when
    /// `tailscale serve` proxies the coordinator (a secure context, where the page may keep the
    /// screen on), else its first address. (No key in it.)
    fn write_page(&self) {
        let Some(base) = http::served_https(self.port).or_else(|| self.contact.urls.first().map(|u| format!("{u}/")))
        else {
            return;
        };
        let page = self.shared.lock().unwrap().dir.join("page");
        let text = format!("{base}\n");
        if std::fs::read_to_string(&page).ok().as_deref() != Some(text.as_str())
            && store::whole::write(&page, text.as_bytes()).is_ok()
        {
            if let Ok(f) = std::fs::File::open(&page) {
                store::sys::set_mode(&f, 0o600).ok();
            }
        }
    }

    /// The NAS's project folder as the agent has it now (None: away), for its NAS probe
    /// (`nas_prober`).
    pub fn set_root(&self, root: Option<&store::nasfs::NasRoot>) {
        *self.root.lock().unwrap() = root.cloned();
    }

    /// Where the hand-offs it took are journaled (a folder per worker), for the agent to merge.
    pub fn journal(&self) -> PathBuf {
        self.shared.lock().unwrap().dir.join("journal")
    }

    /// How to reach it: its addresses, its page over HTTPS when `tailscale serve` proxies it (it may
    /// come or go), the pool's token. Its agent keeps it as this Mac's lead's (coordwire::lead's
    /// `save`), and its beats' answers give the members its addresses and page while it leads
    /// (`held::Answer::reach`); the build page's address here written too.
    pub fn reach(&self) -> Contact {
        self.write_page();
        let mut contact = self.contact.clone();
        contact.page = http::served_https(self.port);
        self.shared.lock().unwrap().reach =
            Some(held::Reach { urls: contact.urls.clone(), page: contact.page.clone() });
        contact
    }

    /// `hold_for` a new run (a test's own job).
    #[cfg(test)]
    pub fn hold(&self, step: &str, targets: &[(String, String)]) -> Option<u64> {
        self.hold_for(step, targets, None)
    }

    /// A lease for this Mac's own job of `step` over `targets`, unless a worker holds one of them,
    /// or (a job of no targets, like buildings, either side) any job of the step; its id. For job
    /// run `job` when it began under another lease (its own lapsed or lost while it ran on,
    /// crate::agent): its id kept (crate::coord::lease::Lease::job).
    pub fn hold_for(&self, step: &str, targets: &[(String, String)], job: Option<jobrt::jobid::JobId>) -> Option<u64> {
        let mut s = self.shared.lock().unwrap();
        let now = s.now();
        let held = s.leases.held(step, now);
        if targets.iter().any(|t| held.contains(&t.0))
            || s.leases.live(now).any(|l| {
                matches!(&l.work, Work::Job { step: st, targets: ts } if st == step && (ts.is_empty() || targets.is_empty()))
            })
        {
            return None;
        }
        // (In the pool, a target a member did under this key, its entry not merged yet: as held.)
        if s.leases.epoch > 0 && targets.iter().any(|(t, k)| s.done.get(&(step.to_string(), t.clone())) == Some(k)) {
            return None;
        }
        let work = Work::Job { step: step.to_string(), targets: targets.to_vec() };
        let unix = s.wall_s();
        let id = match job {
            Some(j) => s.leases.grant_for(&self.me, work, now, unix, j),
            None => s.leases.grant_at(&self.me, work, now, unix),
        };
        s.save_leases();
        Some(id)
    }

    /// The leases this Mac's slots run jobs under now (crate::agent: each loop): those never lapse,
    /// beats or not, while they're said; one whose job ended leaves and lapses as any (#666).
    /// Each with the slot running it (`Lease::slot`).
    pub fn keep_own(&self, ids: BTreeMap<u64, u32>) {
        let mut s = self.shared.lock().unwrap();
        for (&id, &k) in &ids {
            let me = self.me.clone();
            s.leases.at_slot(id, &me, k);
        }
        s.leases.mine = ids.into_keys().collect();
    }

    /// Keeps this Mac's job's lease alive; false when it lapsed (the job paused too long, or the
    /// agent was stuck) and another may be building its targets.
    pub fn renew(&self, id: u64, progress: Option<String>) -> bool {
        self.renew_live(id, progress, None)
    }

    /// `renew`, with what its job is doing now (crate::agent::jobs::Live).
    pub fn renew_live(&self, id: u64, progress: Option<String>, live: Option<crate::agent::jobs::Live>) -> bool {
        let mut s = self.shared.lock().unwrap();
        let now = s.now();
        s.leases.renew_live(id, &self.me, progress, live, now)
    }

    /// Ends this Mac's job's lease; `done`: the targets it recorded (not granted again while a plan
    /// made before their record was read offers them at those keys: `offer`; the rest are free
    /// again).
    pub fn finish(&self, id: u64, done: &[(String, String)]) {
        self.end_own(id, done, None);
    }

    /// `finish`, its job failed: the targets it failed on (`failed_on`), else its targets not
    /// `done`, are kept from this Mac as a member's failed ones are from it (the backoff,
    /// `Sched::fail_hold`), as its "end" event says (`held`, `failed`).
    /// Not its Mac's fault (`excused`, as `Fail::excused`): not toward its brake on the step.
    pub fn finish_failed(&self, id: u64, done: &[(String, String)], failed_on: &[String], excused: &str) {
        self.end_own(id, done, Some((failed_on, excused)));
    }

    fn end_own(&self, id: u64, done: &[(String, String)], failed_on: Option<(&[String], &str)>) {
        let mut s = self.shared.lock().unwrap();
        let now = s.now();
        if let Some(l) = s.leases.finish(id, &self.me, now) {
            if let Work::Job { step, targets } = &l.work {
                for (t, k) in done {
                    s.done.insert((step.clone(), t.clone()), k.clone());
                    s.done_by.insert((step.clone(), t.clone()), (l.job(), self.me.clone()));
                }
                if let Some((on, excused)) = failed_on {
                    let left: Vec<&String> =
                        targets.iter().map(|t| &t.0).filter(|t| !done.iter().any(|d| d.0 == **t)).collect();
                    let held = held_of(&left, on);
                    for t in &held {
                        let e = s.failed.entry((self.me.clone(), cost_key(step, t))).or_insert((now, 0));
                        *e = (now, e.1 + 1);
                    }
                    let me = self.me.clone();
                    s.job_failed(&me, step, &held, excused);
                }
            }
            s.save_leases();
        }
    }

    /// What the lead's merge did with the hand-offs (crate::pool::records::Merged): `done`, the
    /// jobs of those it applied, and `again`, the work of those it didn't take (refused, or passed
    /// over with the records under other keys). Each of `again`'s targets' done entries at those
    /// keys let go where that job made it (`Shared::done_by`; one a later job of the same target
    /// made at the same key is that job's, its own hand-off still to merge), so they're granted
    /// again at the next ask. A refused one's targets are counted in `Shared::handoffs_refused`
    /// (the status's), and from crate::agent::flags::REFUSED_AGAIN refusals in a row on flagged
    /// and held in backoff against the worker its job ran on (as a failure's, `Sched::fail_hold`,
    /// doubling with each refusal after), and in the history ("refused": its member's Mac, its
    /// job, targets and why: what the lead's restart counts them again from, `seed_backoff`). A
    /// merged job's targets' refusals end there.
    pub fn merged(&self, done: &[crate::pool::records::MergedJob], again: &[crate::pool::records::Again]) {
        if done.is_empty() && again.is_empty() {
            return;
        }
        let mut s = self.shared.lock().unwrap();
        let (now, unix) = (s.now(), s.wall_s());
        for (_, _, step, targets) in done {
            for t in targets {
                s.handoffs_refused.remove(&(step.clone(), t.clone()));
            }
        }
        for a in again {
            let worker = s.refused_worker(a);
            for (t, k) in &a.targets {
                let at = (a.step.clone(), t.clone());
                if s.done.get(&at) == Some(k) && s.done_by.get(&at).is_none_or(|(j, _)| *j == a.job) {
                    s.done.remove(&at);
                    s.done_by.remove(&at);
                }
            }
            let Some(why) = &a.refused else { continue };
            let host = s.beats.as_ref().and_then(|b| b.get(&a.member, unix)).map(|h| h.pool.host);
            let mac = match (&worker, host) {
                (Some(w), _) => crate::paces::mac_of(w).to_string(),
                (None, Some(h)) => h,
                (None, None) => a.member.clone(),
            };
            for (t, _) in &a.targets {
                let r = s.handoffs_refused.entry((a.step.clone(), t.clone())).or_default();
                *r = HandoffRefusal {
                    step: a.step.clone(),
                    target: t.clone(),
                    times: r.times + 1,
                    at: unix,
                    mac: mac.clone(),
                    why: why.clone(),
                };
                // (Held from its second refusal in a row on: one alone may be a one-off, such as a
                // name GC was removing then, and a step the lead alone runs has no other Mac.)
                let Some(n) = r.times.checked_sub(crate::agent::flags::REFUSED_AGAIN - 1).filter(|n| *n > 0) else {
                    continue;
                };
                if let Some(w) = &worker {
                    let e = s.failed.entry((w.clone(), cost_key(&a.step, t))).or_insert((now, 0));
                    *e = (now, e.1.max(n));
                }
            }
            let e = history::Event {
                worker: Some(mac),
                job: Some(a.job),
                step: Some(a.step.clone()),
                targets: a.targets.iter().map(|t| t.0.clone()).collect(),
                ok: Some(false),
                note: why.chars().take(300).collect(),
                ..history::Event::new("refused")
            };
            s.history.add(e);
        }
    }

    /// The targets whose hand-offs the lead's merge refused one after another (`Shared::handoffs_refused`),
    /// for the status (`Status::handoffs_refused`), in step and target order.
    pub fn handoffs_refused(&self) -> Vec<HandoffRefusal> {
        self.shared.lock().unwrap().handoffs_refused.values().cloned().collect()
    }

    /// The offered targets that fit no Mac heard from that runs their step at its best (`TooBig`,
    /// `Sched::too_big`), by their last asks: this Mac's own with its capacity (`own_cap`), as a
    /// member's carries its (its ask is kept without it, `ask_own`).
    pub fn too_big(&self) -> Vec<TooBig> {
        let mut s = self.shared.lock().unwrap();
        let now = s.now();
        s.take_rooms();
        let macs = s.macs();
        let macs: Vec<(&str, &Ask)> = macs.iter().map(|(n, a)| (n.as_str(), a)).collect();
        s.sched.too_big(&macs, now)
    }

    /// The steps whose targets' reruns show their memory moved with its cost version unchanged
    /// (`NotRaised`, `Shared::not_raised`): flagged (crate::agent::flags::not_raised).
    pub fn not_raised(&self) -> Vec<NotRaised> {
        self.shared.lock().unwrap().not_raised()
    }

    /// This Mac's own agent asking for work as any member does (docs/pool.md §7.2): granted by the
    /// same packing (`pack`) and under this Mac's name, the plan's offers in plan order, the lead's
    /// own planned jobs among them (`Offer::job`, granted to it alone: crate::agent::every::grants)
    /// but those named in `skip` (they can't start now, for a reason of the agent's own), and only
    /// while the offers are plan `plan`'s, the one whose jobs the agent holds: an id names a job
    /// of one plan alone (the same id, a redo's, in each plan, its targets that plan's), so a newer plan's job granted to an
    /// agent still holding the last plan's would run the last one's work, its done record not the
    /// lease's, and be granted again at once (task #923). Nothing while the build is paused or the
    /// lead is moving. Its leases are renewed and ended as this Mac's own (`renew`, `finish`).
    pub fn ask_own(&self, a: &Ask, skip: &BTreeSet<String>, plan: u64) -> Option<Grant> {
        let mut s = self.shared.lock().unwrap();
        // (The lock held: what follows is the packing, the agent loop's phase until its next.)
        crate::agent::nasread::phase("the grants: the coordinator's packing");
        let now = s.now();
        if let Some(why) = s.paused.as_ref().map(|p| p.why()).or_else(|| s.moving_now(s.wall_s())) {
            let me = self.me.clone();
            s.refused_ask(&me, a.want, &why);
            return None;
        }
        let mut a = a.clone();
        a.worker = self.me.clone();
        // (Its jobs' threads as its ask says them, before it's packed: its agent decides them
        // just before it asks, after its last `set_capacity`.)
        if let Some(c) = &a.cap {
            s.note_threads(&self.me, c);
        }
        // (Its capacity kept as this Mac's own, `set_capacity`, not as a worker's: said once.)
        let seen = Ask { cap: None, ..a.clone() };
        s.seen(&self.me, format!("asked for {} steps", a.can.len()), Some(&seen), now);
        let same_plan = s.plan == plan;
        let offers: Vec<Offer> = s
            .offers
            .iter()
            .filter(|o| a.can.contains(&o.step) && o.job.as_ref().is_none_or(|j| same_plan && !skip.contains(j)))
            .cloned()
            .collect();
        s.pack(&a, &offers, true, now)
    }

    /// The scheduler's state now, as data (`sched::State`): what the forecast runs the scheduler on.
    /// This Mac's own ask with its capacity (`own_cap`), as a member's carries its; the batch length
    /// as set.
    pub fn sched_state(&self) -> sched::State {
        let mut s = self.shared.lock().unwrap();
        s.take_rooms();
        let now = s.now();
        let mut st = s.sched.state(sched::Clock { now, unix: unix_of(now) });
        st.batch_s = s.asks.settings.batch_s().unwrap_or(0);
        st.tuning = s.asks.settings.needs();
        st.fail_hold = s.asks.settings.backoff();
        for w in st.workers.iter_mut().filter(|w| w.ask.worker == self.me) {
            w.ask.cap = s.own_cap.clone();
        }
        st
    }

    /// The number of the plan the next offers come from (`Grant::plan`).
    pub fn set_plan(&self, n: u64) {
        self.shared.lock().unwrap().plan = n;
    }

    /// Plan `n` started (crate::agent::plan's numbering): a cancel told before its offers come is
    /// noted at it (`Shared::planning`).
    pub fn plan_started(&self, n: u64) {
        let mut s = self.shared.lock().unwrap();
        s.planning = s.planning.max(n);
    }

    /// The plan's work, in plan order, and its pass: the steps offered to every member, and the
    /// lead's own planned jobs (`Offer::job`). Work done (`sched::Sched::done`) is kept out while
    /// the plan still offers it at the key it was done under (a plan made from records read before
    /// its hand-off was merged); else let go: a plan that read its record offers it no more, and
    /// one done under another key than the plan's now is to do again.
    pub fn offer(&self, pass: &str, offers: Vec<Offer>) {
        let mut s = self.shared.lock().unwrap();
        let planned: BTreeMap<(&str, &str), &str> = offers
            .iter()
            .flat_map(|o| o.targets.iter().map(move |(t, k, _)| ((o.step.as_str(), t.as_str()), k.as_str())))
            .collect();
        let done = std::mem::take(&mut s.done);
        s.done = done
            .into_iter()
            .filter(|((st, t), k)| planned.get(&(st.as_str(), t.as_str())) == Some(&k.as_str()))
            .collect();
        let Shared { sched, done_by, handoffs_refused, .. } = &mut *s;
        done_by.retain(|at, _| sched.done.contains_key(at));
        // (A target the plan offers no more, at any key: its record read, or no longer planned.)
        handoffs_refused.retain(|(st, t), _| planned.contains_key(&(st.as_str(), t.as_str())));
        s.pass = pass.to_string();
        // (Without what was cancelled after this plan began; the cancels before it forgotten,
        // lease::Cancelled.)
        let plan = s.plan;
        // (Saved only when one was forgotten: a plan's offers come every few seconds.)
        if s.leases.forget_cancels_before(plan) {
            s.save_leases();
        }
        let offers = offers.iter().filter_map(|o| s.leases.unoffered(plan, o)).collect();
        s.set_offers(offers);
        let steps: BTreeSet<String> = s.offers.iter().map(|o| o.step.clone()).collect();
        s.last.retain(|(_, st), _| steps.contains(st));
    }

    /// The NAS budget's limits (jobrt::budget::nas; None: off). Its probes set them while the
    /// switch is on (`nas_prober`); the tests and the simulator set them here.
    pub fn set_nas(&self, limits: Option<jobrt::budget::nas::Limits>) {
        let mut s = self.shared.lock().unwrap();
        (s.nas, s.nas_own) = (limits, limits);
    }

    /// Whether the NAS's limits are known (`nas_own`: a probe landed, this day's best kept): the
    /// lead's slots' ramp holds at its start until they are (crate::agent's `tend_ramp`).
    pub fn nas_known(&self) -> bool {
        self.shared.lock().unwrap().nas_own.is_some()
    }

    /// Whether the NAS probes are failing: `NAS_FAILED_RUN` or more in a row (`Shared::nas_failures`):
    /// the ramp holds, and its stretch starts again. One failed alone isn't failing.
    pub fn nas_failing(&self) -> bool {
        self.shared.lock().unwrap().nas_failures >= NAS_FAILED_RUN
    }

    /// Tests: the probes failed `n` in a row (0: the last landed).
    pub fn set_nas_failures(&self, n: u32) {
        self.shared.lock().unwrap().nas_failures = n;
    }

    /// Whether this Mac's running job of a quiet step (jobrt::budget::nas::QUIET_STEPS: the clean-up)
    /// over `targets` should yield the NAS (task #451): a target held back for the budget alone for
    /// `OWN_AGE` (`Shared::nas_reserved`) that doesn't fit beside the leased jobs now but would
    /// without this one. Why, in words; None: it goes on.
    pub fn nas_yield(&self, step: &str, targets: &[String]) -> Option<String> {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        let (nw, running, _, _) = s.nas_room(now, true)?;
        let (st, t, rw) = s.nas_reserved(&nw, now)?;
        if st == step {
            return None;
        }
        // (Its own lease's weight, as `running` counts it: `Sched::job_weight`.)
        let mine = s.leases.all(now).into_iter().find(|l| {
            l.worker == self.me
                && matches!(&l.work, Work::Job { step: st, targets: ts } if st == step && ts.iter().map(|t| &t.0).eq(targets.iter()))
        });
        let (w, _) = match &mine {
            Some(l) => s.job_weight(&nw, l, now),
            None => sched::Sched::job_nas(&nw, step, Some(&self.me), targets.iter().map(String::as_str)),
        };
        let win = nw.limits.window;
        (w > 0 && running.saturating_add(rw) > win && running.saturating_sub(w).saturating_add(rw) <= win).then(|| {
            format!(
                "yields the NAS to {st} {t}, held back for it {} min or more",
                jobrt::budget::nas::OWN_AGE.as_secs() / 60
            )
        })
    }

    /// Why the pacing holds new NAS work back, if it does ("NAS work paced to 35 % of the NAS, 70 %
    /// in use (the NAS answering m4 in 16 ms, 3.2× its best)", jobrt::budget::nas::Pace::why).
    pub fn nas_paced(&self) -> Option<String> {
        self.shared.lock().unwrap().nas_pace.why()
    }

    /// The targets waiting on the NAS budget alone for longer than `NAS_WAIT_SAY_S` (passed over in
    /// the last two minutes): (step, target, minutes), for the status's waiting lines; a quiet
    /// step's job held back for a quiet NAS that long (`quiet_since`, passed over in the last two
    /// minutes: `quiet_waits`) with no target (task #1136: GC held so said nothing).
    pub fn nas_waits(&self) -> Vec<(String, String, u64)> {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        let say = |first: &Instant| {
            let d = now.saturating_duration_since(*first);
            (d >= Duration::from_secs(NAS_WAIT_SAY_S)).then_some(d.as_secs() / 60)
        };
        let mut g = s.nas_waits.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|_, (_, last, _)| now.saturating_duration_since(*last) < Duration::from_secs(120));
        let mut out: Vec<(String, String, u64)> =
            g.iter().filter_map(|((st, t), (first, ..))| Some((st.clone(), t.clone(), say(first)?))).collect();
        drop(g);
        let quiet = s.quiet_waits.lock().unwrap_or_else(|e| e.into_inner());
        let since = s.quiet_since.lock().unwrap_or_else(|e| e.into_inner());
        out.extend(
            quiet
                .iter()
                .filter(|(_, (last, _))| now.saturating_duration_since(*last) < Duration::from_secs(120))
                .filter_map(|(st, _)| Some((st.clone(), String::new(), say(since.get(st)?)?))),
        );
        out
    }

    /// The lead's own Mac's capacity, measured each loop (its jobs ask nothing): the threads its
    /// running jobs run on counted, as a member's are at its beat (crate::coord::held::beat).
    pub fn set_capacity(&self, cap: Option<Capacity>) {
        let mut s = self.shared.lock().unwrap();
        if let Some(c) = &cap {
            s.note_threads(&self.me, c);
        }
        s.own_cap = cap;
    }

    /// Each member's capacity as last said: this Mac's own first (`set_capacity`), then each worker
    /// around whose ask carried one.
    pub fn capacities(&self) -> Vec<(String, Capacity)> {
        self.shared.lock().unwrap().capacities(&self.me)
    }

    /// The NAS as the lead sees it (`NasView`), for the status; None before its prober knows the
    /// NAS (no probe kept, no disk read).
    pub fn nas_view(&self) -> Option<NasView> {
        let s = self.shared.lock().unwrap();
        let p = &s.nas_pace;
        (!s.nas_probes.is_empty() || p.last.is_some()).then(|| NasView {
            probes: s.nas_probes.clone(),
            limits: s.nas_own,
            load_pct: p.load.filter(|v| v.is_finite()).map(|v| (v * 10.0).round() / 10.0),
            target_pct: p.target,
            pace: p.last.clone(),
            window: p.window(),
            tuning: p.tuning,
            // (Finite alone: a NaN would be written null and the status read back not at all.)
            disks_pct: s.nas_disks.iter().copied().filter(|v| v.is_finite()).collect(),
            traffic: pool_traffic(&s.capacities(&self.me)),
            mount: s.nas_mount.clone(),
        })
    }

    /// Tests: `refusals_with`, each in the coordinator's own words.
    #[cfg(test)]
    pub fn refusals(&self) -> BTreeMap<String, String> {
        self.refusals_with(|_, _, w| w.to_string())
    }

    /// The disk (MB) the job this Mac's own last ask (`ask_own`) was refused for its disk alone
    /// needs (`sched::Held::disk_mb`): what its agent frees its caches toward past its room target
    /// and reservations. None: that ask held no job back for its disk alone.
    pub fn own_held_disk_mb(&self) -> Option<u64> {
        self.shared.lock().unwrap().refused.get(&self.me).and_then(|(_, h)| h.disk_mb)
    }

    /// Whether this Mac's own last ask (`ask_own`) was offered no work at all
    /// (`sched::Rule::offers_none`): nothing waits for its cores.
    pub fn own_offered_none(&self) -> bool {
        self.shared.lock().unwrap().refused.get(&self.me).is_some_and(|(_, h)| h.rule.offers_none())
    }

    /// Why nothing more runs on each worker, as its last ask was packed (`Shared::refused`), the
    /// refusal itself younger than `CAP_FRESH_S` (older ones dropped here): the status's, per Mac,
    /// each said by `say` of its worker, its rule and its words: the lead's status words a refusal
    /// no offer reached the room rule for (`sched::Rule::Empty`, `Rule::Away`) with the plan's
    /// waits, which the coordinator doesn't know (crate::agent::flags::nothing_words).
    pub fn refusals_with(&self, say: impl Fn(&str, sched::Rule, &str) -> String) -> BTreeMap<String, String> {
        let mut s = self.shared.lock().unwrap();
        // (Old ones let go: a worker gone asks no more.)
        let unix = s.wall_s();
        s.refused.retain(|_, (at, _)| unix.saturating_sub(*at) < CAP_FRESH_S);
        s.refused
            .iter()
            .filter(|(_, (at, _))| unix.saturating_sub(*at) < CAP_FRESH_S)
            .map(|(w, (_, why))| (w.clone(), say(w, why.rule, &why.words)))
            .collect()
    }

    /// Each worker's asks answered since `since` (unix s), oldest first (`Shared::answers`), the
    /// older than `ANSWERS_S` let go: what the lead's departure lines name.
    pub fn answers(&self, since: u64) -> BTreeMap<String, Vec<Answer>> {
        let mut s = self.shared.lock().unwrap();
        let old = s.wall_s().saturating_sub(ANSWERS_S);
        s.answers.retain(|_, q| {
            q.retain(|x| x.at >= old);
            !q.is_empty()
        });
        s.answers
            .iter()
            .map(|(w, q)| (w.clone(), q.iter().filter(|x| x.at >= since).cloned().collect::<Vec<_>>()))
            .filter(|(_, v)| !v.is_empty())
            .collect()
    }

    /// Each step's phase shares over its last runs, as its thread last read the build's timings
    /// (`phase_sharer`; empty till then).
    pub fn phase_shares(&self) -> BTreeMap<String, jobrt::timings::PhaseShares> {
        self.phases.as_ref().map(|p| p.shares.lock().unwrap_or_else(|e| e.into_inner()).clone()).unwrap_or_default()
    }

    /// Each step's time by phase over the page's chart ranges, as its thread last summed them
    /// (`phase_sharer`, every minute; None till then).
    pub fn phase_times(&self) -> Option<Arc<jobrt::timings::PhaseTimes>> {
        self.phases.as_ref().and_then(|p| p.times.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    /// Each Mac's speed from the build's timings (jobrt::timings::Speeds), as its thread last read
    /// them (`phase_sharer`; None till then, and on a member's broker).
    pub fn speeds(&self) -> Option<jobrt::timings::Speeds> {
        self.phases.as_ref().and_then(|p| p.speeds.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    /// Each worker's share of the NAS budget now: its leased jobs' NAS weights summed, in
    /// thousandths of the whole (jobrt::budget::nas::WHOLE). Empty before the NAS is probed.
    pub fn nas_shares(&self) -> BTreeMap<String, u32> {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        let Some((nw, _, _, _)) = s.nas_room(now, true) else { return BTreeMap::new() };
        let mut out: BTreeMap<String, u32> = BTreeMap::new();
        for lease in s.leases.all(now) {
            if matches!(lease.work, Work::Job { .. }) {
                let (w, _) = s.job_weight(&nw, &lease, now);
                let e = out.entry(lease.worker.clone()).or_default();
                *e = e.saturating_add(w);
            }
        }
        out
    }

    /// What one job of each step leased now weighs of the NAS budget (its heaviest's, thousandths
    /// of the whole): the page's "a terrain job is allowed 12 %". Empty before the NAS is probed.
    pub fn nas_step_weights(&self) -> BTreeMap<String, u32> {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        let Some((nw, _, _, _)) = s.nas_room(now, true) else { return BTreeMap::new() };
        let mut out: BTreeMap<String, u32> = BTreeMap::new();
        for lease in s.leases.all(now) {
            if let Work::Job { step, .. } = &lease.work {
                let (w, _) = s.job_weight(&nw, &lease, now);
                let e = out.entry(step.clone()).or_default();
                *e = (*e).max(w);
            }
        }
        out
    }

    /// Each Mac's jobs' start at each step now, from the history's jobs `events` and the costs kept
    /// (crate::paces::Paces::with_starts, task #927); each Mac's time as `phase_sharer` last read
    /// their speeds.
    pub fn set_starts(&self, events: &[history::Event], now: u64) {
        let mut s = self.shared.lock().unwrap();
        let p = s.sched.paces.clone().with_starts(s.the_plan, events, &s.sched.costs, now);
        s.sched.set_paces(p);
    }

    /// What the measures are read by (crate::needs::Inputs: each Mac's speed, `set_starts` and
    /// `phase_sharer`; the jobs' records; the pool's tuning), for a Book of the costs outside the
    /// scheduler (`Book::pool`).
    pub fn needs_inputs(&self) -> (crate::paces::Paces, crate::needs::Records, jobrt::needs::Tuning) {
        let s = self.shared.lock().unwrap();
        (s.sched.paces.clone(), s.sched.records.clone(), s.sched.tuning)
    }

    /// Placement by how crucial a job is on (`Some`: the forecast's slack; its draws weigh the paces,
    /// `Sched::set_paces`) or
    /// off (docs/pool.md §7.2; crate::agent::placement). Its draws' windows
    /// run from when it was first turned on.
    pub fn set_placement(&self, p: Option<crate::agent::placement::Placement>) {
        let mut s = self.shared.lock().unwrap();
        let now = s.now();
        s.placement = match (p, s.placement.take()) {
            (Some(p), Some((_, since))) => Some((p, since)),
            (Some(p), None) => Some((p, now)),
            (None, _) => None,
        };
    }

    /// A resumable job offered to worker `worker` alone (crate::agent::resume: its Mac holds the
    /// job's progress), or none: granted whole, its targets as `o` has them, to that worker only,
    /// while no lease holds them.
    pub fn offer_resume(&self, to: Option<(String, Offer)>) {
        let mut s = self.shared.lock().unwrap();
        let plan = s.plan;
        s.resume = to.and_then(|(w, o)| Some((w, s.leases.unoffered(plan, &o)?)));
    }

    /// `offer` with z6 tiles alone (target, key, extract bytes).
    pub fn offer_units(&self, pass: &str, units: Vec<(String, String, u64)>) {
        self.offer(pass, vec![Offer { step: "unit".into(), targets: units, job: None, args: Vec::new() }]);
    }

    /// The build paused (how, by whom), or going on, as asked at `at` (unix seconds; an ask older
    /// than the last change is passed over): no work given and no lease lapsing meanwhile, and
    /// workers told. Kept on disk.
    pub fn set_pause(&self, pause: Option<jobrt::control::Pause>, at: u64) {
        set_pause(&mut self.shared.lock().unwrap(), pause, at);
    }

    /// The build in a line as its agent says it on `host` (crate::agent::Status::build_said), and
    /// its flags (crate::agent::flags), for the members' menu bars (docs/macs.md, The menu bar): in each
    /// beat's answer from now.
    pub fn set_said(&self, host: &str, said: crate::agent::Verdict, flags: Vec<crate::agent::flags::Flag>) {
        self.shared.lock().unwrap().said = Some((host.to_string(), said, flags));
    }

    /// The build's pause, while it's paused.
    pub fn pause(&self) -> Option<jobrt::control::Pause> {
        self.shared.lock().unwrap().paused.clone()
    }

    /// The targets of `step` held now, by anyone.
    pub fn held(&self, step: &str) -> BTreeSet<String> {
        let s = self.shared.lock().unwrap();
        s.leases.held(step, s.now())
    }

    /// The owner's cancel (`scenic job cancel`, jobrt::control::Cancel), from this Mac's agent:
    /// every live job lease holding its target (of its step, when it names one) told to stop and
    /// give its work back (`cancel_of`, a member's beat), and with `rerun_after_update` the target
    /// held until this coordinator runs a newer app (`hold_for_update`). The leases told: (lease,
    /// worker, what).
    pub fn cancel(&self, c: &jobrt::control::Cancel) -> Vec<(u64, String, String)> {
        cancel_in(&mut self.shared.lock().unwrap(), c)
    }

    /// The owner's cancel of lease `id`, while it stands (`cancel`).
    pub fn cancel_of(&self, id: u64) -> Option<jobrt::control::Cancel> {
        let s = self.shared.lock().unwrap();
        s.leases.cancel_ask(id).cloned()
    }

    /// `target` of `step` held until this coordinator runs a newer app (lease::Hold): a job of it
    /// that held no lease here, cancelled to rerun after the update.
    pub fn hold_for_update(&self, step: &str, target: &str, by: &str) -> lease::Hold {
        let mut s = self.shared.lock().unwrap();
        let h = s.leases.hold_for_update(step, target, by, unix_now());
        s.save_leases();
        h
    }

    /// The targets held until a newer app (lease::Hold), for the status.
    pub fn holds(&self) -> Vec<lease::Hold> {
        self.shared.lock().unwrap().leases.holds()
    }

    /// Whether a cold start of `step` (none of its targets measured) is under way on another worker
    /// (a lease of it held by one): this Mac then starts none of its own, as none is granted to
    /// another meanwhile (`pick_every`), so one cold start of a step runs in the pool at a time.
    pub fn cold_under_way(&self, step: &str) -> bool {
        self.shared.lock().unwrap().measured(step, "").is_none() && !self.held_by_others(step).is_empty()
    }

    /// The targets of `step` leases of other workers than this Mac hold (its own jobs' aside).
    pub fn held_by_others(&self, step: &str) -> BTreeSet<String> {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        s.leases
            .all(now)
            .iter()
            .filter(|l| l.worker != self.me && matches!(&l.work, Work::Job { step: st, .. } if st == step))
            .flat_map(|l| l.targets().iter().map(|t| t.0.clone()))
            .collect()
    }

    /// The leases' generation, this Mac's own jobs' left out (`Leases::generation`).
    pub fn lease_gen(&self) -> u64 {
        self.shared.lock().unwrap().leases.generation(&self.me)
    }

    /// Leases past their deadline dropped (their workers went quiet): a task's offered again.
    pub fn expire(&self) -> Vec<Lease> {
        let mut s = self.shared.lock().unwrap();
        // (None while the build is paused: every lease held, a paused or asleep worker's work not
        // given to another.)
        let now = s.now();
        // (A member heard holds its jobs' leases until its word, or 12 h unheard: `held`.)
        held::refresh(&mut s);
        if s.paused.is_some() {
            s.leases.hold_all(now);
            return Vec::new();
        }
        let gone = s.leases.expire(now);
        for l in &gone {
            let (step, targets) = match &l.work {
                Work::Job { step, targets } => (Some(step.clone()), targets.iter().map(|t| t.0.clone()).collect()),
                Work::Task { id } => (Some(s.tasks.kind_of(*id)), Vec::new()),
            };
            if let Work::Task { .. } = l.work {
                s.tasks.lapsed(l.id);
            }
            s.history.add(history::Event {
                worker: Some(l.worker.clone()),
                job: Some(l.job()),
                step,
                targets,
                note: lapse_why(l),
                ..history::Event::new("lapse")
            });
        }
        if gone.iter().any(|l| matches!(l.work, Work::Job { .. })) {
            s.save_leases();
        }
        // (Failures past their longest wait forgotten: the backoff's ceiling.)
        let most = s.fail_hold.ceiling();
        s.failed.retain(|_, (at, _)| now.saturating_duration_since(*at) < most);
        gone
    }

    /// Ends every task job `owner` offered (it ended), and their leases.
    pub fn close_tasks(&self, owner: u32) {
        let mut s = self.shared.lock().unwrap();
        for l in s.tasks.close_owner(owner) {
            s.leases.cancel(l);
        }
    }

    /// A job's timings (jobrt::timings), kept with the build's (`timings.jsonl`).
    pub fn add_timings(&self, rec: &jobrt::timings::RunRec) {
        keep_timings(&self.shared, rec);
    }

    /// The jobs' spans' store (the lead's: jobspans), for this Mac's own jobs' (crate::agent::spans).
    pub fn jobspans(&self) -> Option<Arc<jobspans::Store>> {
        self.shared.lock().unwrap().jobspans.clone()
    }

    /// What this Mac's job's z6 tiles cost (measured here).
    pub fn add_costs(&self, costs: &[(String, Cost)]) {
        self.add_costs_by(costs, &self.me.clone());
    }

    /// `add_costs`, measured by `worker` (one of this Mac's slots: crate::agent::slot_worker).
    pub fn add_costs_by(&self, costs: &[(String, Cost)], worker: &str) {
        if costs.is_empty() {
            return;
        }
        let mut s = self.shared.lock().unwrap();
        s.add_costs(costs.iter().cloned(), worker);
        s.save_costs();
    }

    /// What this Mac's job saw its targets hold at least (crate::agent::memguard: cost key, floor).
    pub fn add_floors(&self, floors: &[(String, Floor)]) {
        let mut s = self.shared.lock().unwrap();
        if s.add_floors(floors) {
            s.save_costs();
        }
    }

    /// The floor of `target` of `step` that may hold it off a Mac (`sched::Sched::holding_floor`):
    /// its floor of the way its step runs now; else, while it is a cold start, its floor of
    /// another way learned alone that a Mac running its step could hold (`Sched::cold_floor`).
    pub fn holding_floor(&self, step: &str, target: &str) -> Option<Floor> {
        self.shared.lock().unwrap().holding_floor(step, target)
    }

    /// The floors kept, after clearing those of `step` (all, with no step), or of its `target`
    /// (`scenic pool floors --clear`), when `clear`.
    pub fn floors(&self, clear: bool, step: Option<&str>, target: Option<&str>) -> BTreeMap<String, Floor> {
        floors_cleared(&mut self.shared.lock().unwrap(), clear, step, target)
    }

    /// What this Mac's job saw its targets take on the disk at least (cost key, MB).
    pub fn add_disks(&self, disks: &[(String, u64)]) {
        let mut s = self.shared.lock().unwrap();
        if s.add_disks(disks) {
            s.save_costs();
        }
    }

    /// The disk floors kept (cost key → MB).
    pub fn disks(&self) -> BTreeMap<String, u64> {
        self.shared.lock().unwrap().disks.clone()
    }

    /// What a job's target is measured to take (docs/pool.md §7.7): its memory (MB: its run's
    /// measure the way its step runs now, or its floor, the larger) and disk (MB: its disk floor),
    /// each its own when a run of it said, else the largest of its step's other targets' (a prior
    /// learned, not kept by hand: what's offered or guessed counts for nothing); None for a cold
    /// start, a target of a step none of whose targets has been measured.
    pub fn measured(&self, step: &str, target: &str) -> Option<Measured> {
        self.shared.lock().unwrap().measured(step, target)
    }

    /// What a job of `step` over `targets` is measured to take (docs/pool.md §7.7): the most of
    /// their memory, and on the disk the larger of their disks together (`needs::batch_disk`: summed,
    /// a batch's cache writes adding up; a halo step's the most of them, one cache shared) and the
    /// most a job of the step took over its run (`job_disks`); None when any is a cold start.
    pub fn measured_batch(&self, step: &str, targets: &[String]) -> Option<Measured> {
        let each: Vec<Measured> = targets.iter().map(|t| self.measured(step, t)).collect::<Option<_>>()?;
        let job = self.job_disk(step);
        Some(Measured {
            mem_mb: each.iter().map(|m| m.mem_mb).max().unwrap_or(0),
            disk_mb: crate::needs::batch_disk(step, each.iter().map(|m| m.disk_mb)).max(job),
            own: each.iter().all(|m| m.own),
        })
    }

    /// The disk a job of `step` takes at least, whatever its targets (MB; `Shared::job_floor`: its
    /// last jobs' 90th percentile, 0 for a step reading a shared cache).
    pub fn job_disk(&self, step: &str) -> u64 {
        self.shared.lock().unwrap().job_floor(step)
    }

    /// What filling shared cache `cache` on a Mac takes (MB, `Shared::fills`).
    pub fn fill_mb(&self, cache: &str) -> u64 {
        self.shared.lock().unwrap().fill_mb(cache)
    }

    /// What a job of `step` over `targets` took on the disk over its run (MB): its step's last
    /// runs, and its shared cache's fill when it filled it (`Shared::note_fill`).
    pub fn add_job_run(&self, step: &str, targets: &[String], mb: u64) {
        let mut s = self.shared.lock().unwrap();
        if s.add_job_disk(step, mb) | s.note_fill(step, targets, mb) {
            s.save_costs();
        }
    }

    /// What this Mac's job of `step` took on the disk over its run (MB).
    pub fn add_job_disk(&self, step: &str, mb: u64) {
        let mut s = self.shared.lock().unwrap();
        if s.add_job_disk(step, mb) {
            s.save_costs();
        }
    }

    /// The most any worker around says its Mac's jobs could hold (`ask_limit`: its memory less its
    /// floor; an agent asking in the last ten minutes), when any says one.
    pub fn largest_limit(&self) -> Option<u64> {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        s.workers
            .values()
            .filter(|w| now.duration_since(w.seen) < Duration::from_secs(600))
            .filter_map(|w| w.ask.as_ref().and_then(ask_limit))
            .max()
    }

    /// `e`, this Mac's job's "end" event, with what its run under lease `id` measured to now
    /// (`Lease::noted`: its longest still stretch, its rates, its longest wait for progress); as it
    /// is when `id` isn't a lease held.
    pub fn noted(&self, id: u64, e: history::Event) -> history::Event {
        let mut s = self.shared.lock().unwrap();
        let now = s.now();
        let e = match s.leases.of(id) {
            Some(l) => l.noted(e, now),
            None => e,
        };
        // (And the times left its beats said, held to its end: `history::Event::left`.)
        history::Event { left: s.leases.take_left(id, now), ..e }
    }

    /// Notes what happened (`history`): this Mac's jobs started and ended, catalogues, its conditions; its number.
    pub fn note(&self, e: history::Event) -> u64 {
        self.shared.lock().unwrap().note(e)
    }

    /// What the forecast reads (crate::agent::forecast): what each target cost, the jobs leased now
    /// (worker, step, targets), the history kept (shared, not copied: history::History::all), and
    /// the memory each worker spares (MB).
    pub fn for_forecast(
        &self,
    ) -> (BTreeMap<String, Cost>, Vec<(String, String, Vec<String>, u64, bool)>, history::Events, BTreeMap<String, u64>)
    {
        let mut s = self.shared.lock().unwrap();
        let now = s.now();
        // (Each with how long its job has run (`Lease::ran`); its worker the slot running it when
        // said (`Lease::slot`, crate::agent::slot_worker; then true), else its Mac.)
        let leased = s
            .leases
            .all(now)
            .iter()
            .filter_map(|l| match &l.work {
                Work::Job { step, targets } => Some((
                    l.slot.map_or_else(|| l.worker.clone(), |k| crate::agent::slot_worker(&l.worker, k as usize)),
                    step.clone(),
                    targets.iter().map(|t| t.0.clone()).collect(),
                    l.ran(now).as_secs(),
                    l.slot.is_some(),
                )),
                Work::Task { .. } => None,
            })
            .collect();
        let mem = s.workers.iter().map(|(n, w)| (n.clone(), w.mem_mb)).collect();
        (s.costs.clone(), leased, s.history.all(), mem)
    }

    /// The work done whose record the plan hasn't read yet (`sched::Sched::done`: (step, target) → the
    /// key it was done under), for the forecast, which counts none of it as work to come at that
    /// key (crate::agent::forecast::unread).
    pub fn done_unread(&self) -> BTreeMap<(String, String), String> {
        self.shared.lock().unwrap().done.clone()
    }

    /// For GC's queue (crate::agent::gcqueue, docs/storage.md, GC): when the oldest live lease
    /// was granted (None: none live), and the newest lease granted so far (every one before it has a
    /// smaller id).
    pub fn lease_bounds(&self) -> (Option<u64>, jobrt::jobid::JobId) {
        let s = self.shared.lock().unwrap();
        let oldest = s.leases.all(s.now()).iter().map(|l| l.granted_at).min();
        (oldest, newest_lease(&s))
    }

    /// The targets of `steps` leased now, every Mac's.
    pub fn leased_targets(&self, steps: &[&str]) -> Vec<(String, String)> {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        let mut out = Vec::new();
        for l in s.leases.all(now) {
            if let Work::Job { step, targets } = &l.work {
                if steps.contains(&step.as_str()) {
                    out.extend(targets.iter().map(|(t, _)| (step.clone(), t.clone())));
                }
            }
        }
        out
    }

    /// The targets of `step` leased now, every Mac's, each with its key (pool::records::Keys::record).
    pub fn leased_keyed(&self, step: &str) -> Vec<(String, String)> {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        let mut out = Vec::new();
        for l in s.leases.all(now) {
            if let Work::Job { step: st, targets } = &l.work {
                if st == step {
                    out.extend(targets.iter().cloned());
                }
            }
        }
        out
    }

    /// The plan's work offered and free to take now (crate::agent::flags::Open), by step in plan
    /// order: its targets no lease holds and none done meanwhile (`pick_every`'s own rules, before
    /// any worker's measures or backoff), the lead's own planned jobs marked `own`.
    pub fn open_work(&self) -> Vec<crate::agent::flags::Open> {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        let mut out: Vec<crate::agent::flags::Open> = Vec::new();
        for o in &s.offers {
            let held = s.leases.held(&o.step, now);
            let free = o
                .targets
                .iter()
                .filter(|t| !held.contains(&t.0) && s.done.get(&(o.step.clone(), t.0.clone())) != Some(&t.1))
                .count();
            let own = o.job.is_some();
            match out.iter_mut().find(|x| x.step == o.step && x.own == own) {
                Some(x) => x.targets += free,
                None if free > 0 => out.push(crate::agent::flags::Open { step: o.step.clone(), targets: free, own }),
                None => {}
            }
        }
        out
    }

    /// Every job leased now (crate::agent::flags::Run): its worker, step, targets (and those its
    /// worker's last beat said ended), threads, and how long its work has not moved by its
    /// worker's beats (`Lease::still`; None before its first beat), the target and phase it is in
    /// as its last beat said (`Lease::live`), with the usual it is held to (`Usual`): its step's
    /// usual stillness (history::History::still_p90s); a step none of whose jobs measured it yet
    /// (its first runs, every step as the stillness was first recorded), its target's time at most
    /// as measured (`Sched::target_most`, the target under way's, else its first's and its start);
    /// a step never run the way it runs now, the longest usual stillness of any step. And its pace
    /// (`Pace`, None while its step has no usual: history::Paces::usual): its rate over the last
    /// `factor` times its step's usual longest wait for progress, in the unit of its part under
    /// way, with its step's usual rate in it, both from its step's runs that had no more threads
    /// than its part under way has had at its fewest.
    pub fn runs(&self, factor: f64) -> Vec<crate::agent::flags::Run> {
        use crate::agent::flags::{Pace, Still, Usual};
        let s = self.shared.lock().unwrap();
        let now = s.now();
        let usual = s.history.still_p90s();
        let paces = s.history.paces();
        let longest = usual.values().max().copied();
        s.leases
            .live(now)
            .filter_map(|l| {
                let Work::Job { step, targets } = &l.work else { return None };
                let live = l.live.as_ref();
                let on = live.and_then(|v| v.target.as_deref()).map(|k| CostKey::parse(k).target.to_string());
                let still = l.still().map(|d| {
                    let of_target = || {
                        let start = on.is_none().then(|| s.paces.start(&l.worker, step).round() as u64);
                        let first = targets.first().map_or("", |t| t.0.as_str());
                        let t = on.as_deref().unwrap_or(first);
                        s.target_most(step, t, &l.worker, l.threads).map(|x| x + start.unwrap_or(0))
                    };
                    let usual = match usual.get(step) {
                        Some(&u) => Some((u, Usual::Step)),
                        None => of_target().map(|u| (u, Usual::Target)).or(longest.map(|u| (u, Usual::Pool))),
                    };
                    Still {
                        secs: d.as_secs(),
                        usual,
                        target: on.clone().unwrap_or_default(),
                        phase: live.and_then(|v| v.phase.clone()),
                    }
                });
                // (Held to its step's runs of no more threads than its part under way has had.)
                let pace = l.pace.threads_least().and_then(|threads| {
                    let (gap, rates) = paces.usual(step, threads);
                    let window = Duration::from_secs_f64(gap? as f64 * factor);
                    let (unit, rate) = l.pace.lately(window)?;
                    let usual = *rates.get(unit)?;
                    Some(Pace { unit: unit.to_string(), rate, usual, window_s: window.as_secs(), threads })
                });
                Some(crate::agent::flags::Run {
                    worker: l.worker.clone(),
                    lease: l.id,
                    step: step.clone(),
                    targets: targets.len(),
                    done: live.filter(|v| v.targets > 0).map(|v| v.targets_done),
                    threads: l.threads,
                    still,
                    pace,
                })
            })
            .collect()
    }

    /// The pool's overdue factor as the lead keeps it (crate::agent::flags; its default while
    /// unset), and whether it was set.
    pub fn overdue(&self) -> (f64, bool) {
        self.shared.lock().unwrap().asks.settings.overdue()
    }

    /// The targets of `step` leased now, by worker (a job's, every Mac's: the lead's own are by
    /// grant too).
    pub fn leased_of(&self, step: &str) -> BTreeMap<String, usize> {
        let s = self.shared.lock().unwrap();
        let now = s.now();
        let mut out: BTreeMap<String, usize> = BTreeMap::new();
        for l in s.leases.all(now) {
            if let Work::Job { step: st, targets } = &l.work {
                if st == step {
                    *out.entry(l.worker.clone()).or_default() += targets.len();
                }
            }
        }
        out
    }

    /// Whether a worker around (not found wrong) takes tails, spares what one takes typically (any,
    /// before one was offered) and is measured faster than this Mac at them (task::beats): this
    /// Mac's `unit` jobs then give it a moment to take theirs (::offload::LEASE_WAIT), the
    /// forecast's z6 tiles that much longer.
    pub fn tail_takers(&self) -> bool {
        let s = self.shared.lock().unwrap();
        let mb = s.tasks.typical_mb("tail").unwrap_or(0);
        let now = s.now();
        s.workers.iter().any(|(n, w)| {
            now.saturating_duration_since(w.seen) < AROUND
                && w.can.iter().any(|c| c == "tail")
                && w.mem_mb >= mb
                && s.tasks.pace(n, "tail").is_some_and(task::beats)
        })
    }

    /// The pool's member this coordinator answers as (`Shared::pool_member`); None while its Mac
    /// has lost the NAS: its answers then say no epoch (a member's reach counts no answer of it).
    pub fn set_member(&self, member: Option<&str>) {
        self.shared.lock().unwrap().pool_member = member.map(str::to_string);
    }

    /// Where the members' beats go (`Shared::beats`).
    pub fn set_beats(&self, beats: Option<std::sync::Arc<beats::Beats>>) {
        let mut s = self.shared.lock().unwrap();
        // (It serves the asks: its own agent's go to it in process.)
        if let Some(b) = &beats {
            b.set_lead_asks();
        }
        s.beats = beats;
        load_beats(&s);
    }

    /// Where the members' messages to its member go (`Shared::inbox`): kept in its store from
    /// when it has one (`inbox::Inbox::attach`).
    pub fn set_inbox(&self, inbox: Option<std::sync::Arc<inbox::Inbox>>) {
        let mut s = self.shared.lock().unwrap();
        if let (Some(i), Some(st)) = (inbox.as_ref(), s.keep.store()) {
            i.attach(st);
        }
        s.inbox = inbox;
    }

    /// Where the members' hand-offs go (`Shared::handoffs`): kept in its store from when it has one.
    pub fn set_handoffs(&self, h: Option<std::sync::Arc<handoffs::Handoffs>>) {
        let mut s = self.shared.lock().unwrap();
        if let (Some(h), Some(st)) = (h.as_ref(), s.keep.store()) {
            h.attach(st);
        }
        s.handoffs = h;
    }

    /// Takes the owner's ask `a` (its own agent's, in process: crate::coord::asks), as
    /// `/pool/hold` and `/pool/settings` take a member's; on its disk before it returns. Refused as
    /// it is (`asks::Refused`: asking again gets the same), or not now (no store yet, its disk
    /// slow: any other error).
    pub fn take_ask(&self, a: &asks::Ask) -> Result<()> {
        let keep = {
            let mut s = self.shared.lock().unwrap();
            anyhow::ensure!(s.keep.store().is_some(), NO_STORE);
            take_ask(&mut s, a).map_err(|e| asks::Refused(format!("{e:#}")))?;
            s.keep.clone()
        };
        anyhow::ensure!(keep.durable(keep.last()), "the lead's disk didn't take the change in time");
        Ok(())
    }

    /// A batch of the Wikimedia budget's `class` for its own agent's proxy, in process
    /// (crate::coord::budgets::InProcess), as `/pool/budget/take` gives a member's.
    pub fn budget_take(&self, class: jobrt::budget::Class) -> Result<jobrt::budget::Given> {
        budgets::take(&mut self.shared.lock().unwrap(), class)
    }

    /// The budget held `secs` (a 429 its own agent's proxy was told), as `/pool/budget/hold`.
    pub fn budget_hold(&self, secs: u64) -> Result<u64> {
        budgets::hold(&mut self.shared.lock().unwrap(), secs)
    }

    /// NAS writer's lease `name` asked of it in process, as `/pool/lease/<name>`: on its disk before
    /// it returns.
    pub fn writer_lease(
        &self,
        name: &str,
        op: jobrt::budget::LeaseOp,
        by: &str,
        token: &str,
    ) -> Result<jobrt::budget::LeaseSaid> {
        let (said, keep) = {
            let mut s = self.shared.lock().unwrap();
            (budgets::lease(&mut s, name, op, by, token)?, s.keep.clone())
        };
        anyhow::ensure!(keep.durable(keep.last()), "the lead's disk didn't take the change in time");
        Ok(said)
    }

    /// Its own agent's resume progress (crate::agent::resume), as a member's beat carries its: the
    /// owner's releases of it.
    pub fn progress_heard(&self, p: crate::agent::resume::Progress) -> Vec<(String, u64)> {
        budgets::heard(&mut self.shared.lock().unwrap(), p)
    }

    /// The owner's release of `member`'s progress of `job`, as `/pool/progress/release`.
    pub fn release_progress(&self, member: &str, job: &str) -> Result<String> {
        budgets::release(&mut self.shared.lock().unwrap(), member, job)
    }

    /// The members' resume progress as it keeps it (its own among them), with the owner's releases.
    pub fn progress(&self) -> Vec<budgets::Kept> {
        self.shared.lock().unwrap().small.progress.values().cloned().collect()
    }

    /// Member `member`'s hold as it keeps it.
    pub fn hold_of(&self, member: &str) -> Option<jobrt::control::HoldState> {
        self.shared.lock().unwrap().asks.holds.get(member).cloned()
    }

    /// The settings as it keeps them.
    pub fn pool_settings(&self) -> asks::Settings {
        self.shared.lock().unwrap().asks.settings.clone()
    }

    /// The epoch the leases it grants now are in (docs/pool.md §7.5, docs/coordination.md §4.3; 0:
    /// the pool off): its agent's driver's take-up's (crate::agent::membership::took_up).
    pub fn set_epoch(&self, epoch: u64) {
        self.shared.lock().unwrap().leases.epoch = epoch;
    }

    /// Its store's epoch (crate::pool::store, bumped as it opens): what its agent's driver leads
    /// (crate::pool::driver::Io::epoch). An error with no store open (not the lead's coordinator,
    /// or not yet).
    pub fn store_epoch(&self) -> Result<u64> {
        let keep = self.shared.lock().unwrap().keep.clone();
        Ok(keep.store().ok_or_else(|| anyhow::anyhow!("no store open"))?.epoch())
    }

    /// The epoch its agent's driver leads in and its member now (None: it leads none), for the
    /// beats' answers (`Shared::led`).
    pub fn set_led(&self, led: Option<(u64, crate::pool::Member)>) {
        self.shared.lock().unwrap().led = led;
    }

    /// The records' brief served from now on (`/pool/brief`, crate::coord::brief): `records`, as
    /// its agent's driver saved them whole (on its disk and the NAS's one path), gzipped here, on
    /// the caller's thread; the same (epoch, seq) as the one served, nothing done. None: none (no
    /// longer leading).
    pub fn set_brief(&self, records: Option<&crate::pool::records::Records>) {
        let Some(r) = records else {
            self.shared.lock().unwrap().brief = None;
            return;
        };
        if self.brief_mark() == Some((r.epoch, r.seq)) {
            return;
        }
        match brief::Served::of(r) {
            Ok(b) => self.shared.lock().unwrap().brief = Some(Arc::new(b)),
            Err(e) => eprintln!("coordinator: the records' brief of epoch {} seq {}: {e:#}", r.epoch, r.seq),
        }
    }

    /// The newest complete OSM pass the merged records name (`newest_pass_of`).
    pub fn newest_pass(&self) -> Option<String> {
        newest_pass_of(&self.shared.lock().unwrap())
    }

    /// The (epoch, seq) of the brief it serves.
    pub fn brief_mark(&self) -> Option<(u64, u64)> {
        self.shared.lock().unwrap().brief.as_ref().map(|b| b.held.mark)
    }

    /// The brief it serves, as its own agent reads it (crate::agent::brief): in process, no copy.
    pub fn brief(&self) -> Option<brief::Held> {
        self.shared.lock().unwrap().brief.as_ref().map(|b| b.held.clone())
    }

    /// Lease `id`'s job run's id (crate::coord::lease::Lease::job), while it's held.
    pub fn job_of(&self, id: u64) -> Option<jobrt::jobid::JobId> {
        self.shared.lock().unwrap().leases.job_of(id)
    }

    /// Ends the leases of `workers` (this Mac's own, whose jobs ended with the process before);
    /// those ended.
    pub fn drop_workers(&self, workers: &[String], keep: &[u64]) -> Vec<Lease> {
        let mut s = self.shared.lock().unwrap();
        let gone = s.leases.drop_where(|l| workers.contains(&l.worker) && !keep.contains(&l.id));
        if !gone.is_empty() {
            s.save_leases();
        }
        gone
    }

    /// The pool's lead granting nothing now, and why (its view not fresh, no longer leading); None:
    /// granting again.
    pub fn set_moving(&self, why: Option<String>) {
        self.set_moving_as_of(why, wall_now());
    }

    /// `set_moving` as of `as_of` (this Mac's wall clock, unix s): when the pool's step that decided
    /// it ran, not when it's told (whatever ran between, a write on a hung share, doesn't stretch
    /// the time it grants for: `UNTOLD_S` from the step's checks).
    pub fn set_moving_as_of(&self, why: Option<String>, as_of: u64) {
        let mut s = self.shared.lock().unwrap();
        s.moving = why;
        s.told = Some(as_of.min(s.wall_s()));
    }

    /// The build page's regions as this Mac's agent made them (`Shared::regions`).
    pub fn set_regions(&self, v: Arc<serde_json::Value>) {
        self.shared.lock().unwrap().regions = Some(v);
    }

    /// Each region's targets built by step as this Mac's agent counted them (`Shared::region_steps`).
    pub fn set_region_steps(&self, v: Arc<serde_json::Value>) {
        self.shared.lock().unwrap().region_steps = Some(v);
    }

    /// Whether a page asked for the regions' steps within `REGION_STEPS_ASKING`.
    pub fn region_steps_asked(&self) -> bool {
        self.shared.lock().unwrap().region_steps_asked.is_some_and(|t| t.elapsed() < REGION_STEPS_ASKING)
    }

    /// A forecast its agent took in (crate::agent::plan's `take_forecast`), handed over whole under
    /// one lock: each Mac's tiles to come in it (`Shared::tocome`, the last kept as the one before),
    /// its dependencies as the waits the history's starts and leases name from now on
    /// (`history::Event::after`; none: no history's numbering made them), and the forecast itself
    /// for the page (`PageFiles::forecast`, the status's own). No page reads a forecast whose tiles
    /// and waits aren't in yet.
    pub fn hand_forecast(
        &self,
        f: Arc<crate::agent::forecast::Forecast>,
        tocome: Arc<crate::agent::forecast::ToCome>,
        waits: Option<history::Waits>,
    ) {
        let keep = {
            let mut s = self.shared.lock().unwrap();
            s.tocome_before = s.tocome.replace(tocome);
            s.page.forecast = Some(f);
            waits.and_then(|w| s.history.set_waits(w))
        };
        // (The waits kept beside the history's file when due, off the lock (the caller's thread,
        // the planner's: compacted, serialized and written whole, far longer than the lock may be
        // held), then told back.)
        if let Some(k) = keep {
            let ok = k.write();
            self.shared.lock().unwrap().history.waits_kept(ok.then_some(k.at));
        }
    }

    /// The history's waits as now, as a forecast's would hand them, their keeping due at once (the
    /// frozen harness's measure of `hand_forecast` with real waits).
    #[cfg(test)]
    pub fn waits_for_test(&self) -> history::Waits {
        self.shared.lock().unwrap().history.waits_due_for_test()
    }

    /// The forecast's dependencies as the history's waits (history::WaitsBasis::next), worked out
    /// off the lock (a forecast's tens of thousands of items: tens of ms).
    pub fn waits_of(&self, g: history::Graph) -> history::Waits {
        let basis = self.shared.lock().unwrap().history.waits_basis();
        basis.next(g)
    }

    /// The app the newer readers' switch was recorded on (`Shared::min_app`; None: none recorded).
    pub fn set_min_app(&self, app: Option<String>) {
        self.shared.lock().unwrap().min_app = app;
    }

    /// A target's failures forgotten (a page's retry, crate::pool::driver::Act::Retry): every
    /// worker's, of its step (any step: None), and its hand-offs' refusals in a row; how many
    /// failures. In the history ("retry", its note who asked: `by`), so a lead's restart forgets
    /// them too (`seed_backoff`).
    pub fn clear_failed(&self, step: Option<&str>, target: &str, by: &str) -> usize {
        let mut s = self.shared.lock().unwrap();
        let before = s.failed.len();
        // (Its step's brakes too, every Mac's, and their failed jobs counted afresh.)
        let steps = retried_steps(s.failed.keys().map(|(_, k)| k), step, target);
        s.failed.retain(|(_, k), _| !retried(k, step, target) && !steps.iter().any(|st| *k == sched::brake_key(st)));
        for st in &steps {
            s.brakes.forget(st);
        }
        // (Its refusals in a row counted afresh: the next one alone holds nothing.)
        s.handoffs_refused.retain(|(st, t), _| !(t == target && step.is_none_or(|x| x == st)));
        s.history.add(history::Event {
            step: step.map(str::to_string),
            targets: vec![target.to_string()],
            note: by.to_string(),
            ..history::Event::new("retry")
        });
        before - s.failed.len()
    }

    /// The pages' asks to cancel or retry (`/api/act`), taken.
    pub fn take_page_acts(&self) -> Vec<crate::pool::driver::Act> {
        std::mem::take(&mut self.shared.lock().unwrap().page_acts)
    }

    /// Where the owner's settings lie (`Shared::settings`): this Mac's agent's folder `home`, the
    /// NAS's project folder `root`.
    pub fn set_settings(&self, home: &Path, root: Option<&store::nasfs::NasRoot>) {
        self.shared.lock().unwrap().settings = Some((home.to_path_buf(), root.cloned()));
    }

    /// The owner's asks to build targets again since the last call (`/api/redo`).
    pub fn take_redo_asks(&self) -> Vec<crate::agent::redo::Ask> {
        std::mem::take(&mut self.shared.lock().unwrap().redo_asks)
    }

    /// The build page's acceptances since the last call (`/api/inputs`).
    pub fn take_inputs_asks(&self) -> Vec<inputs::inputs::Ask> {
        std::mem::take(&mut self.shared.lock().unwrap().inputs_asks)
    }

    /// `/pool/view`'s answer to `ask`, taken here (the lead's own page: crate::agent::pageview).
    pub fn pool_view(&self, ask: &ViewAsk) -> serde_json::Value {
        let dir = self.shared.lock().unwrap().dir.clone();
        let status = status_beside(&dir, ask.status_at);
        pool_view(&self.shared.lock().unwrap(), status)
    }

    /// Its agent's forecast for its page let go (crate::agent::plan's `drop_forecast`): the plan's
    /// shape changed, or its forecast failed; the status's goes with it.
    pub fn drop_page_forecast(&self) {
        self.shared.lock().unwrap().page.forecast = None;
    }

    /// The forecast and the regions its agent handed it for its page, shared.
    pub fn page(&self) -> PageFiles {
        self.shared.lock().unwrap().page.clone()
    }

    /// The page's regions as its agent made them again, for its page (`page`).
    pub fn set_page_regions(&self, v: Arc<serde_json::Value>) {
        self.shared.lock().unwrap().page.regions = Some((unix_ms(), v));
    }

    /// The page's data served from `pv` (crate::agent::pageview) from here on.
    pub fn set_pageview(&self, pv: Arc<crate::agent::pageview::PageView>) {
        self.shared.lock().unwrap().pageview = Some(pv);
    }

    /// Whether it serves the page's data from a pageview.
    pub fn has_pageview(&self) -> bool {
        self.shared.lock().unwrap().pageview.is_some()
    }

    /// `/api/live` answered from `store` (crate::agent::live) from here on.
    pub fn set_live(&self, store: Arc<crate::agent::live::Store>) {
        self.shared.lock().unwrap().live = Some(store);
    }

    /// Whether it answers `/api/live`.
    pub fn has_live(&self) -> bool {
        self.shared.lock().unwrap().live.is_some()
    }

    /// `/api/catalogs` answered from `cv` (crate::agent::cataloguesview) from here on.
    pub fn set_catalogues(&self, cv: Arc<crate::agent::cataloguesview::CataloguesView>) {
        self.shared.lock().unwrap().catalogues = Some(cv);
    }

    /// `/map/changes` and `/map/snapshot` answered from `feed` (maproutes), and the `gc` job's
    /// asks (`/gc/chunk`, crate::agent::gc::Lead) of `gc`, from here on.
    pub fn set_maplog(&self, feed: Arc<store::map::feed::Feed>, gc: Arc<store::map::gc::GcQueue>) {
        let mut s = self.shared.lock().unwrap();
        (s.maplog, s.gc) = (Some(feed), Some(gc));
    }

    /// Whether it answers the map's routes.
    pub fn has_maplog(&self) -> bool {
        self.shared.lock().unwrap().maplog.is_some()
    }

    /// `/api/built` answered from `bv` (crate::agent::builtview) from here on.
    pub fn set_built(&self, bv: Arc<crate::agent::builtview::BuiltView>) {
        self.shared.lock().unwrap().built = Some(bv);
    }

    /// Whether it answers `/api/built`.
    pub fn has_built(&self) -> bool {
        self.shared.lock().unwrap().built.is_some()
    }

    /// Whether it answers `/api/catalogs`.
    pub fn has_catalogues(&self) -> bool {
        self.shared.lock().unwrap().catalogues.is_some()
    }

    /// Its state, the tests' look: the jobs' leases (each with its epoch and when it was granted),
    /// what each target cost, the workers' failures (when, by this Mac's wall clock), the pause.
    /// Taken under the lock.
    #[cfg(test)]
    pub fn pool_state(&self) -> PoolState {
        pool_state_of(&self.shared.lock().unwrap())
    }

    /// Opens its store (`kept`; none for a viewer): one found is its state, in place of what its start
    /// read from the files of an agent before the store; none, it's filled from those. Its leases
    /// come back unconfirmed (docs/coordination.md §4.4), this Mac's own ended with the agent before.
    fn open_store(&self) -> Result<()> {
        let mut s = self.shared.lock().unwrap();
        if s.viewer {
            return Ok(());
        }
        let dir = s.dir.join("store");
        let found = crate::pool::store::Store::exists(&dir);
        let store = crate::pool::store::Store::open(&dir, s.clock.clone())?;
        let loaded = kept::Loaded::of(&store.snapshot().docs);
        if found {
            let now = s.now();
            let unix = s.wall_s();
            s.leases.restore(&loaded.leases, now, unix)?;
            for l in s.leases.drop_where(|l| l.worker == self.me) {
                eprintln!("coordinator: {}'s lease ended with the agent before this one", l.what());
            }
            s.costs = loaded.costs.clone();
            s.floors = loaded.floors.clone();
            s.disks = loaded.disks.clone();
            s.job_disks = loaded.job_disks.clone();
            s.fills = loaded.fills.clone();
            s.needs_rev += 1;
            if let Some((p, at)) = loaded.pause.clone() {
                (s.paused, s.pause_at) = (p, at);
            }
        } else {
            eprintln!("coordinator: its store made at {}, from its files", dir.display());
        }
        let keep = s.keep.clone();
        keep.open(store, &loaded);
        s.save_leases();
        s.save_costs();
        keep.pause(s.paused.as_ref(), s.pause_at);
        held::refresh(&mut s);
        load_beats(&s);
        let docs = keep.store().map(|st| st.snapshot().docs).unwrap_or_default();
        s.asks = asks::Lead::of(&docs);
        s.take_settings();
        seed_backoff(&mut s, &self.me);
        s.small = budgets::Small::of(&docs);
        if let (Some(i), Some(st)) = (s.inbox.clone(), keep.store()) {
            i.attach(st);
        }
        Ok(())
    }

    /// A member's beat taken as `/pool/beat` takes it (`held::beat`).
    pub fn member_beat(&self, b: &held::Beat) -> held::Answer {
        held::beat(&mut self.shared.lock().unwrap(), b)
    }

    /// The members holding leases while away (`held::away`).
    pub fn away(&self) -> Vec<held::Away> {
        held::away(&self.shared.lock().unwrap())
    }

    /// The history's events after number `seq` (the pool's history per writer: docs/pool.md §7.5).
    pub fn history_since(&self, seq: u64) -> Vec<history::Event> {
        self.shared.lock().unwrap().history.since(seq, usize::MAX)
    }

    /// Every event the history keeps, shared rather than copied (history::History::all).
    pub fn history(&self) -> history::Events {
        self.shared.lock().unwrap().history.all()
    }

    /// `/api/history`'s answer: the events after number `since`, at most `max`, from memory (each
    /// without its `data`), or with `data` from its file on this Mac's disk (publishing's times on
    /// another Mac, crate::pubtimes: never the page's); its last number and its numbering
    /// (`history_epoch`).
    pub fn history_answer(&self, since: u64, max: usize, data: bool) -> serde_json::Value {
        history_answer(&self.shared, since, max, data)
    }

    /// Its port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The app's releases it keeps and serves as the lead (crate::coord::releases): its Mac's.
    pub fn set_releases(&self, dir: std::path::PathBuf) {
        self.shared.lock().unwrap().releases = Some(dir);
    }

    /// Tasks brokered by every member (docs/pool.md §8, crate::agent::brokering): the members in
    /// touch and their brokers, as its agent read their heartbeats, and so the origins whose pages
    /// may call it (CORS). None: the switch off, the coordinator as it was.
    pub fn set_brokers(&self, b: Option<brokers::Brokers>) {
        *self.cors.write().unwrap_or_else(|e| e.into_inner()) = b.as_ref().map(|b| b.origins.clone());
        self.shared.lock().unwrap().brokers = b;
    }

    /// The workers around now (asked within two minutes), for the heartbeat: (name, worker).
    pub fn workers(&self) -> Vec<(String, Worker)> {
        let s = self.shared.lock().unwrap();
        s.workers_around().map(|(n, w)| (n.clone(), w.clone())).collect()
    }
}

/// What a target is measured to take (`Coordinator::measured`): memory and disk (MB), and whether
/// its own run measured its memory (else its step's largest: a prior).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Measured {
    pub mem_mb: u64,
    pub disk_mb: u64,
    pub own: bool,
}

/// `Coordinator::pool_state`, of its state as locked.
#[cfg(test)]
fn pool_state_of(s: &Shared) -> PoolState {
    let (now, unix) = (s.now(), unix_now());
    let failed = s
        .failed
        .iter()
        .map(|((w, k), (at, n))| (w.clone(), k.clone(), unix.saturating_sub(now.duration_since(*at).as_secs()), *n))
        .collect();
    PoolState {
        leases: s.leases.snapshot(),
        costs: s.costs.clone(),
        floors: s.floors.clone(),
        disks: s.disks.clone(),
        job_disks: s.job_disks.keys().map(|k| (k.clone(), s.job_p90(k))).collect(),
        job_peaks: s.job_disks.clone(),
        fills: s.fills.clone(),
        failed,
        pause: s.paused.clone(),
        pause_at: s.pause_at,
    }
}

/// The coordinator's state, the tests' look (`Coordinator::pool_state`).
#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PoolState {
    pub leases: serde_json::Value,
    pub costs: BTreeMap<String, Cost>,
    /// The targets' floors (crate::agent::memguard: cost key → floor).
    pub floors: BTreeMap<String, Floor>,
    /// The targets' disk floors (cost key → MB).
    pub disks: BTreeMap<String, u64>,
    /// The 90th percentile of the disk each step's last jobs took (step → MB).
    pub job_disks: BTreeMap<String, u64>,
    /// The disk each step's last jobs took (step → MB, oldest first: `Shared::job_disks`).
    pub job_peaks: BTreeMap<String, Vec<u64>>,
    /// What filling each shared cache takes (cache → MB: `Shared::fills`).
    pub fills: BTreeMap<String, u64>,
    /// (worker, cost key, when it last failed: unix seconds, how many times).
    pub failed: Vec<(String, String, u64, u32)>,
    pub pause: Option<jobrt::control::Pause>,
    pub pause_at: u64,
}

/// The owner's cancel (jobrt::control::Cancel) taken up in `s`: `Coordinator::cancel`, and the
/// `/work/cancel` of a member's agent.
///
/// The target noted at the newest plan's number (the one running included, past the last offered,
/// and never below the time in ms) and left out of the offers standing (lease::Cancelled): a plan begun before the cancel
/// grants it to no one, its offers set before the cancel or after.
fn cancel_in(s: &mut Shared, c: &jobrt::control::Cancel) -> Vec<(u64, String, String)> {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    // (Past the last offered plan too: a plan numbered `plan + 1` because the clock stepped back
    // may have started before `plan_started` told of it.)
    let (plan, at) = (s.plan, (s.plan + 1).max(s.planning).max(ms));
    s.leases.note_cancel(&c.target, c.step.clone(), at);
    let offers = s.offers.iter().filter_map(|o| s.leases.unoffered(plan, o)).collect();
    s.set_offers(offers);
    s.resume = s.resume.take().and_then(|(w, o)| Some((w, s.leases.unoffered(plan, &o)?)));
    let now = s.now();
    let hits: Vec<Lease> = s
        .leases
        .all(now)
        .into_iter()
        .filter(|l| match &l.work {
            Work::Job { step, targets } => {
                c.step.as_ref().is_none_or(|x| x == step) && targets.iter().any(|t| t.0 == c.target)
            }
            Work::Task { .. } => false,
        })
        .collect();
    let mut told = Vec::new();
    for l in hits {
        let Work::Job { step, .. } = &l.work else { continue };
        if c.rerun_after_update {
            s.leases.hold_for_update(step, &c.target, &c.by, c.at);
        }
        s.leases.ask_cancel(l.id, c.clone());
        s.history.add(history::Event {
            worker: Some(l.worker.clone()),
            job: Some(l.job()),
            step: Some(step.clone()),
            targets: vec![c.target.clone()],
            note: c.said(),
            ..history::Event::new("cancel")
        });
        eprintln!("coordinator: {} cancelled on {} ({})", l.what(), l.worker, c.said());
        told.push((l.id, l.worker.clone(), l.what()));
    }
    s.save_leases();
    told
}

/// Whether an agent on app `theirs` may build for a coordinator on `ours`: only the same. A target's
/// key is the coordinator's code's, its result the worker's: on another app, older or newer, the
/// two may differ (a step changed with its key, or without it), and the result would be recorded
/// under a key that says it's current. No list of what changed: any other app waits. `ours` empty
/// (tests): any.
fn app_ok(theirs: Option<&str>, ours: &str) -> bool {
    ours.is_empty() || theirs == Some(ours)
}

/// Whether app `a` was published after app `b` (both published: `20261005-1508-84142d3`, its UTC
/// publish time first); false when either isn't.
fn app_newer(a: &str, b: &str) -> bool {
    // (By bytes: a version is a worker's to say, and slicing a string mid-character would panic with
    // the coordinator's lock held.)
    let published = |v: &[u8]| {
        v.len() > 14 && v[8] == b'-' && v[13] == b'-' && v[..8].iter().chain(&v[9..13]).all(u8::is_ascii_digit)
    };
    published(a.as_bytes()) && published(b.as_bytes()) && a.as_bytes()[..13] > b.as_bytes()[..13]
}

/// An app version (`20261005-1508-84142d3`: its UTC publish time, then its commit) in words: "5 Oct
/// 15:08 UTC"; as it is when it isn't one.
fn app_when(v: &str) -> String {
    let p: Vec<&str> = v.split('-').collect();
    let month = |m: &str| {
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
            .get(m.parse::<usize>().ok()?.checked_sub(1)?)
            .copied()
    };
    match p.as_slice() {
        [d, t, _] if d.len() == 8 && t.len() == 4 && d.bytes().chain(t.bytes()).all(|b| b.is_ascii_digit()) => {
            match month(&d[4..6]) {
                Some(m) => format!("{} {m} {}:{} UTC", d[6..8].trim_start_matches('0'), &t[..2], &t[2..]),
                None => v.to_string(),
            }
        }
        _ => v.to_string(),
    }
}

/// How often the pacing's state is saved while it doesn't change (s): so its time stays within the
/// restore's span (`nas_prober`).
const PACE_SAVE_S: u64 = 300;

/// The NAS budget's probes (jobrt::budget::nas), on a thread of their own while the coordinator
/// runs: while the NAS's project folder is known (`root`), each reading (the pool's
/// `nas-read-seconds`) the switch is read; on, the NAS
/// is probed every `EVERY_S` (in a folder of this process's, removed after) and the limits set to
/// the best of the last day's probes, within the pacing's window (nas::Pace), read each round from
/// every Mac's NAS answer time and the NAS's own disk load; off, the members' limits are let go,
/// the lead's own kept. A probe that fails leaves them.
/// The probes are kept in its store (`kept::PROBES`) and read once it's open (the day's best
/// outlive a restart), and so is the pacing's state (`kept::PACE`: taken up once the store is
/// open if younger than the pool's `nas-restore-minutes`, saved as it changes and every
/// `PACE_SAVE_S`).
fn nas_prober(
    shared: Arc<Mutex<Shared>>,
    root: Arc<Mutex<Option<store::nasfs::NasRoot>>>,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    me: String,
) {
    use jobrt::budget::nas;
    let run = move || {
        let mut probes = nas::Probes::default();
        // (The kept probes and pacing read: till then, read again each round and never saved over.)
        let mut loaded = false;
        let mut saved: Option<nas::State> = None;
        // (The disks read last round: their loss said once.)
        let mut read_disks = false;
        // (Its config file removed when this thread ends: the lead stood down or stopped.)
        let mut session: Option<jobrt::budget::snmp::Session> = None;
        let mut told_unusable: Option<&'static str> = None;
        let mut last: Option<std::time::Instant> = None;
        let mut cleaned = false;
        let mut mounted: Option<std::time::Instant> = None;
        let mut every = nas::READ_EVERY_S;
        while !stopped.load(std::sync::atomic::Ordering::Relaxed) {
            let r = root.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(r) = r {
                // (Once the NAS is known: this host's folders a crashed probe left.)
                if !cleaned {
                    cleaned = true;
                    let n = nas::clean_stale(&r, &me);
                    if n > 0 {
                        eprintln!("coordinator: removed {n} probe folders of this host's a stopped process left");
                    }
                }
                // (The kept probes, once the store is open: till then, none saved over them.)
                let keep = shared.lock().unwrap_or_else(|e| e.into_inner()).keep.clone();
                if !loaded && keep.store().is_some() {
                    loaded = true;
                    probes.merge(&keep.probes().unwrap_or_default(), unix_now());
                    let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                    let k = s.asks.settings.nas_pace();
                    if let Some(p) = keep.pace() {
                        if s.nas_pace.restore(&p, unix_now(), k.restore_s) {
                            eprintln!(
                                "coordinator: the NAS pacing taken up as kept: a window of {}",
                                s.nas_pace.window()
                            );
                        }
                        saved = Some(p);
                    }
                }
                // (Probed whatever the switch says: the lead's own jobs are always held to the
                // budget, `nas_own`; the members' only while it's on, `nas`.)
                // (The switch as the lead keeps it, crate::coord::asks; the NAS's file taken in by its
                // agent while an older app may still set it there.)
                let (sw, target, k) = {
                    let s = shared.lock().unwrap_or_else(|e| e.into_inner());
                    (s.asks.settings.nas_budget(), s.asks.settings.nas_target(), s.asks.settings.nas_pace())
                };
                every = k.read_s;
                let mut failed = None;
                if last.is_none_or(|t| t.elapsed() >= Duration::from_secs(nas::EVERY_S)) {
                    last = Some(std::time::Instant::now());
                    match nas::probe(&nas::probe_dir(&r, &me)) {
                        Ok(p) => {
                            eprintln!(
                                "coordinator: the NAS probed: {:.1} MB/s, {:.1} creates/s",
                                p.bytes_s / 1e6,
                                p.creates_s
                            );
                            probes.add(p);
                            // (Not before the kept ones are read: never over them.)
                            if loaded {
                                probes.merge(&keep.probes().unwrap_or_default(), unix_now());
                                if let Ok(v) = serde_json::to_value(&probes) {
                                    keep.put(kept::PROBES, v);
                                }
                            }
                            failed = Some(false);
                        }
                        Err(e) => {
                            eprintln!("coordinator: probing the NAS: {e}");
                            failed = Some(true);
                        }
                    }
                }
                // (The NAS's own disk load against the owner's target, read outside the
                // lock: up to snmp::TIMEOUT.)
                let keys = jobrt::budget::snmp::read_keys(&r);
                // (Keys that are there but unusable: said once, and again when that changes.)
                let unusable = match keys {
                    Err(jobrt::budget::snmp::NoKeys::Unusable(k)) => Some(k),
                    _ => None,
                };
                if unusable != told_unusable {
                    if let Some(k) = unusable {
                        eprintln!(
                                "coordinator: {k} has whitespace or '#', which net-snmp's conf can't carry: the NAS paced by its answers alone"
                            );
                    }
                    told_unusable = unusable;
                }
                if keys.as_ref().map_or(true, |k| !session.as_ref().is_some_and(|s| s.is_for(k))) {
                    session = keys.ok().and_then(|k| {
                        jobrt::budget::snmp::Session::new(k)
                            .inspect_err(|e| eprintln!("coordinator: no SNMP session: {e}"))
                            .ok()
                    });
                }
                // (The mount, read outside the lock: statfs can wait on the NAS.)
                let mount = if mounted.is_none_or(|t| t.elapsed() >= Duration::from_secs(MOUNT_EVERY_S)) {
                    mounted = Some(std::time::Instant::now());
                    // (The share's mount by its statfs: tests/nas_access.rs.)
                    Some(store::sys::mount_of(&r.unchecked_path()).ok().map(|(f, k, free)| NasMount::of(&f, &k, free)))
                } else {
                    None
                };
                let disks = match session.as_ref().map(|s| s.disk_busy()) {
                    Some(Ok(busy)) => Some(busy),
                    Some(Err(e)) => {
                        if !read_disks {
                            eprintln!("coordinator: the NAS's disk load not read ({e}): paced by its answers alone");
                        }
                        None
                    }
                    None => None,
                };
                read_disks = disks.is_some();
                let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                s.nas_own = probes.limits(sw.as_ref().and_then(|w| w.downloads));
                s.nas = sw.and_then(|w| probes.limits(w.downloads));
                s.pace_nas(&me, disks.as_deref(), nas::target_pct(target.as_ref()), &k);
                // (Kept as it changes, and every `PACE_SAVE_S`: a restart takes it up.)
                let t = unix_now();
                let st = s.nas_pace.state(t);
                let changed = saved.as_ref().is_none_or(|o| nas::State { at: o.at, ..st.clone() } != *o);
                if loaded && (changed || saved.as_ref().is_some_and(|o| o.at + PACE_SAVE_S <= t)) {
                    if let Ok(v) = serde_json::to_value(&st) {
                        keep.put(kept::PACE, v);
                        saved = Some(st);
                    }
                }
                s.nas_probes.clone_from(&probes.0);
                let caps = s.capacities(&me);
                let disks = disks.unwrap_or_default();
                // (The live store's NAS series, task #517: this reading's disks, the pool's
                // traffic, and the pacing.)
                if let Some(l) = &s.live {
                    let t = unix_now();
                    l.record_disks(t, &disks);
                    if let Some(tr) = pool_traffic(&caps) {
                        l.record_pool(t, &tr);
                    }
                    if let Some(c) = pool_calls(&caps) {
                        l.record_pool_calls(t, &c);
                    }
                    l.record_pace(t, &s.nas_pace);
                }
                s.nas_disks = disks;
                if let Some(m) = mount {
                    s.nas_mount = m;
                }
                match failed {
                    Some(true) => s.nas_failures = s.nas_failures.saturating_add(1),
                    Some(false) => s.nas_failures = 0,
                    None => {}
                }
            }
            for _ in 0..every.max(1) {
                if stopped.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name("nas-probe".into()).spawn(run) {
        eprintln!("coordinator: no NAS probes: {e}");
    }
}

/// How often the lead reads what its timings log gained (`phase_sharer`).
const SHARES_EVERY_S: u64 = 60;

/// Keeps `into`'s phase shares to each step's over its last runs in the timings log at `log`, its
/// times to each step's time by phase over the page's chart ranges, and its speeds to each Mac's
/// in the pool now (a worker's by its Mac, crate::paces::mac_of: this lead's, `me`, and those of
/// the workers heard from within `AROUND`, as `Coordinator::workers`), read on its own thread every
/// `SHARES_EVERY_S`
/// as it grows (jobrt::timings::LogTail: its size first, then only what was added; the ranges
/// summed again each time, as they move on), never under the pool's lock; till the coordinator
/// stops.
fn phase_sharer(
    log: PathBuf,
    into: Phases,
    shared: Arc<Mutex<Shared>>,
    me: String,
    stopped: Arc<std::sync::atomic::AtomicBool>,
) {
    let run = move || {
        let mut tail = jobrt::timings::LogTail::default();
        while !stopped.load(std::sync::atomic::Ordering::Relaxed) {
            if tail.read(&log) {
                *into.shares.lock().unwrap_or_else(|e| e.into_inner()) = tail.shares();
            }
            // (Each round, the pool's Macs as they are now: one leaving or joining moves the fit.)
            let pool: BTreeSet<String> = {
                let s = shared.lock().unwrap_or_else(|e| e.into_inner());
                s.workers_around()
                    .map(|(n, _)| crate::paces::mac_of(n).to_string())
                    .chain([crate::paces::mac_of(&me).to_string()])
                    .collect()
            };
            let speeds = tail.speeds(crate::paces::mac_of, |m| pool.contains(m));
            // (The model's inputs from the records: each Mac's time by the speeds, each job's facts.)
            {
                let paces = crate::paces::Paces::of(&speeds, &me);
                let records = tail.facts().clone();
                let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                let p = crate::paces::Paces { starts: s.sched.paces.starts.clone(), ..paces };
                s.sched.set_paces(p);
                // (A job's record come saying it resumed blocks: its step's stopped runs resume.)
                if s.sched.set_records(records) {
                    let events = s.history.all();
                    s.sched.set_stopped(&events);
                }
            }
            *into.speeds.lock().unwrap_or_else(|e| e.into_inner()) = Some(speeds);
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            *into.times.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(tail.times(now)));
            for _ in 0..SHARES_EVERY_S {
                if stopped.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name("phase-shares".into()).spawn(run) {
        eprintln!("coordinator: no phase shares: {e}");
    }
}

/// Keeps `rec` in the coordinator's timings log (written outside its lock), and beside its job's
/// spans.
fn keep_timings(shared: &Mutex<Shared>, rec: &jobrt::timings::RunRec) {
    let (dir, spans, live) = {
        let s = shared.lock().unwrap();
        (s.dir.clone(), s.jobspans.clone(), s.live.clone())
    };
    // (The NAS as the pool saw it over the run, from this lead's live store, beside what its Mac
    // supplied: task #1418.)
    let mut rec = rec.clone();
    if let (Some(l), Some(u)) = (&live, rec.supply.as_mut()) {
        l.pool_supply(u, rec.start, rec.start + rec.wall_s.ceil() as u64, unix_now());
    }
    let rec = &rec;
    if let Err(e) = jobrt::timings::append(&dir.join("timings.jsonl"), rec) {
        eprintln!("coordinator: keeping a run's timings: {e}");
    }
    // (And beside its spans, by its job's id.)
    if let Some(j) = spans {
        j.record(rec);
    }
}

/// A worker's name as a folder name.
pub fn folder(w: &str) -> String {
    w.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// Whether `l` is a file a job of `step` saves for `target` (the steps table's:
/// crate::agent::steps::saves).
#[cfg(test)]
pub fn saves(step: &str, target: &str, l: &str) -> bool {
    crate::agent::seam::for_tests().saves(step, target, l)
}

/// A job's hand-off, when it's its lease's: its done record is the lease's, every change is to one
/// of the files its step saves for one of the lease's targets (`saves`), each a content name of
/// that file, every upload it says it checked is one of its own, and each raw tiles' archive it put
/// on the NAS is named as packing names one for its shard. (Of any shard: a job packs every loose
/// tile in the member's cache, an earlier job's left there too, a job stopped before it packed:
/// tiles of the NAS's own, whatever job fetched them.)
fn check_handoff(
    the_plan: &dyn crate::agent::seam::Plan,
    h: &Handoff,
    step: &str,
    targets: &[(String, String)],
) -> Result<()> {
    // (Its lease's targets, or some of them: a job paused at a safe point hands off what it did.)
    match &h.done {
        Some((s, ts)) => anyhow::ensure!(
            s == step && !ts.is_empty() && ts.iter().all(|t| targets.contains(t)),
            "its done record isn't its lease's"
        ),
        None => anyhow::bail!("no done record"),
    }
    anyhow::ensure!(the_plan.shared().contains(&step), "a hand-off of {step} isn't work a worker does");
    for (shard, p) in &h.raw {
        anyhow::ensure!(buildstore::rawpack::is_shard(shard), "{shard} isn't a shard of raw tiles");
        anyhow::ensure!(buildstore::rawpack::named_for(&p.name, shard), "{} isn't an archive of {shard}", p.name);
    }
    // (Of the targets it says it did: one it didn't finish may have saved part of its files.)
    let did: Vec<&(String, String)> = h.done.as_ref().map(|d| d.1.iter().collect()).unwrap_or_default();
    for (l, v) in &h.changes {
        anyhow::ensure!(
            did.iter().any(|(t, _)| the_plan.saves(step, t, l)),
            "{l} isn't one of the files of the targets it did"
        );
        if let Some(c) = v {
            anyhow::ensure!(
                store::naming::parse_content_name(c).is_some_and(|n| n.logical == l),
                "{c} isn't a content name of {l}"
            );
        }
    }
    let saved: BTreeSet<&String> = h.changes.values().flatten().collect();
    for c in &h.pending {
        anyhow::ensure!(saved.contains(c), "{c} isn't one of its saves");
    }
    for c in &h.checked {
        anyhow::ensure!(h.pending.contains(c), "{c} isn't one of its uploads");
    }
    Ok(())
}

/// A pooled job's end (its hand-off in the pool's journal, docs/pool.md §7.3, which the lead's
/// merge checks): what it says it did is its lease's step and some of its targets; any step, the
/// lead's own as a member's (a job running across a handover ends with the new lead); a job of no
/// targets of its own (the OSM pass, pass-sets) with no done record, as a resumed one granted its
/// pass as its target (crate::agent::resume).
fn check_pooled(h: &Handoff, step: &str, targets: &[(String, String)]) -> Result<()> {
    match &h.done {
        Some((s, ts)) => anyhow::ensure!(
            s == step && !ts.is_empty() && ts.iter().all(|t| targets.contains(t)),
            "its done record isn't its lease's"
        ),
        None => {
            anyhow::ensure!(targets.is_empty() || crate::agent::resume::RESUMABLE.contains(&step), "no done record")
        }
    }
    Ok(())
}

/// The file of the disk each step's last jobs took (`Shared::job_disks`), its store's first fill.
pub(crate) const JOB_DISKS: &str = "job-disks-v6.json";

/// The jobs' disks kept per step (`Shared::job_disks`).
pub const JOB_PEAKS: usize = 20;

/// Where the shared caches' fills are kept (`Shared::fills`).
const FILLS: &str = "cache-fills.json";

/// The least a run's disk past its targets' output counts as a fill of its cache (MB).
pub const FILL_MIN: u64 = 512;

/// Whether a disk measure `mb` is no measure of a job whose targets measure `base` (MB): past
/// three times it and a GB (`remeasured`).
fn far_above(mb: u64, base: u64) -> bool {
    mb > base.saturating_mul(3) + 1024
}

/// The steps whose kept disk measures may hold a run that measured more than the job (task #398:
/// `depth-lo`, a 35 GB job peak against its targets' 65 MB, which kept its jobs on the lead's Mac).
const REMEASURED: [&str; 1] = ["depth-lo"];

/// `REMEASURED`'s job peaks and target measures far above what its targets measure (past three
/// times their median and a GB: an outlier or two can't lift a median as they lift a 90th
/// percentile) dropped, as each load reads them, so its jobs are sized by their measured use;
/// written without them at the next save. With no target measured, nothing dropped.
fn remeasured(job_disks: &mut BTreeMap<String, Vec<u64>>, disks: &mut BTreeMap<String, u64>) {
    for step in REMEASURED {
        let mut own: Vec<u64> =
            disks.iter().filter(|(k, _)| crate::agent::memguard::step_of_key(k) == step).map(|(_, d)| *d).collect();
        if own.is_empty() {
            continue;
        }
        own.sort_unstable();
        let far = |mb: u64| far_above(mb, own[own.len() / 2]);
        disks.retain(|k, mb| crate::agent::memguard::step_of_key(k) != step || !far(*mb));
        if let Some(runs) = job_disks.get_mut(step) {
            runs.retain(|mb| !far(*mb));
        }
    }
}

/// The disk each step's last jobs took, as kept in `dir`, and the shared caches' fills: `JOB_DISKS`
/// (`remeasured`) and `FILLS` (fills only of caches there are); none where there are none. The
/// lead's alone (`Coordinator::start_with`), as its store's first fill.
fn job_disks_load(
    dir: &std::path::Path,
    disks: &mut BTreeMap<String, u64>,
) -> (BTreeMap<String, Vec<u64>>, BTreeMap<String, u64>) {
    let read = |f: &str| std::fs::read(dir.join(f)).ok();
    let mut fills: BTreeMap<String, u64> =
        read(FILLS).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    fills.retain(|c, _| crate::needs::CACHES.iter().any(|(n, _)| n == c));
    let mut m: BTreeMap<String, Vec<u64>> =
        read(JOB_DISKS).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    remeasured(&mut m, disks);
    (m, fills)
}

/// Whether cost key `k` is of a step's shape no plan makes now (task #392): a z3 tile's whole
/// `terrain-hi` (`terrain` before task #639) or `trees` run, before their z6 tiles; its measures
/// would hold the z6 tiles' priors.
fn old_shape(k: &str) -> bool {
    ["terrain 3/", "terrain-hi 3/", "trees 3/"].iter().any(|p| k.starts_with(p))
}

/// The floors `s` keeps, after clearing those of `step` (all, with no step), or of its `target`,
/// when `clear` (`scenic pool floors --clear`).
fn floors_cleared(s: &mut Shared, clear: bool, step: Option<&str>, target: Option<&str>) -> BTreeMap<String, Floor> {
    if clear {
        s.needs_rev += 1;
        let n = s.floors.len();
        let keep = |k: &String| match (step, target) {
            (None, _) => false,
            (Some(st), None) => crate::agent::memguard::step_of_key(k) != st,
            (Some(st), Some(t)) => *k != cost_key(st, t),
        };
        s.floors.retain(|k, _| keep(k));
        // (Their disk floors with them.)
        let d = s.disks.len();
        s.disks.retain(|k, _| keep(k));
        // (And the most its jobs took, a step's whole: cleared with its floors.)
        let j = s.job_disks.len();
        if target.is_none() {
            s.job_disks.retain(|st, _| step.is_some_and(|x| x != st));
        }
        if (s.disks.len() != d || s.job_disks.len() != j) && s.floors.len() == n {
            s.save_costs();
        }
        if s.floors.len() != n {
            eprintln!(
                "coordinator: {} floor{} cleared",
                n - s.floors.len(),
                if n - s.floors.len() == 1 { "" } else { "s" }
            );
            s.save_costs();
        }
    }
    s.floors.clone()
}

/// The build paused (how, by whom) or going on (`Coordinator::set_pause`, `/api/pause`), kept in
/// `pause.json` so the next agent starts with it.
fn set_pause(s: &mut Shared, pause: Option<jobrt::control::Pause>, at: u64) {
    if at < s.pause_at {
        eprintln!(
            "coordinator: an ask to {} from before the last change passed over",
            if pause.is_some() { "pause" } else { "go on" }
        );
        return;
    }
    s.pause_at = at;
    // (Every lease held a whole TTL again, as the build pauses or goes on: none lapses for the time it
    // was paused.)
    let now = s.now();
    s.leases.hold_all(now);
    if s.paused != pause {
        eprintln!("coordinator: {}", pause.as_ref().map_or("the build goes on".to_string(), |p| p.why()));
        let e = match &pause {
            Some(p) => history::Event {
                note: format!(
                    "{} ({})",
                    p.by,
                    if p.mode == jobrt::control::Mode::Freeze { "at once" } else { "at safe points" }
                ),
                ..history::Event::new("pause")
            },
            None => history::Event::new("resume"),
        };
        s.history.add(e);
    }
    s.keep.pause(pause.as_ref(), at);
    s.paused = pause;
}

/// The raw tiles' archives of a hand-off not taken, each well named for its shard, journaled on their
/// own (buildstore::handoff::RAW_AGAIN) for the next merge to name: they're on the NAS, and unnamed they'd
/// go two days later, their tiles fetched again.
fn raw_again(journal: &Path, h: Option<&Handoff>) {
    let raw: Vec<(String, buildstore::rawpack::Pack)> = h
        .into_iter()
        .flat_map(|h| h.raw.iter())
        .filter(|(a, p)| buildstore::rawpack::is_shard(a) && buildstore::rawpack::named_for(&p.name, a))
        .cloned()
        .collect();
    if raw.is_empty() {
        return;
    }
    if let Err(e) = buildstore::handoff::write(
        &journal.join(buildstore::handoff::RAW_AGAIN),
        &Handoff { raw, ..Default::default() },
    ) {
        eprintln!(
            "coordinator: a hand-off's raw tiles' archives not kept for naming ({e:#}): they go as unnamed ones do"
        );
    }
}

/// How long a page's ask keeps the regions' steps counted (crate::agent's heartbeat counts them
/// again after a job ends, or each minute, while asked).
pub const REGION_STEPS_ASKING: Duration = Duration::from_secs(120);

/// The page's views before this Mac's pageview has the lead's first view
/// (crate::agent::pageview): not ready.
fn not_ready() -> (u16, serde_json::Value) {
    (503, serde_json::json!({ "error": "this Mac hasn't read the build's state yet; ask again in a few seconds" }))
}

/// The history's numbering (`/api/history`'s and the swarm's `epoch`, `/api/tocome`'s): this
/// coordinator's, its numbers going on across its restarts (history::History::load), so a page
/// keeps its cursor over a restart of the lead; another Mac leading is another numbering (and one
/// whose numbers went back, a file lost, the page starts again by its `seq`).
fn history_epoch(s: &Shared) -> String {
    format!("coordinator {}", s.lead_name)
}

/// `Coordinator::history_answer`.
fn history_answer(shared: &Mutex<Shared>, since: u64, max: usize, data: bool) -> serde_json::Value {
    let (seq, epoch, events, path) = {
        let s = shared.lock().unwrap();
        let events = if data { Vec::new() } else { s.history.since(since, max) };
        (s.history.seq(), history_epoch(&s), events, s.history.dir().map(Path::to_path_buf))
    };
    // (The file read off the lock.)
    let events = match path.filter(|_| data) {
        Some(p) => history::since_in_file(&p, since, max),
        None => events,
    };
    serde_json::json!({ "seq": seq, "epoch": epoch, "events": events })
}

/// The swarm's history parts at `now` into its answer `a`: the history's last number (the page asks
/// `/api/history` for what's after the one it has), its numbering and the last day by the hour
/// (history::rates_of, summed off the lock from a shared copy).
fn history_swarm(shared: &Mutex<Shared>, now: u64, a: &mut serde_json::Value) {
    let (seq, epoch, all) = {
        let mut s = shared.lock().unwrap();
        (s.history.seq(), history_epoch(&s), s.history.all())
    };
    a["seq"] = seq.into();
    a["epoch"] = epoch.into();
    a["rates"] = serde_json::to_value(history::rates_of(all.iter(), now, 24)).unwrap_or_default();
}

/// A page view this Mac's agent hasn't made yet (its loop busy, or just started): 200, not 503, so a
/// page's console shows no error while the agent is merely busy; `making` says why, for the page.
fn making(why: &str) -> (u16, serde_json::Value) {
    (200, serde_json::json!({ "making": why }))
}

/// What the lead's agent hands its coordinator for its page (crate::agent::pageview, in process:
/// `Coordinator::page`) besides its own state: its forecast as its status has it
/// (crate::agent::forecast::Forecast, task #1487: the page's is the lead's own, never run again
/// for it) and the page's regions (crate::agent::regionsview, with when they were handed, unix
/// ms), held once and shared, never copied (task #1335).
#[derive(Clone, Debug, Default)]
pub struct PageFiles {
    pub forecast: Option<Arc<crate::agent::forecast::Forecast>>,
    pub regions: Option<(u64, Arc<serde_json::Value>)>,
}

/// What a `/pool/view` asks: the lead's status as it has it (answered again only when it changed).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ViewAsk {
    /// The lead's status's file as last answered: its change token (`status_token`).
    #[serde(default)]
    pub status_at: Option<u64>,
}

/// `/pool/view`'s answer (docs/coordination.md step 4: every Mac's page data from the lead's
/// memory, no NAS): when, its view (`view_of`, unix times), the pause, the Macs' addresses (the
/// brokers as its agent read the members' heartbeats; else the beats heard), its app, and its
/// agent's status (`status`: its local copy, as `/api/swarm` takes it) only when the ask's
/// differs.
fn pool_view(s: &Shared, status: LeadStatus) -> serde_json::Value {
    let unix = held::wall(s);
    let mac = |host: &str, b: &brokers::Broker| serde_json::json!({ "host": host, "urls": b.urls, "https": b.https });
    let macs: Vec<serde_json::Value> = match (&s.brokers, &s.beats) {
        (Some(b), _) => b.peers.iter().filter_map(|p| Some(mac(&p.host, p.broker.as_ref()?))).collect(),
        (None, Some(b)) => {
            b.members(unix, "").iter().filter_map(|h| Some(mac(&h.pool.host, h.broker.as_ref()?))).collect()
        }
        (None, None) => Vec::new(),
    };
    let mut a = serde_json::json!({
        "at": unix,
        "view": view_of(s),
        "pause": s.paused,
        "macs": macs,
        "app": s.app,
        "status_at": status.at,
    });
    if let Some(v) = status.v {
        a["status"] = v;
    }
    a
}

/// Its agent's status as `/pool/view` answers it: its file's change token (`status_token`; None, no
/// file or unreadable), and what it says, read only when that isn't the token asked (`Value::Null`
/// unreadable).
struct LeadStatus {
    at: Option<u64>,
    v: Option<serde_json::Value>,
}

/// Its agent's status beside the coordinator's folder (`<home>/status.json`, local disk, hundreds
/// of kB on the live lead), read before the coordinator's lock is taken, and only when its file
/// changed since `asked` (its `status_token`): a page asks every 2 s, the agent writes it every few
/// seconds. A file read but not parsed (or gone) answers no token: the next ask reads it again.
fn status_beside(dir: &std::path::Path, asked: Option<u64>) -> LeadStatus {
    let Some(p) = dir.parent().map(|h| h.join("status.json")) else { return LeadStatus { at: None, v: None } };
    let at = std::fs::metadata(&p).ok().and_then(|m| status_token(&m));
    if at.is_some() && at == asked {
        return LeadStatus { at, v: None };
    }
    match std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
        Some(v) => LeadStatus { at, v: Some(v) },
        None => LeadStatus { at: None, v: Some(serde_json::Value::Null) },
    }
}

/// A file's change token: its time written (ns), inode, device and length hashed. The agent writes
/// its status by renaming a new file into place (`store::whole::write`): each write a new inode, so
/// two writes within the clock's grain (or after a clock set back) still differ. Only compared for
/// equality, never ordered.
fn status_token(m: &std::fs::Metadata) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    use std::os::unix::fs::MetadataExt;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let mut h = std::hash::DefaultHasher::new();
    (t, m.ino(), m.dev(), m.len()).hash(&mut h);
    Some(h.finish())
}

/// The wall clock in unix ms.
fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Why a coordinator without its store (a viewer, a lead whose store isn't open yet) takes no ask:
/// nothing would keep it. Not the ask's fault: answered 503, asked again (task #922: it had been a
/// 400, a refusal the member dropped).
const NO_STORE: &str = "this coordinator keeps no store (not the lead's, or not open yet): ask again";

/// Takes ask `a` into the lead's asks (`asks::Lead`), its document submitted to its store when it
/// changed them; an error is the ask refused as it is. (Only with a store: `NO_STORE`.)
fn take_ask(s: &mut Shared, a: &asks::Ask) -> Result<()> {
    let doc = match a {
        asks::Ask::Hold(h) => s.asks.hold(h)?.1,
        asks::Ask::Setting(t) => s.asks.set(t)?,
    };
    s.take_settings();
    if let Some((k, v)) = doc {
        s.keep.put(&k, v);
    }
    Ok(())
}

/// Whether a failure's key `k` (crate::coord::cost_key) is of `target` of `step` (any step: None),
/// as a page's retry forgets it (`Coordinator::clear_failed`).
fn retried(k: &str, step: Option<&str>, target: &str) -> bool {
    match step {
        Some(st) => k == cost_key(st, target),
        None => k == target || k.ends_with(&format!(" {target}")),
    }
}

/// The steps a page's retry of `target` of `step` lets every Mac's brake on go (sched::Brakes,
/// `sched::brake_key`): its step; of any step (None), those of the target's holds (`keys`, cost
/// keys): a target held nowhere names none.
fn retried_steps<'a>(keys: impl Iterator<Item = &'a String>, step: Option<&str>, target: &str) -> Vec<String> {
    if let Some(st) = step {
        return vec![st.to_string()];
    }
    let mut v: Vec<String> =
        keys.filter(|k| retried(k, None, target)).map(|k| CostKey::parse(k).step.to_string()).collect();
    v.sort();
    v.dedup();
    v
}

/// Of a failed job's targets `left` (not done), those held against its Mac (the backoff): those
/// it failed on (`failed_on`, crate::agent's), else, naming none (an older app's, an older
/// event's), every one.
fn held_of<'a>(left: &[&'a String], failed_on: &[String]) -> Vec<&'a String> {
    let named: Vec<&String> = left.iter().copied().filter(|t| failed_on.contains(t)).collect();
    if named.is_empty() {
        left.to_vec()
    } else {
        named
    }
}

/// The failures' holds (`Sched::failed`) and the hand-offs' refusals in a row
/// (`Shared::handoffs_refused`) as the lead before its restart had them (task #1447): the history's
/// events replayed in order, counted as the live code counts them (`Coordinator::merged`,
/// `finish_failed`, "/work/done", "/work/fail"). A failure: a member's "fail" not interrupted (its
/// note not "stopped: "), its "done" that failed (`ok` false: its lease's targets less those done),
/// or the lead's own "end" that `held` (the same, a job of this lead, `me`, that no "done" or
/// "fail" ended), each holding those of its targets its `failed` names, else (an event before
/// task #1567, or a job that named none) every one (`held_of`); a target done by a "done" lets go
/// of its worker's hold. A "merged" job's
/// targets' refusals end (its jobs read from the history's file, as memory keeps no `data`); a
/// "refused" counts each of its targets, and from crate::agent::flags::REFUSED_AGAIN in a row on
/// holds it against its job's worker (its "lease"'s, else the Mac of its "done" or "end", as
/// `refused_worker`). Each hold dates from its event; a failure past the backoff's ceiling counts
/// afresh, and those past it now are forgotten. A page's "retry" (`clear_failed`) forgets its
/// target's holds and refusals as it did then.
fn seed_backoff(s: &mut Shared, me: &str) {
    use crate::pool::records::MergedJob;
    use std::collections::{HashMap, HashSet};
    type Failed = BTreeMap<(String, String), (u64, u32)>;
    let events = s.history.all();
    let (now, unix) = (s.now(), s.wall_s());
    let ceiling = s.fail_hold.ceiling().as_secs();
    let mut leases: HashMap<jobrt::jobid::JobId, (&str, &[String])> = HashMap::new();
    let mut ended: HashMap<jobrt::jobid::JobId, &str> = HashMap::new();
    let mut by_lead: HashSet<jobrt::jobid::JobId> = HashSet::new();
    for e in events.iter() {
        let (Some(j), Some(w)) = (e.job, e.worker.as_deref()) else { continue };
        if matches!(e.kind.as_str(), "done" | "fail") {
            by_lead.insert(j);
        }
        if matches!(e.kind.as_str(), "done" | "end") {
            ended.insert(j, w);
        }
    }
    // (The merges after the first refusal, with their jobs: only they end a refusal.)
    let merges: HashMap<u64, Vec<MergedJob>> = events
        .iter()
        .find(|e| e.kind == "refused")
        .zip(s.history.dir())
        .map(|(first, p)| {
            history::since_in_file(p, first.seq, usize::MAX)
                .into_iter()
                .filter(|e| e.kind == "merged")
                .filter_map(|e| Some((e.seq, serde_json::from_value(e.data?.get("done")?.clone()).ok()?)))
                .collect()
        })
        .unwrap_or_default();
    let mut failed = Failed::new();
    let fail = |failed: &mut Failed, w: &str, step: &str, t: &str, at: u64, n: Option<u32>| {
        let e = failed.entry((w.to_string(), cost_key(step, t))).or_insert((at, 0));
        if at.saturating_sub(e.0) >= ceiling {
            e.1 = 0;
        }
        *e = (at, n.map_or(e.1 + 1, |n| e.1.max(n)));
    };
    let mut refused: BTreeMap<(String, String), HandoffRefusal> = BTreeMap::new();
    // (Each failed job toward its Mac's brake on its step, and each good one toward the others',
    // as `job_failed` and `note` count them live.)
    let b = s.asks.settings.backoff();
    let mut brakes = sched::Brakes::default();
    let job_failed = |brakes: &mut sched::Brakes, w: &str, step: &str, held: &[&String], e: &history::Event| {
        if e.excused.is_empty() {
            brakes.job_failed(&b, w, step, held, e.t);
        }
    };
    let job_done = |failed: &mut Failed, brakes: &mut sched::Brakes, e: &history::Event| {
        let Some((w, step)) = sched::good_job(e) else { return };
        let (at, key) = (e.t, sched::brake_key(step));
        let braked = |m: &str| {
            failed.get(&(m.to_string(), key.clone())).is_some_and(|(t, n)| at.saturating_sub(*t) < b.hold(*n).as_secs())
        };
        for mac in brakes.job_done(&b, w, step, &e.targets, at, braked) {
            let e = failed.entry((mac, key.clone())).or_insert((at, 0));
            if at.saturating_sub(e.0) >= ceiling {
                e.1 = 0;
            }
            *e = (at, e.1 + 1);
        }
    };
    for e in events.iter() {
        let (step, w) = (e.step.as_deref().unwrap_or(""), e.worker.as_deref().unwrap_or(""));
        let lease = e.job.and_then(|j| leases.get(&j).copied());
        let rest = || lease.into_iter().flat_map(|l| l.1.iter()).filter(|t| !e.targets.contains(t));
        job_done(&mut failed, &mut brakes, e);
        match e.kind.as_str() {
            "lease" => {
                if let Some(j) = e.job {
                    leases.insert(j, (w, &e.targets));
                }
            }
            "fail" if !e.note.starts_with("stopped: ") => {
                let held = held_of(&e.targets.iter().collect::<Vec<_>>(), &e.failed);
                for t in &held {
                    fail(&mut failed, w, step, t, e.t, None);
                }
                job_failed(&mut brakes, w, step, &held, e);
            }
            "done" => {
                for t in &e.targets {
                    failed.remove(&(w.to_string(), cost_key(step, t)));
                }
                if e.ok == Some(false) {
                    let held = held_of(&rest().collect::<Vec<_>>(), &e.failed);
                    for t in &held {
                        fail(&mut failed, w, step, t, e.t, None);
                    }
                    job_failed(&mut brakes, w, step, &held, e);
                }
            }
            "end" if e.held && e.job.is_some_and(|j| !by_lead.contains(&j)) && lease.is_some_and(|l| l.0 == me) => {
                let held = held_of(&rest().collect::<Vec<_>>(), &e.failed);
                for t in &held {
                    fail(&mut failed, me, step, t, e.t, None);
                }
                job_failed(&mut brakes, me, step, &held, e);
            }
            "retry" => {
                for t in &e.targets {
                    let steps = retried_steps(failed.keys().map(|(_, k)| k), e.step.as_deref(), t);
                    failed.retain(|(_, k), _| {
                        !retried(k, e.step.as_deref(), t) && !steps.iter().any(|st| *k == sched::brake_key(st))
                    });
                    for st in &steps {
                        brakes.forget(st);
                    }
                    refused.retain(|(st, x), _| !(x == t && e.step.as_deref().is_none_or(|y| y == st)));
                }
            }
            "merged" => {
                for (_, _, st, ts) in merges.get(&e.seq).into_iter().flatten() {
                    for t in ts {
                        refused.remove(&(st.clone(), t.clone()));
                    }
                }
            }
            "refused" => {
                let worker =
                    lease.map(|l| l.0).or_else(|| e.job.and_then(|j| ended.get(&j)).map(|w| crate::paces::mac_of(w)));
                for t in &e.targets {
                    let r = refused.entry((step.to_string(), t.clone())).or_default();
                    *r = HandoffRefusal {
                        step: step.to_string(),
                        target: t.clone(),
                        times: r.times + 1,
                        at: e.t,
                        mac: w.to_string(),
                        why: e.note.clone(),
                    };
                    let n = r.times.saturating_sub(crate::agent::flags::REFUSED_AGAIN - 1);
                    if let (Some(by), true) = (worker, n > 0) {
                        fail(&mut failed, by, step, t, e.t, Some(n));
                    }
                }
            }
            _ => {}
        }
    }
    let ago = |t: u64| now.checked_sub(Duration::from_secs(unix.saturating_sub(t))).unwrap_or(now);
    s.failed.extend(
        failed.into_iter().filter(|(_, (t, _))| unix.saturating_sub(*t) < ceiling).map(|(k, (t, n))| (k, (ago(t), n))),
    );
    s.handoffs_refused.extend(refused);
    s.brakes = brakes;
}

/// The members' beats its store kept (`kept::Beat`) heard again into its registry, once it has
/// both: a lead's restart has the members it heard within `beats::FORGET_S` for the page at once
/// (docs/coordination.md step 4), their statuses with their next beats.
fn load_beats(s: &Shared) {
    let Some(b) = &s.beats else { return };
    let unix = held::wall(s);
    for k in s.keep.beats(unix.saturating_sub(beats::FORGET_S)) {
        if b.get(&k.beat.pool.member, unix).is_none() {
            b.heard(k.beat, None, k.at);
        }
    }
}

/// What the page takes from a coordinator's memory (`Coordinator::pool_view`): the pause, each lease (when
/// its job began: `Lease::began`) and worker, the tasks by state and `task_mb`, its times as unix
/// seconds (`unix_of`).
fn view_of(s: &Shared) -> serde_json::Value {
    let now = s.now();
    let leases: Vec<serde_json::Value> = s
        .leases
        .all(now)
        .iter()
        .map(|l| {
            let (step, n) = match &l.work {
                Work::Job { step, targets } => (step.clone(), targets.len()),
                Work::Task { id } => (s.tasks.kind_of(*id), 1),
            };
            let lapses = unix_of(l.deadline());
            serde_json::json!({ "id": l.id, "job": l.job(), "worker": l.worker, "what": l.what(), "step": step, "n": n, "began": unix_of(l.began()), "progress": l.progress, "live": l.live, "beat": lapses.saturating_sub(TTL.as_secs()), "lapses": lapses })
        })
        .collect();
    let workers: Vec<serde_json::Value> = s
        .workers
        .iter()
        .map(|(n, w)| {
            let fit = w.ask.as_ref().map(|a| s.fit(a, now)).unwrap_or_default();
            serde_json::json!({ "name": n, "label": w.label, "kind": w.kind, "what": w.what, "mem_mb": w.mem_mb, "cores": w.cores, "done": w.done, "failed": w.failed, "app": w.app, "can": w.can, "cap": w.cap, "fit": fit, "seen": unix_of(w.seen) })
        })
        .collect();
    let mut tasks: BTreeMap<&str, usize> = BTreeMap::new();
    for t in s.tasks.by_id.values() {
        let st = match t.state {
            task::State::Offered => "offered",
            task::State::Leased { .. } => "leased",
            task::State::Done { .. } => "done",
            task::State::Failed { .. } => "failed",
        };
        *tasks.entry(st).or_default() += 1;
    }
    serde_json::json!({ "pause": s.paused, "leases": leases, "workers": workers, "tasks": tasks })
}

/// A view's leases and workers (`view_of`) as the
/// page takes them at unix time `unix`: each time an age (a lease's `for_s`, `beat_s` and
/// `lapses_in_s`, a worker's `seen_s`) in place of its unix seconds.
pub fn ages(view: &serde_json::Value, unix: u64) -> (serde_json::Value, serde_json::Value) {
    let take = |o: &mut serde_json::Map<String, serde_json::Value>, k: &str| o.remove(k).and_then(|v| v.as_u64());
    let leases: Vec<serde_json::Value> = view["leases"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| {
            let mut o = l.as_object().cloned().unwrap_or_default();
            let (began, beat, lapses) = (take(&mut o, "began"), take(&mut o, "beat"), take(&mut o, "lapses"));
            o.insert("for_s".into(), unix.saturating_sub(began.unwrap_or(unix)).into());
            o.insert("beat_s".into(), unix.saturating_sub(beat.unwrap_or(unix)).into());
            o.insert("lapses_in_s".into(), lapses.unwrap_or(unix).saturating_sub(unix).into());
            serde_json::Value::Object(o)
        })
        .collect();
    let workers: Vec<serde_json::Value> = view["workers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|w| {
            let mut o = w.as_object().cloned().unwrap_or_default();
            let seen = take(&mut o, "seen");
            o.insert("seen_s".into(), unix.saturating_sub(seen.unwrap_or(unix)).into());
            serde_json::Value::Object(o)
        })
        .collect();
    (leases.into(), workers.into())
}

/// The pool's lead's agent not heard from (`Shared::told`) for this long, its coordinator grants
/// nothing (s): its process held up, or its Mac just woken, its step not run yet.
pub const UNTOLD_S: u64 = 300;

/// This Mac's wall clock (unix s).
pub fn wall_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Shared {
    /// Why the pool's lead grants nothing now (`moving`), or its agent not heard from for
    /// `UNTOLD_S` (`told`).
    fn moving_now(&self, now: u64) -> Option<String> {
        self.moving.clone().or_else(|| {
            self.told
                .filter(|t| now.saturating_sub(*t) > UNTOLD_S)
                .map(|t| format!("its pool not stepped for {} min: its view may be old", now.saturating_sub(t) / 60))
        })
    }
}

/// An `Instant`'s unix second, from one anchor (an `Instant` and the wall clock read together),
/// so a time already past says the same second each time it's asked; the anchor taken again only
/// when the wall clock has moved off it (a Mac asleep: its `Instant`s stop) by more than 2 s.
fn unix_of(t: Instant) -> u64 {
    static ANCHOR: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    let mut a = ANCHOR.lock().unwrap_or_else(|e| e.into_inner());
    let (i, u) = (Instant::now(), unix_now());
    let on = |a: (Instant, u64), t: Instant| match t.checked_duration_since(a.0) {
        Some(d) => a.1 + d.as_secs(),
        None => a.1.saturating_sub(a.0.duration_since(t).as_secs()),
    };
    if a.is_none_or(|a| on(a, i).abs_diff(u) > 2) {
        *a = Some((i, u));
    }
    on(a.unwrap(), t)
}

/// Seconds since the epoch.
fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// How far ahead of this Mac's clock an agent's ask to pause may say it was made (the Macs' clocks
/// differ a little): later, it's taken as made a minute from now.
const AHEAD_S: u64 = 60;

/// Who's asking a request, as `http::gate` found: this Mac itself (`local`: from loopback, through
/// no proxy), with the build's own key (`owner`: the Macs' agents, this Mac's menu bar and
/// `scenic`), or a page (no key: the owner's asks alone); and from where
/// (coordwire::net::source).
#[derive(Clone, Debug, Default)]
struct Caller {
    local: bool,
    page: bool,
    from: String,
}

/// What a request says, as shown: no control or direction characters (a name that reads
/// backwards), `max` characters at most, trimmed.
fn plain(s: &str, max: usize) -> String {
    let bidi =
        |c: char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
    s.chars().filter(|&c| !c.is_control() && !bidi(c)).take(max).collect::<String>().trim().to_string()
}

/// A JSON request's answer (`http::json`'s, and an in-process coordinator's: `Coordinator::call`):
/// `route`'s, once what it changed is on the store's disk (docs/coordination.md §2, principle 5);
/// 503 when the disk doesn't take it in time.
fn answer_json(
    path: &str,
    body: &[u8],
    shared: &Mutex<Shared>,
    journal: &Path,
    caller: &Caller,
) -> Result<(u16, serde_json::Value)> {
    let r = route(path, body, shared, journal, caller);
    let keep = shared.lock().unwrap().keep.clone();
    if matches!(r, Ok((200..=299, _))) && !keep.durable(keep.last()) {
        return Ok((503, serde_json::json!({ "error": "the lead's disk didn't take the change in time" })));
    }
    r
}

/// What a request asks of the shared state (JSON in, JSON out): (status, body).
fn route(
    path: &str,
    body: &[u8],
    shared: &Mutex<Shared>,
    journal: &Path,
    caller: &Caller,
) -> Result<(u16, serde_json::Value)> {
    let local = caller.local;
    let now = shared.lock().unwrap().now();
    // (While the build is paused, every lease is held, whatever went quiet meanwhile.)
    {
        let mut s = shared.lock().unwrap();
        if s.paused.is_some() {
            s.leases.hold_all(now);
        }
    }
    let ok = serde_json::json!({ "ok": true });
    match path {
        "/work/ask" => {
            let a: Ask = serde_json::from_slice(body)?;
            anyhow::ensure!(!a.worker.is_empty() && a.worker.len() <= 120, "a worker needs a name");
            let mut s = shared.lock().unwrap();
            // The pool's lead not fresh: nothing now (docs/pool.md §6.5).
            if let Some(why) = s.moving_now(s.wall_s()) {
                s.refused_ask(&a.worker, a.want, &format!("the lead is moving ({why})"));
                s.seen(&a.worker, format!("waiting: {why}"), None, now);
                return Ok((
                    409,
                    serde_json::json!({ "error": format!("the lead is moving ({why}); ask again in a moment") }),
                ));
            }
            // The build paused: nothing (an agent told why, and the pause).
            if let Some(p) = s.paused.clone() {
                s.refused_ask(&a.worker, a.want, &p.why());
                s.seen(&a.worker, format!("waiting: {}", p.why()), None, now);
                return Ok((409, serde_json::json!({ "error": p.why(), "pause": p })));
            }
            // An agent on another app than this one's waits until the two run the same (its updater
            // run, or this Mac's: an agent switches between jobs, a lead taking up on its new app;
            // or the lead handed to a Mac on the newer): its work would be built with other code than
            // the keys it records say. (Before it's seen as a worker that does tasks: a `unit` job's
            // tails would wait for it.) Jobs it runs already go on.
            if !app_ok(a.app.as_deref(), &s.app) {
                let theirs = a.app.as_deref().map_or("an older one".to_string(), app_when);
                let why = if a.app.as_deref().is_some_and(|t| app_newer(t, &s.app)) {
                    format!("on the app of {theirs}, the lead on {}'s: it builds once the lead runs the same (its updater, or the lead handed to a Mac on the newer)", app_when(&s.app))
                } else {
                    format!(
                        "on the app of {theirs}, the lead on {}'s: it builds once it runs that one",
                        app_when(&s.app)
                    )
                };
                s.refused_ask(&a.worker, a.want, &why);
                s.seen(&a.worker, why.clone(), None, now);
                return Ok((409, serde_json::json!({ "error": why })));
            }
            // Nor one older than the app a readers' switch was recorded on (its keys and code are
            // from before it: inputs::inputs::regions::read::needed_app).
            if let Some(min) = s.min_app.clone() {
                let theirs = a.app.clone().unwrap_or_default();
                if !crate::pool::lead::app_at_least(&theirs, &min) {
                    let why = format!("on the app of {}, older than the one the readers' switch was recorded on ({}): it builds once it runs that one or newer", if theirs.is_empty() { "an older one".to_string() } else { app_when(&theirs) }, app_when(&min));
                    s.refused_ask(&a.worker, a.want, &why);
                    s.seen(&a.worker, why.clone(), None, now);
                    return Ok((409, serde_json::json!({ "error": why })));
                }
            }
            s.seen(&a.worker, format!("asked for {}", a.can.join(" or ")), Some(&a), now);
            // The work only it can do first: a worker that mounts the NAS does a job of the plan (the
            // most work for what it fetches), the earliest step it can (what later steps wait on),
            // then a task; any other, a task.
            // A resumable job, to the worker whose Mac holds its progress alone, first: nothing
            // else would run there (crate::agent::resume).
            if let Some((_, o)) = s.resume.clone().filter(|(w, o)| *w == a.worker && a.can.contains(&o.step)) {
                let held = s.leases.held(&o.step, now);
                if !o.targets.iter().any(|(t, _, _)| held.contains(t)) {
                    let pick: Vec<(String, String)> =
                        o.targets.iter().map(|(t, k, _)| (t.clone(), k.clone())).collect();
                    let work = Work::Job { step: o.step.clone(), targets: pick.clone() };
                    let unix = s.wall_s();
                    let lease = s.leases.grant_at(&a.worker, work, now, unix);
                    s.leases.asked(lease, a.sent);
                    s.leases.set_threads(lease, ask_cores(&a));
                    s.save_leases();
                    eprintln!(
                        "coordinator: {} took {} {} (its progress is on its Mac)",
                        a.worker,
                        o.step,
                        pick.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join(" ")
                    );
                    let job = s.leases.job_of(lease);
                    s.history.add(history::Event {
                        worker: Some(a.worker.clone()),
                        job,
                        step: Some(o.step.clone()),
                        targets: pick.iter().map(|t| t.0.clone()).collect(),
                        ..history::Event::new("lease")
                    });
                    let pass = pick.first().map(|t| t.0.clone()).unwrap_or_default();
                    let ts: Vec<String> = pick.iter().map(|t| t.0.clone()).collect();
                    let n = s.pack_need(&o.step, &ts);
                    // (Its memory on the threads it's granted, the whole Mac's (the cost book's
                    // start where more), a thread past them and the threads that covers, as a
                    // packed job's and as the lead counts it held (`Sched::lease_need`): its
                    // threads the lease's, set above.)
                    let started = s.leases.of(lease).map_or(1, |l| l.threads);
                    let on = s.start_threads(&o.step, ts.iter().map(String::as_str)).max(started);
                    let mem_mb = s.job_need_on(&o.step, &ts, Some(on)).map_or(n.m.mem_mb, |m| m.mem_mb);
                    let (thread_mb, covered) = s.thread_mb(&o.step, ts.iter().map(String::as_str), mem_mb, on);
                    let g = Grant {
                        lease,
                        epoch: s.leases.epoch,
                        ttl_s: TTL.as_secs(),
                        threads: ask_cores(&a),
                        peak_mb: mem_mb,
                        thread_mb,
                        thread_covers: covered,
                        disk_mb: if n.cold { 0 } else { n.m.disk_mb },
                        work: Granted::Job { step: o.step.clone(), targets: pick, pass, args: Vec::new() },
                        more: Vec::new(),
                        job: None,
                        plan: s.plan,
                    };
                    let at = s.wall_s();
                    let answer =
                        Answer { at, want: a.want.max(1), got: 1, offered: vec![o.step], held: None, refused: None };
                    s.answered(&a.worker, answer);
                    // (Granted with nothing held back: no earlier answer's refusal, nor its hold,
                    // stands with it.)
                    s.refused.remove(&a.worker);
                    return Ok((200, s.granted(&a.worker, &g)?));
                }
            }
            if s.pass.is_empty() {
                // (No pass: nothing offered, the refusal said so, never an earlier one's.)
                let at = s.wall_s();
                let held = sched::Held {
                    rule: sched::Rule::Empty,
                    words: sched::EMPTY.to_string(),
                    disk_mb: None,
                    held_for: None,
                };
                s.refused.insert(a.worker.clone(), (at, held.clone()));
                let answer =
                    Answer { at, want: a.want.max(1), got: 0, offered: Vec::new(), held: Some(held), refused: None };
                s.answered(&a.worker, answer);
            } else {
                // (In plan order, as the lead's own (task #909: no step ranked by hand; the plan
                // lists readers first, steps::readers_first); the lead's own planned jobs never but
                // a portable step's: crate::agent::every::grants. Placement on, the scheduler tries the long poles'
                // steps first: `sched::Sched::pack`.)
                let offers: Vec<Offer> = s.offers.iter().filter(|o| a.can.contains(&o.step)).cloned().collect();
                // (As many jobs as the ask wants that fit its room together.)
                if let Some(g) = s.pack(&a, &offers, false, now) {
                    return Ok((200, s.granted(&a.worker, &g)?));
                }
            }
            let picked = match &s.placement {
                Some(_) => s.pick_task_placed(&a, now),
                None => s.tasks.pick(&a.worker, &a.can, a.mem_mb),
            };
            if let Some(id) = picked {
                let unix = s.wall_s();
                let lease = s.leases.grant_at(&a.worker, Work::Task { id }, now, unix);
                // (Its id taken for good: kept, so no lease after a restart has it.)
                s.save_leases();
                let plan = s.plan;
                let t = s.tasks.by_id.get_mut(&id).unwrap();
                t.state = task::State::Leased { lease, worker: a.worker.clone() };
                t.leased_at = Some(now);
                let g = Grant {
                    lease,
                    epoch: 0,
                    ttl_s: TTL.as_secs(),
                    work: Granted::Task { id, task: t.spec.clone(), task_kind: t.kind.clone(), mem_mb: t.mem_mb },
                    more: Vec::new(),
                    threads: 0,
                    peak_mb: t.mem_mb,
                    thread_mb: 0,
                    thread_covers: 0,
                    disk_mb: 0,
                    job: None,
                    plan,
                };
                eprintln!("coordinator: {} took task {id} ({})", a.worker, t.kind);
                return Ok((200, s.granted(&a.worker, &g)?));
            }
            // Nothing granted. A job held back for its disk alone: the disk it needs said
            // (`HELD_DISK`, `sched::Held::disk_mb`), for the member to free its caches toward
            // (crate::agent's `held_room`); no work offered it at all: said too (`NOTHING_HERE`),
            // nothing waiting for its cores. A 202, which an older member takes for nothing
            // granted, as it does the 204 an older lead sends.
            let held = s.refused.get(&a.worker).map(|(_, h)| h);
            let mut said = serde_json::Map::new();
            if let Some(mb) = held.and_then(|h| h.disk_mb) {
                said.insert(HELD_DISK.to_string(), mb.into());
            }
            if held.is_some_and(|h| h.rule.offers_none()) {
                said.insert(NOTHING_HERE.to_string(), true.into());
            }
            match said.is_empty() {
                false => Ok((202, serde_json::Value::Object(said))),
                true => Ok((204, serde_json::Value::Null)),
            }
        }
        "/work/beat" => {
            let mut b: Beat = serde_json::from_slice(body)?;
            b.progress = b.progress.map(|p| p.chars().take(WHAT_MAX).collect());
            if let Some(l) = &mut b.live {
                for s in [&mut l.phase, &mut l.target].into_iter().flatten() {
                    *s = s.chars().take(WHAT_MAX).collect();
                }
            }
            let mut s = shared.lock().unwrap();
            let alive = s.leases.renew_live(b.lease, &b.worker, b.progress.clone(), b.live.take(), now);
            if let Some(k) = b.slot.filter(|_| alive) {
                s.leases.at_slot(b.lease, &b.worker, k);
            }
            s.seen(&b.worker, b.progress.unwrap_or_else(|| "working".into()), None, now);
            // (The build paused: its job pauses too, its lease kept meanwhile. The owner cancelled
            // it, `scenic job cancel`: it stops and gives the lease back.)
            let cancel = s.leases.cancel_ask(b.lease).filter(|_| alive).cloned();
            Ok((200, serde_json::json!({ "ok": alive, "pause": s.paused, "cancel": cancel })))
        }
        "/work/cancel" => {
            // A member's agent passing on its owner's `scenic job cancel` (jobrt::control::Cancel):
            // the leases told, by their worker.
            let mut c: jobrt::control::Cancel = serde_json::from_slice(body)?;
            (c.target, c.by) = (plain(&c.target, 200), plain(&c.by, WHAT_MAX));
            c.step = c.step.map(|st| plain(&st, 100));
            // (When it was asked, by the asker's clock: no later than AHEAD_S from now by this one's,
            // as a pause's.)
            c.at = c.at.min(unix_now() + AHEAD_S);
            let told = cancel_in(&mut shared.lock().unwrap(), &c);
            let told: Vec<serde_json::Value> = told
                .into_iter()
                .map(|(id, w, what)| serde_json::json!({ "lease": id, "worker": w, "what": what }))
                .collect();
            Ok((200, serde_json::json!({ "told": told })))
        }
        "/api/pause" => {
            // A Mac's ask (its menu, `scenic pause`, the map), passed on by its agent, or a page's
            // (its Pause): the build paused or going on, for every worker.
            let b: serde_json::Value = serde_json::from_slice(body)?;
            let mut pause: Option<jobrt::control::Pause> = serde_json::from_value(b["pause"].clone())?;
            // (When it was asked: an agent says, by its Mac's clock, no later than AHEAD_S from now by
            // this one's; a page or an older member doesn't, and it's now, by this Mac's: a browser's
            // clock isn't to be trusted with the order. A page's pause is by the build page.)
            let unix = unix_now();
            let at = match b["at"].as_u64().filter(|_| !caller.page) {
                Some(at) => at.min(unix + AHEAD_S),
                None => {
                    if let Some(p) = pause.as_mut() {
                        p.at = unix;
                    }
                    unix
                }
            };
            if let Some(p) = pause.as_mut() {
                p.at = p.at.min(unix + AHEAD_S);
                p.by = p.by.chars().take(WHAT_MAX).collect();
            }
            if let (Some(p), true) = (pause.as_mut(), caller.page) {
                p.by = format!("the build page ({})", caller.from);
            }
            set_pause(&mut shared.lock().unwrap(), pause, at);
            Ok((200, ok))
        }
        "/api/hold" => {
            // This Mac paused alone, or going on (docs/agent-parts.md §4.1, docs/pool.md §11):
            // `{"held": true | false}`, or another member's with `"member": <host or id>`. Asked of
            // this Mac's agent as `scenic pause --here` asks (its hold ask, the file an older CLI
            // writes too, which its control takes up the moment it lands), and answered as soon as
            // it is: `{"ok": …, "said": …}`, within a second for this Mac's own; past `HOLD_WAIT`,
            // `{"asked": true}` (another member's waits for the agent's next round).
            let b: serde_json::Value = serde_json::from_slice(body)?;
            let held = b["held"].as_bool().ok_or_else(|| anyhow::anyhow!("held: true or false"))?;
            let member = b["member"].as_str().map(|m| plain(m, 100));
            let (settings, wait) = {
                let s = shared.lock().unwrap();
                (s.settings.clone(), s.hold_wait)
            };
            let Some((home, _)) = settings else {
                return Ok((
                    503,
                    serde_json::json!({ "error": "this Mac's agent hasn't said where its folder is yet" }),
                ));
            };
            let by = if caller.page { format!("the build page ({})", caller.from) } else { caller.from.clone() };
            let ask =
                jobrt::control::request_hold(&home, member.as_deref(), held.then(|| jobrt::control::Hold::new(&by)))?;
            let t = Instant::now();
            while t.elapsed() < wait {
                if let Some(a) = jobrt::control::hold_answer(&home, &ask) {
                    return Ok((200, serde_json::json!({ "ok": a.ok, "said": a.said })));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok((202, serde_json::json!({ "asked": true })))
        }
        "/api/asked" => {
            // The owner's asks this Mac passed on that the lead refused, not yet seen
            // (crate::agent::answered; its status carries them too): `{}` reads them,
            // `{"seen": {"key": …, "at": …}}` marks one seen (the build page's Dismiss).
            let b: serde_json::Value = serde_json::from_slice(body)?;
            let Some((home, _)) = shared.lock().unwrap().settings.clone() else {
                return Ok((
                    503,
                    serde_json::json!({ "error": "this Mac's agent hasn't said where its folder is yet" }),
                ));
            };
            if let Some(s) = b.get("seen") {
                let key = s["key"].as_str().ok_or_else(|| anyhow::anyhow!("seen: a key"))?;
                let at = s["at"].as_u64().ok_or_else(|| anyhow::anyhow!("seen: when it was asked (at)"))?;
                crate::agent::answered::seen(&home, key, at);
            }
            Ok((200, serde_json::json!({ "refused": crate::agent::answered::unseen(&home) })))
        }
        "/api/settings" => {
            // The owner's settings from the build page (docs/coordinator.md §7): `{}` reads them;
            // `{"in_use": <cores> | "off"}`, `{"memory": <GB> | "off"}`, `{"room": <GB> | "off"}`,
            // `{"sweep_margin": <GB> | "off"}`, `{"nas_held": <calls> | "off"}`,
            // `{"regions_pieces": <GB> | "off"}` set this Mac's,
            // `{"nas_room": <GB> | "off"}`,
            // `{"batch_minutes": <minutes> | "off"}`, `{"overdue_factor": <times> | "off"}`,
            // `{"hold_catalog": "on" | "off"}`, `{"near_slope": "on" | "off"}` and the pool's knobs
            // (`{"nas_step": <number> | "off"}`, `{"needs_work_pct": <number> | "off"}`, … every
            // family's, jobrt::settings::bounds) the pool's (all but
            // the reserve asked of the lead with this Mac's agent's next beat), each through
            // the same function as its `scenic` command (crate::agent::settings; the sweep's margin,
            // the NAS calls held and the regions check's pieces have none). Answered with them as
            // they stand.
            use crate::agent::settings;
            let b: serde_json::Value = serde_json::from_slice(body)?;
            let Some((home, root)) = shared.lock().unwrap().settings.clone() else {
                return Ok((
                    503,
                    serde_json::json!({ "error": "this Mac's agent hasn't said where its settings lie yet" }),
                ));
            };
            let by = format!("the build page ({})", caller.from);
            let said = |k: &str| -> Result<Option<String>> {
                Ok(match &b[k] {
                    serde_json::Value::Null => None,
                    serde_json::Value::String(s) => Some(plain(s, 20)),
                    serde_json::Value::Number(n) => Some(n.to_string()),
                    _ => anyhow::bail!("{k}: a number or \"off\""),
                })
            };
            if let Some(v) = said("in_use")? {
                let n = match v.as_str() {
                    "off" => None,
                    v => Some(v.parse::<u32>().map_err(|_| anyhow::anyhow!("in_use: cores or \"off\", not {v}"))?),
                };
                settings::set_in_use(&home, n, &by)?;
            }
            if let Some(v) = said("memory")? {
                settings::set_memory(&home, &v, &by)?;
            }
            if let Some(v) = said("room")? {
                settings::set_room(&home, &v, &by)?;
            }
            if let Some(v) = said("sweep_margin")? {
                settings::set_sweep_margin(&home, &v, &by)?;
            }
            if let Some(v) = said("nas_held")? {
                settings::set_nas_held(&home, &v, &by)?;
            }
            if let Some(v) = said("regions_pieces")? {
                settings::set_regions_pieces(&home, &v, &by)?;
            }
            if let Some(v) = said("nas_room")? {
                let root =
                    root.as_ref().ok_or_else(|| anyhow::anyhow!("the NAS is away: its reserve can't be set now"))?;
                settings::set_nas_room(root, &v, &by)?;
            }
            if let Some(v) = said("batch_minutes")? {
                settings::set_batch(&home, &v, &by)?;
            }
            if let Some(v) = said("overdue_factor")? {
                settings::set_overdue(&home, &v, &by)?;
            }
            for (key, name) in [("hold_catalog", asks::HOLD_CATALOG), ("near_slope", asks::NEAR_SLOPE)] {
                if let Some(v) = said(key)? {
                    settings::set_switch(&home, name, &v, &by)?;
                }
            }
            // (The knobs, by their names with `_`: `nas_step`, `needs_work_pct`, …)
            for name in jobrt::settings::bounds().map(|k| k.name) {
                if let Some(v) = said(&name.replace('-', "_"))? {
                    settings::set_knob(&home, name, &v, &by)?;
                }
            }
            let mut v = settings::view(&home, root.as_ref());
            v["mac"] = store::sys::host().into();
            Ok((200, v))
        }
        "/api/act" => {
            // A build page's ask (docs/pool.md §11): cancel a job
            // (`{"cancel": {"target": …, "step": …}}`) or try a failed target again now
            // (`{"retry": {…}}`), for its agent to act on (the lead's: a member's port sends its page here).
            let b: serde_json::Value = serde_json::from_slice(body)?;
            let by = format!("the build page ({})", caller.from);
            let one = |v: &serde_json::Value| -> Result<(String, Option<String>)> {
                let target =
                    v["target"].as_str().filter(|t| !t.is_empty()).ok_or_else(|| anyhow::anyhow!("a target"))?;
                Ok((plain(target, 200), v["step"].as_str().map(|st| plain(st, 100))))
            };
            let act = match (b.get("cancel"), b.get("retry")) {
                (Some(c), None) => {
                    let (target, step) = one(c)?;
                    crate::pool::driver::Act::Cancel(jobrt::control::Cancel {
                        target,
                        step,
                        rerun_after_update: false,
                        by,
                        at: unix_now(),
                    })
                }
                (None, Some(r)) => {
                    let (target, step) = one(r)?;
                    crate::pool::driver::Act::Retry(jobrt::control::Retry { target, step, by, at: unix_now() })
                }
                _ => anyhow::bail!("{{\"cancel\": {{\"target\": …}}}} or {{\"retry\": {{\"target\": …}}}}"),
            };
            shared.lock().unwrap().page_acts.push(act);
            Ok((200, ok))
        }
        "/pool/beat" => {
            // A member's beat listing the leases it holds (docs/coordination.md §6.1, `held`).
            let mut b: held::Beat = serde_json::from_slice(body)?;
            anyhow::ensure!(!b.member.is_empty() && b.member.len() <= 120, "a beat names its member");
            // (Its jobs' spans kept off the lock: jobspans, a file each.)
            let chunks = std::mem::take(&mut b.spans);
            let spans = shared.lock().unwrap().jobspans.clone();
            let acks = match spans {
                Some(j) if !chunks.is_empty() => j.take(chunks),
                _ => Vec::new(),
            };
            let mut s = shared.lock().unwrap();
            let a = held::Answer { spans: acks, ..held::beat(&mut s, &b) };
            Ok((200, serde_json::to_value(a)?))
        }
        "/pool/view" => {
            // Every Mac's page data (docs/coordination.md step 4), from memory.
            // (Its agent's status read off the lock: a busy disk never holds the coordinator.)
            let ask: ViewAsk = serde_json::from_slice(body).unwrap_or_default();
            let dir = shared.lock().unwrap().dir.clone();
            let status = status_beside(&dir, ask.status_at);
            Ok((200, pool_view(&shared.lock().unwrap(), status)))
        }
        p @ (crate::agent::gc::CHUNK
        | crate::agent::gc::GONE
        | crate::agent::gc::ORPHANS
        | crate::agent::gc::REMOVING) => {
            // The `gc` job's asks of GC's queue (crate::agent::gc::Lead, docs/storage.md, GC): every
            // name it removes marked deleted first (written and fsynced), the newest lease granted
            // now its, so the merge refuses a hand-off of an older lease bringing one from then on;
            // each checked against its holders as of now.
            let (q, feed, oldest_lease, lease, now, newest_pass) = {
                let s = shared.lock().unwrap();
                let oldest = s.leases.all(s.now()).iter().map(|l| l.granted_at).min();
                let newest_pass = newest_pass_of(&s);
                (
                    s.gc.clone(),
                    s.maplog.clone(),
                    oldest,
                    crate::agent::gcqueue::lease(newest_lease(&s)),
                    s.wall_s(),
                    newest_pass,
                )
            };
            let (Some(q), Some(feed)) = (q, feed) else {
                return Ok((
                    503,
                    serde_json::json!({ "error": "no GC queue here: not the lead, or its map's log not open" }),
                ));
            };
            let cursors = feed.cursors();
            let holders = store::map::gc::Holders { cursors: &cursors, oldest_lease, now };
            let answer = match p {
                crate::agent::gc::CHUNK => {
                    // The next chunk (a dry run's: every name due, nothing marked), and the
                    // folders and the newest pass the orphan sweep lists (by the merged records).
                    let b: GcChunk = serde_json::from_slice(body)?;
                    let take = |n: &str| crate::agent::gc::by_the_queue(n, newest_pass.as_deref());
                    let names =
                        if b.dry { Ok(q.due_by(&holders, &take)) } else { q.chunk(&holders, lease, b.max, &take) };
                    names.map(
                        |names| serde_json::json!({ "names": names, "tops": q.tops(), "newest_pass": newest_pass }),
                    )
                }
                crate::agent::gc::GONE => {
                    let b: GcGone = serde_json::from_slice(body)?;
                    q.gone(&b.gone, &b.released, now, lease).map(|()| serde_json::json!({}))
                }
                crate::agent::gc::ORPHANS => {
                    let b: GcRemoving = serde_json::from_slice(body)?;
                    q.orphans(&b.names, now).map(|n| serde_json::json!({ "queued": n }))
                }
                _ => {
                    // A sweep's names by its own rules (the gate's copies): those held answered.
                    let b: GcRemoving = serde_json::from_slice(body)?;
                    q.removing(&b.names, &holders, lease).map(|held| serde_json::json!({ "held": held }))
                }
            };
            match answer {
                Ok(v) => Ok((200, v)),
                Err(e) => Ok((503, serde_json::json!({ "error": format!("{e:#}") }))),
            }
        }
        "/pool/release" => {
            // The owner's release of a member's leases (`scenic pool release <member>`).
            let v: serde_json::Value = serde_json::from_slice(body)?;
            let member = v["member"].as_str().unwrap_or_default();
            anyhow::ensure!(!member.is_empty(), "a release names its member");
            let mut s = shared.lock().unwrap();
            let gone = held::release(&mut s, member);
            Ok((200, serde_json::json!({ "released": gone.iter().map(|l| l.what()).collect::<Vec<_>>() })))
        }
        "/pool/hold" => {
            // Another Mac's pause, or its own, from a member's agent (crate::coord::asks).
            let a: asks::HoldAsk = serde_json::from_slice(body)?;
            let mut s = shared.lock().unwrap();
            if s.keep.store().is_none() {
                return Ok((503, serde_json::json!({ "error": NO_STORE })));
            }
            take_ask(&mut s, &asks::Ask::Hold(a.clone()))?;
            Ok((200, serde_json::json!({ "hold": s.asks.holds.get(&a.member) })))
        }
        "/pool/settings" => {
            // A setting set from a member's agent (`{"name", "value", "by", "at"}`), or none asked:
            // the settings as kept (crate::coord::asks).
            let v: serde_json::Value = serde_json::from_slice(body)?;
            let mut s = shared.lock().unwrap();
            if v.get("name").is_some() {
                let a: asks::SettingAsk = serde_json::from_value(v)?;
                if s.keep.store().is_none() {
                    return Ok((503, serde_json::json!({ "error": NO_STORE })));
                }
                take_ask(&mut s, &asks::Ask::Setting(a))?;
            }
            Ok((200, serde_json::to_value(&s.asks.settings)?))
        }
        "/pool/mail" => {
            // A member's messages to this Mac's member (docs/pool.md §9): taken only by the member
            // they're to, into its store and on its disk before the answer; else refused (kept queued).
            let p: inbox::Post = serde_json::from_slice(body)?;
            let (me, inbox) = {
                let s = shared.lock().unwrap();
                (s.pool_member.clone(), s.inbox.clone())
            };
            match (me, inbox) {
                (Some(me), Some(i)) if me == p.to => {
                    anyhow::ensure!(p.msgs.len() <= inbox::KEPT, "at most {} messages a post", inbox::KEPT);
                    Ok((200, serde_json::json!({ "took": i.put(&p.from, p.msgs)? })))
                }
                _ => Ok((409, serde_json::json!({ "error": "not this member's mail" }))),
            }
        }
        "/pool/budget/take" => {
            // A batch of the Wikimedia budget for a member's proxy (crate::coord::budgets), from
            // memory.
            let v: serde_json::Value = serde_json::from_slice(body)?;
            let class = v["class"]
                .as_str()
                .and_then(jobrt::budget::Class::named)
                .ok_or_else(|| anyhow::anyhow!("{{\"class\": \"wiki\" | \"query\"}}"))?;
            Ok((200, serde_json::to_value(budgets::take(&mut shared.lock().unwrap(), class)?)?))
        }
        "/pool/budget/hold" => {
            // A 429 a member's proxy was told: every class held.
            let v: serde_json::Value = serde_json::from_slice(body)?;
            let secs = v["s"].as_u64().ok_or_else(|| anyhow::anyhow!("{{\"s\": <seconds>}}"))?;
            Ok((200, serde_json::json!({ "until_ms": budgets::hold(&mut shared.lock().unwrap(), secs)? })))
        }
        p if p.starts_with("/pool/lease/") => {
            // A NAS writer's lease for a member's job, through its proxy (`/pool/lease/<name>`,
            // jobrt::budget::lease): in the store before the answer.
            let name = &p["/pool/lease/".len()..];
            let v: serde_json::Value = serde_json::from_slice(body)?;
            let op = v["op"]
                .as_str()
                .and_then(jobrt::budget::LeaseOp::named)
                .ok_or_else(|| anyhow::anyhow!("{{\"op\": \"take\" | \"renew\" | \"release\", …}}"))?;
            let (by, token) = (v["by"].as_str().unwrap_or_default(), v["token"].as_str().unwrap_or_default());
            let said = budgets::lease(&mut shared.lock().unwrap(), name, op, by, token)?;
            Ok((200, serde_json::to_value(said)?))
        }
        "/pool/progress/release" => {
            // The owner's release of a member's resume progress (`scenic pool release <member>
            // <job>`): what it released.
            let v: serde_json::Value = serde_json::from_slice(body)?;
            let (member, job) = (v["member"].as_str().unwrap_or_default(), v["job"].as_str().unwrap_or_default());
            anyhow::ensure!(!member.is_empty() && !job.is_empty(), "{{\"member\": …, \"job\": …}}");
            let mut s = shared.lock().unwrap();
            Ok((200, serde_json::json!({ "said": budgets::release(&mut s, member, job)? })))
        }
        "/pool/handoff" => {
            // A member's job's hand-off (docs/coordination.md step 6, crate::coord::handoffs): into
            // its store, on its disk before the answer; refused while its agent hasn't attached it.
            let e: crate::pool::Entry =
                serde_json::from_value(serde_json::from_slice::<serde_json::Value>(body)?["entry"].take())?;
            let h = shared.lock().unwrap().handoffs.clone();
            match h {
                Some(h) => Ok((200, serde_json::json!({ "taken": h.put(e)? }))),
                None => Ok((409, serde_json::json!({ "error": "this coordinator takes no hand-offs" }))),
            }
        }
        "/api/inputs" => {
            // The build page's Accept and Accept All on a held unit's banner (docs/inputs.md §4.5):
            // `{"unit": <unit>, "accept": [<finding id>…]}` or `{"unit": <unit>, "all": true}`,
            // written by this Mac's agent (warnings alone: errors have no Accept).
            let b: serde_json::Value = serde_json::from_slice(body)?;
            let unit = b["unit"]
                .as_str()
                .filter(|u| u.len() <= 64 && inputs::inputs::valid_unit(u))
                .ok_or_else(|| anyhow::anyhow!("{{\"unit\": <unit>, \"accept\": [<id>…] | \"all\": true}}"))?;
            let accept: Vec<String> = b["accept"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|i| i.as_str().filter(|i| inputs::inputs::valid_id(i)).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let all = b["all"].as_bool() == Some(true);
            // (And a member's agent's word that the inputs folders or acceptances changed, `check`, so
            // they're listed now; or its owner's ask to forget a z6 tile's records, `forget`: not a
            // page's.)
            let check = b["check"].as_bool() == Some(true);
            let full = check && b["full"].as_bool() == Some(true);
            let forget = b["forget"].as_bool() == Some(true) && !caller.page;
            anyhow::ensure!(all || !accept.is_empty() || check || forget, "nothing to accept");
            let by = if caller.page {
                format!("the build page ({})", caller.from)
            } else {
                format!("a member ({})", caller.from)
            };
            shared.lock().unwrap().inputs_asks.push(inputs::inputs::Ask {
                unit: unit.to_string(),
                accept,
                all,
                check,
                full,
                forget,
                by,
                at: unix_now(),
                ..Default::default()
            });
            Ok((200, ok))
        }
        "/work/done" => {
            let mut d: Done = serde_json::from_slice(body)?;
            // Its timings kept, whatever became of its lease (by who ran it, as the lease says).
            if let Some(t) = d.timings.take() {
                let job = t.job.or_else(|| shared.lock().unwrap().leases.job_of(d.lease));
                keep_timings(shared, &jobrt::timings::RunRec { host: d.worker.clone(), job, ..t });
            }
            let mut s = shared.lock().unwrap();
            let Some(l) = s.leases.get(d.lease, &d.worker, now).cloned() else {
                // Its work was offered again (or done by another): this one's hand-off is dropped,
                // but for the raw tiles' archives it put on the NAS (the NAS's own tiles, whatever
                // became of the lease: their names kept, `raw_again`).
                drop(s);
                raw_again(journal, d.handoff.as_ref());
                return Ok((410, serde_json::json!({ "error": "that lease is gone" })));
            };
            match &l.work {
                Work::Job { step, targets } => {
                    let h = d.handoff.unwrap_or_default();
                    // (Its member wrote it to the pool's journal itself, which the lead's merge
                    // checks as any entry: here only that what it says it did is its lease's, its
                    // step any, a job of no targets of its own done with none.)
                    let pooled = d.journaled && s.leases.epoch > 0;
                    // Refused (422): the worker gives the lease back as failed, and drops the work
                    // (but for its raw tiles' archives, as above).
                    if let Err(e) = if pooled {
                        check_pooled(&h, step, targets)
                    } else {
                        check_handoff(s.the_plan, &h, step, targets)
                    } {
                        // (From a worker on a newer app than this Mac's, whose step may save what
                        // this one's doesn't know of: its lease ends, not held against its targets.)
                        if s.workers
                            .get(&d.worker)
                            .is_some_and(|w| !s.app.is_empty() && w.app.as_deref() != Some(s.app.as_str()))
                        {
                            s.leases.finish(d.lease, &d.worker, now);
                            s.save_leases();
                        }
                        drop(s);
                        raw_again(journal, Some(&h));
                        return Ok((422, serde_json::json!({ "error": format!("{e:#}") })));
                    }
                    // Its lease ended and its z6 tiles kept out of offers now (those it did: a job paused
                    // at a safe point did some), then the journal written without the lock (a whole
                    // file, flushed); put back if that fails.
                    s.leases.finish(d.lease, &d.worker, now);
                    let lease_targets = targets;
                    let targets: Vec<(String, String)> = h.done.as_ref().map(|d| d.1.clone()).unwrap_or_default();
                    for (t, k) in &targets {
                        s.done.insert((step.clone(), t.clone()), k.clone());
                        s.done_by.insert((step.clone(), t.clone()), (l.job(), d.worker.clone()));
                        s.failed.remove(&(d.worker.clone(), cost_key(step, t)));
                    }
                    // (Failed after these: those it failed on, else the rest, held against the
                    // worker, as a failure's.)
                    if d.failed {
                        let left: Vec<&String> =
                            lease_targets.iter().filter(|t| !targets.contains(t)).map(|t| &t.0).collect();
                        let held = held_of(&left, &d.failed_on);
                        for t in &held {
                            let e = s.failed.entry((d.worker.clone(), cost_key(step, t))).or_insert((now, 0));
                            *e = (now, e.1 + 1);
                        }
                        s.job_failed(&d.worker, step, &held, &d.excused);
                    }
                    // (Its member wrote it to the pool's journal itself: nothing journaled here. Not
                    // while this coordinator's pool is off (switched off with the member's job
                    // under way): journaled, to be merged as any hand-off is.)
                    drop(s);
                    let wrote =
                        if pooled { Ok(()) } else { buildstore::handoff::write(&journal.join(folder(&d.worker)), &h) };
                    if let Err(e) = wrote {
                        let mut s = shared.lock().unwrap();
                        for (t, _) in &targets {
                            s.done.remove(&(step.clone(), t.clone()));
                            s.done_by.remove(&(step.clone(), t.clone()));
                        }
                        s.save_leases();
                        return Err(e.context("journal the hand-off"));
                    }
                    s = shared.lock().unwrap();
                    let by = d.worker.clone();
                    s.add_costs(
                        d.costs
                            .into_iter()
                            .filter(|(u, _)| targets.iter().any(|t| *u == cost_key(step, &t.0)))
                            .map(|(u, c)| (u, Cost { job: c.job.or(Some(l.job())), ..c })),
                        &by,
                    );
                    // (What the lease's targets took at least, those it didn't finish too.)
                    let floors: Vec<(String, Floor)> = d
                        .floors
                        .into_iter()
                        .filter(|(u, _)| lease_targets.iter().any(|t| *u == cost_key(step, &t.0)))
                        .collect();
                    s.add_floors(&floors);
                    let disks: Vec<(String, u64)> = d
                        .disks
                        .into_iter()
                        .filter(|(u, _)| {
                            lease_targets.iter().any(|t| *u == cost_key(step, &t.0))
                                || (lease_targets.is_empty() && crate::agent::memguard::step_of_key(u) == step)
                        })
                        .collect();
                    s.add_disks(&disks);
                    s.add_job_disk(step, d.job_disk_mb);
                    // (A fill only of a job that did all its targets: a paused one's run isn't its fill.)
                    if lease_targets.iter().all(|t| targets.contains(t)) {
                        let ts: Vec<String> = lease_targets.iter().map(|t| t.0.clone()).collect();
                        s.note_fill(step, &ts, d.job_disk_mb);
                    }
                    s.save_leases();
                    s.save_costs();
                    // (Its job's run, from its start: its lease may be younger, `Lease::ran`.)
                    let secs = l.ran(now).as_secs_f64();
                    let e = history::Event {
                        worker: Some(d.worker.clone()),
                        job: Some(l.job()),
                        step: Some(step.clone()),
                        targets: targets.iter().map(|t| t.0.clone()).collect(),
                        secs: Some(secs.round()),
                        ok: Some(!d.failed),
                        // (Paused after some of its lease's targets: its time is theirs and the rest's.)
                        partial: !d.failed && !lease_targets.iter().all(|t| targets.contains(t)),
                        failed: if d.failed { d.failed_on.clone() } else { Vec::new() },
                        excused: if d.failed { d.excused.clone() } else { String::new() },
                        ..history::Event::new("done")
                    };
                    let e = history::Event { left: s.leases.take_left(l.id, now), ..l.noted(e, now) };
                    s.note(e);
                }
                Work::Task { id } => {
                    let kind = s.tasks.kind_of(*id);
                    let unit = match s.tasks.done(d.lease, &d.worker, d.outputs, d.removed, d.secs, d.peak_mb, now) {
                        Ok(u) => u,
                        Err(e) => return Ok((422, serde_json::json!({ "error": format!("{e:#}") }))),
                    };
                    // One kept to measure its worker (the job ran it itself): its pace, and no more.
                    let measured = s.tasks.by_id.get(id).and_then(|t| t.measuring.zip(t.wall_s));
                    if let Some((here_s, wall_s)) = measured {
                        s.tasks.note_pace(&d.worker, &kind, wall_s, here_s);
                        s.tasks.close(*id);
                        eprintln!(
                            "coordinator: {} took {wall_s:.0} s for a {kind} this Mac took {here_s:.0} s for",
                            d.worker
                        );
                    }
                    // What its z6 tile's task takes, for the next time it's offered: of the way its
                    // kind runs now (`cost_version`).
                    if let Some(u) = &unit {
                        let v = s.the_plan.cost_version(&kind);
                        s.costs.insert(
                            task_cost_key(&kind, u),
                            Cost {
                                peak_mb: d.peak_mb,
                                secs: d.secs as u64,
                                worker: Some(d.worker.clone()),
                                job: Some(l.job()),
                                v,
                                ..Default::default()
                            },
                        );
                        s.needs_rev += 1;
                        s.save_costs();
                    }
                    s.leases.finish(d.lease, &d.worker, now);
                    s.history.add(history::Event {
                        worker: Some(d.worker.clone()),
                        job: Some(l.job()),
                        step: Some(kind),
                        targets: unit.into_iter().collect(),
                        secs: Some(d.secs.round()),
                        ok: Some(true),
                        ..history::Event::new("task")
                    });
                }
            }
            s.workers.get_mut(&d.worker).map(|w| w.done += 1);
            s.seen(&d.worker, format!("finished {}", l.what()), None, now);
            eprintln!("coordinator: {} finished {}", d.worker, l.what());
            Ok((200, ok))
        }
        "/work/fail" => {
            let mut f: Fail = serde_json::from_slice(body)?;
            f.error = f.error.chars().take(WHY_MAX).collect();
            let mut s = shared.lock().unwrap();
            let Some(l) = s.leases.finish(f.lease, &f.worker, now) else {
                return Ok((410, serde_json::json!({ "error": "that lease is gone" })));
            };
            let kind = match &l.work {
                Work::Task { id } => s.tasks.kind_of(*id),
                Work::Job { .. } => String::new(),
            };
            match &l.work {
                Work::Job { step, targets } => {
                    if !f.interrupted {
                        let all: Vec<&String> = targets.iter().map(|t| &t.0).collect();
                        let held = held_of(&all, &f.failed_on);
                        for t in &held {
                            let e = s.failed.entry((f.worker.clone(), cost_key(step, t))).or_insert((now, 0));
                            *e = (now, e.1 + 1);
                        }
                        s.job_failed(&f.worker, step, &held, &f.excused);
                    }
                    // (What its targets took at least: a job stopped past its Mac's limit.)
                    let floors: Vec<(String, Floor)> = f
                        .floors
                        .iter()
                        .filter(|(u, _)| targets.iter().any(|t| *u == cost_key(step, &t.0)))
                        .cloned()
                        .collect();
                    let disks: Vec<(String, u64)> = f
                        .disks
                        .iter()
                        .filter(|(u, _)| {
                            targets.iter().any(|t| *u == cost_key(step, &t.0))
                                || (targets.is_empty() && crate::agent::memguard::step_of_key(u) == step)
                        })
                        .cloned()
                        .collect();
                    if s.add_floors(&floors) | s.add_disks(&disks) | s.add_job_disk(step, f.job_disk_mb) {
                        s.save_costs();
                    }
                    s.save_leases();
                }
                Work::Task { .. } => {
                    if let (Some(id), Some(peak)) = (
                        s.tasks.fail_how(f.lease, &f.worker, &f.error, f.oom_mb, f.interrupted),
                        f.oom_mb.filter(|_| !f.interrupted),
                    ) {
                        // Out of memory at `peak`: it takes more than that, next time too.
                        if let Some(u) =
                            s.tasks.by_id.get(&id).and_then(|t| t.spec["unit"].as_str().map(str::to_string))
                        {
                            // (A cost of another way of its kind says nothing of it: replaced.)
                            let v = s.the_plan.cost_version(&kind);
                            let c = s.costs.entry(task_cost_key(&kind, &u)).or_default();
                            if c.v != v {
                                *c = Cost { v, ..Default::default() };
                            }
                            c.peak_mb = c.peak_mb.max(peak + peak / 4);
                            s.needs_rev += 1;
                            s.save_costs();
                        }
                    }
                }
            }
            if !f.interrupted {
                s.workers.get_mut(&f.worker).map(|w| w.failed += 1);
            }
            let why: String = f.error.chars().take(300).collect();
            let e = match &l.work {
                Work::Job { step, targets } => history::Event {
                    step: Some(step.clone()),
                    targets: targets.iter().map(|t| t.0.clone()).collect(),
                    failed: if f.interrupted { Vec::new() } else { f.failed_on.clone() },
                    excused: if f.interrupted { String::new() } else { f.excused.clone() },
                    ..history::Event::new("fail")
                },
                // (A task given back, not failed: "task-back", #703.)
                Work::Task { .. } => history::Event {
                    step: Some(kind.clone()),
                    ..history::Event::new(if f.interrupted { "task-back" } else { "task-fail" })
                },
            };
            let note = if f.interrupted { format!("stopped: {why}") } else { why.clone() };
            let back = e.kind == "task-back";
            let e = history::Event {
                worker: Some(f.worker.clone()),
                job: Some(l.job()),
                secs: Some(l.ran(now).as_secs_f64().round()),
                ok: (!back).then_some(false),
                note: if back { why.clone() } else { note },
                ..e
            };
            // (A job stopped short says how far it got: the forecast's time for what is left of it.)
            s.note(if back { e } else { l.stopped(e) });
            let how = if f.interrupted { "gave back" } else { "failed" };
            s.seen(&f.worker, format!("{how} {}: {why}", l.what()), None, now);
            eprintln!("coordinator: {} {how} {}: {why}", f.worker, l.what());
            Ok((200, ok))
        }
        "/api/swarm" => {
            // (In the pool, from this Mac's pageview, the lead's view; none yet, not ready. The
            // history's parts from this coordinator's memory, in and out of the pool.)
            // (The pause, from the lead's memory: its NAS mirror waits for the agent's next loop,
            // many seconds on a busy lead.)
            // (Its forecast, the lead's agent's as it handed it (`PageFiles`): the status's, about a
            // forecast's `EVERY` old plus the next run's time, the same `at` as `/api/tocome`'s.)
            let (pv, own, forecast) = {
                let s = shared.lock().unwrap();
                (s.pageview.clone().filter(|p| p.active()), s.paused.clone(), s.page.forecast.clone())
            };
            if let Some(p) = pv {
                return Ok(p.swarm(forecast.as_deref()).map_or_else(not_ready, |mut a| {
                    a["pause"] = serde_json::to_value(own).unwrap_or_default();
                    history_swarm(shared, a["now"].as_u64().unwrap_or(0), &mut a);
                    (200, a)
                }));
            }
            // The whole build at a glance, for the build page: the lead's heartbeat (its
            // agent's status, written each loop beside this folder: its job, the checklist to the
            // end, the forecast, the regions, its members), the leases, the workers, the tasks and
            // the history's hours.
            let mut a = {
                let s = shared.lock().unwrap();
                let agent: serde_json::Value = s
                    .dir
                    .parent()
                    .and_then(|h| std::fs::read(h.join("status.json")).ok())
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or(serde_json::Value::Null);
                // Each lease (whose, what, for how long, what it last said and how far, since its
                // last beat and until it lapses), each worker (and for one that does the shared
                // steps, how the work offered fits it), the tasks by state: `view_of`, its times as
                // ages.
                let view = view_of(&s);
                let unix =
                    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let (leases, workers) = ages(&view, unix);
                serde_json::json!({ "now": unix, "pause": s.paused, "agent": agent, "leases": leases, "workers": workers, "tasks": view["tasks"], "app": s.app })
            };
            history_swarm(shared, a["now"].as_u64().unwrap_or(0), &mut a);
            Ok((200, a))
        }
        "/api/history" => {
            // What happened after event `since` (the oldest first, at most `max`, 500 by default),
            // from this coordinator's memory; with `{"data": true}` (publishing's times on another
            // Mac, crate::pubtimes) each event's `data` too, from its file.
            let b: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let since = b["since"].as_u64().unwrap_or(0);
            let max = b["max"].as_u64().map_or(500, |m| m.min(5000)) as usize;
            Ok((200, history_answer(shared, since, max, b["data"].as_bool() == Some(true))))
        }
        "/api/live" => {
            // This Mac's measures over time (crate::agent::live): a window, or the points since.
            let a: crate::agent::live::Ask = serde_json::from_slice(body).unwrap_or_default();
            let live = shared.lock().unwrap().live.clone();
            let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            Ok(live.map_or_else(not_ready, |l| (200, l.answer(&a, unix))))
        }
        "/api/catalogs" => {
            // The build page's Catalogues map (crate::agent::cataloguesview): the catalogues after
            // `after` as read so far (its reader started, the folder listed again, when due), with
            // the times of `steps`' own outputs (a solo's) when asked.
            #[derive(serde::Deserialize, Default)]
            struct Ask {
                after: Option<u64>,
                #[serde(default)]
                steps: Vec<String>,
            }
            let a: Ask = serde_json::from_slice(body).unwrap_or_default();
            let cv = shared.lock().unwrap().catalogues.clone();
            Ok(cv.map_or_else(not_ready, |cv| (200, cv.ask(a.after, &a.steps))))
        }
        "/api/built" => {
            // The build page's map's finished tiles (crate::agent::builtview): every tile target the
            // build's keys record, by step, as last read.
            let bv = shared.lock().unwrap().built.clone();
            Ok(bv.map_or_else(not_ready, |bv| (200, bv.ask())))
        }
        "/api/tocome" => {
            // Every Mac's tiles to come in the lead's last forecast (crate::agent::forecast::ToCome):
            // the build page's map's queue, asked once a forecast.
            // None made (a member's, or the lead's before its first): 200 with why (`making`), not
            // an error: the page asks the lead, or waits.
            // With the history's `epoch`, the numbering its `after` is in: this coordinator's
            // history's, the page's.
            // The one of the forecast the page read (`{"at"}`, its status's: task #836), the last or
            // the one before; else the last.
            let b: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let at = b["at"].as_u64();
            let (tc, epoch) = {
                let s = shared.lock().unwrap();
                let tc = [&s.tocome, &s.tocome_before]
                    .into_iter()
                    .flatten()
                    .find(|t| Some(t.at) == at)
                    .or(s.tocome.as_ref())
                    .cloned();
                (tc, history_epoch(&s))
            };
            Ok(tc.map_or_else(
                || making("this Mac has made no forecast yet"),
                |t| {
                    let mut a = t.answer();
                    a["epoch"] = epoch.into();
                    (200, a)
                },
            ))
        }
        "/api/regions" => {
            // With `steps`: each region's targets built of all by step, as this Mac's agent last
            // counted them (the lead's, or out of the pool; asked again: counted while asked).
            let b: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            if b["steps"].as_bool() == Some(true) {
                let mut sh = shared.lock().unwrap();
                sh.region_steps_asked = Some(Instant::now());
                return Ok(sh.region_steps.clone().map_or_else(
                    || making("this Mac's agent is counting the regions' steps"),
                    |v| (200, (*v).clone()),
                ));
            }
            // The build page's regions (crate::agent::regionsview): in the pool, the lead's as this
            // Mac read them; out of it, this Mac's agent's.
            let pv = shared.lock().unwrap().pageview.clone().filter(|p| p.active());
            let v = match pv {
                Some(p) => p.regions(),
                None => shared.lock().unwrap().regions.clone(),
            };
            let Some(v) = v else { return Ok(making("this Mac's agent is reading the regions")) };
            // A page that has this version's outlines (`have`: its version) is answered without
            // them: they change only with the version (the regions' outlines and which are
            // enabled), and the page asks again with each new catalogue (its sizes), as often as
            // each poll while the lead publishes.
            if b["have"].as_str().is_some_and(|h| v["version"].as_str() == Some(h)) {
                let mut a = serde_json::Map::new();
                for (k, x) in v.as_object().into_iter().flatten() {
                    let x = match (k.as_str(), x.as_array()) {
                        ("regions", Some(rs)) => rs
                            .iter()
                            .map(|r| {
                                let mut r = r.as_object().cloned().unwrap_or_default();
                                r.remove("fill");
                                r.remove("edge");
                                serde_json::Value::Object(r)
                            })
                            .collect(),
                        _ => x.clone(),
                    };
                    a.insert(k.clone(), x);
                }
                return Ok((200, serde_json::Value::Object(a)));
            }
            Ok((200, (*v).clone()))
        }
        "/api/steps" => {
            // The steps table (crate::agent::steps, docs/pipeline.md): every step's and task's row
            // and the stages, for the page's words and colours (read once a load).
            let the_plan = shared.lock().unwrap().the_plan;
            Ok((200, the_plan.table_json()))
        }
        "/api/redo" => {
            // The owner's ask to build `step`'s finished `targets` again (`scenic redo`, with the
            // build's key; crate::agent::redo): kept by this Mac's agent, which runs it as a job of
            // its own. Its number answered, and the last lease granted before it (`after`: its job's
            // lease is later, so `scenic redo --run` knows its merge from an earlier job's). (Never a
            // page's: the gate lets only the key through.)
            let b: serde_json::Value = serde_json::from_slice(body)?;
            let targets: Vec<String> = b["targets"]
                .as_array()
                .map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            let (step, targets) = crate::agent::redo::checked(b["step"].as_str().unwrap_or(""), &targets)?;
            let by = b["by"].as_str().unwrap_or("").chars().take(100).collect();
            let mut s = shared.lock().unwrap();
            // (Its number unique in this coordinator: ms, one more than the last.)
            let n = (unix_now() * 1000).max(s.redo_asks.iter().map(|a| a.n + 1).max().unwrap_or(0));
            s.redo_asks.push(crate::agent::redo::Ask { n, step, targets, by });
            // (The lease's epoch under the key `term`, as `scenic redo` of every app reads it.)
            let after = jobrt::jobid::JobId { epoch: s.leases.epoch, n: s.leases.next() - 1 };
            Ok((200, serde_json::json!({ "n": n, "after": { "term": after.epoch, "n": after.n } })))
        }
        "/api/floors" => {
            // The targets' floors (crate::agent::memguard), cleared (`{"clear": true}`, of a `step`,
            // of its `target`) first when asked: `scenic pool floors`.
            let b: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let mut s = shared.lock().unwrap();
            let (n, d) = (s.floors.len(), s.disks.len());
            let floors =
                floors_cleared(&mut s, b["clear"].as_bool() == Some(true), b["step"].as_str(), b["target"].as_str());
            // (What the clear took out of this coordinator's memory, for the CLI to say.)
            let cleared = serde_json::json!({ "floors": n - floors.len(), "disks": d - s.disks.len() });
            Ok((200, serde_json::json!({ "floors": floors, "disks": s.disks, "cleared": cleared })))
        }
        "/api/needs" => {
            // Each step's model of what its jobs need as this coordinator holds it now
            // (crate::needs::model_table: its measures, the Macs' speeds, the jobs' records, the
            // pool's tuning), and where each step's memory peaks (its timings log's last 20 timed
            // runs, jobrt::timings::peak_holders): `scenic pool needs` (task #1510).
            let (table, dir) = {
                let s = shared.lock().unwrap();
                (crate::needs::model_table(&s.book()), s.dir.clone())
            };
            let runs = jobrt::timings::read_log(&dir.join("timings.jsonl"));
            let peaks = jobrt::timings::peak_text(&jobrt::timings::peak_holders(&runs, 20));
            Ok((200, serde_json::json!({ "table": table, "peaks": peaks })))
        }
        "/api/timings" => {
            // The runs' timings kept (jobrt::timings), the last `last` of each kind (or of `kind`):
            // `scenic timings` on another Mac.
            let b: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
            let last = b["last"].as_u64().map_or(20, |m| m.min(500)) as usize;
            let dir = shared.lock().unwrap().dir.clone();
            Ok((
                200,
                serde_json::json!({ "runs": jobrt::timings::last_runs(&jobrt::timings::read_log(&dir.join("timings.jsonl")), b["kind"].as_str(), last) }),
            ))
        }
        p if p.starts_with("/task/") && !local => anyhow::bail!("{p} is for this Mac's jobs"),
        "/task/offer" => {
            let mut o: task::Offer = serde_json::from_slice(body)?;
            let s = shared.lock().unwrap();
            // What its z6 tile's task took last time, the way its kind runs now (`cost_version`; a
            // worker's measure, with some room), in place of the job's figure; else what its kind's
            // measured runs say of it (crate::needs: its neighbours', a fit, its kind's 90th
            // percentile; task #979), never under the job's figure (a bldtile task's its files). A
            // kind never measured: the job's figure, and a worker running out of memory says what
            // it took (`fail_how`).
            let unit = o.spec["unit"].as_str().map(str::to_string);
            let v = s.the_plan.cost_version(&o.kind);
            if let Some(c) = unit
                .as_ref()
                .and_then(|u| s.costs.get(&task_cost_key(&o.kind, u)))
                .filter(|c| c.peak_mb > 0 && c.v == v)
            {
                o.mem_mb = c.peak_mb + c.peak_mb / 10;
            } else if let Some(u) = &unit {
                let (mb, from) = s.book().mem(&o.kind, u, 0, 0);
                if from != crate::needs::From::Table {
                    o.mem_mb = o.mem_mb.max(mb);
                }
            }
            // (Its inputs cloned outside the lock: off APFS, a copy, which takes time.)
            let dir = s.tasks.dir().to_path_buf();
            drop(s);
            let o = task::stage(&dir, o)?;
            let id = shared.lock().unwrap().tasks.offer(o, now)?;
            Ok((200, serde_json::json!({ "id": id })))
        }
        "/task/workers" => {
            // Who's around to take tasks of a kind, and the most memory one spares.
            let kind: String = serde_json::from_slice::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v["kind"].as_str().map(str::to_string))
                .unwrap_or_default();
            let s = shared.lock().unwrap();
            let around: Vec<&Worker> =
                s.workers.values().filter(|w| now.duration_since(w.seen) < AROUND && w.can.contains(&kind)).collect();
            Ok((
                200,
                serde_json::json!({ "workers": around.len(), "mem_mb": around.iter().map(|w| w.mem_mb).max().unwrap_or(0) }),
            ))
        }
        p if p.starts_with("/task/") => {
            // /task/<id>, /task/<id>/withdraw, /task/<id>/close
            let mut parts = p["/task/".len()..].split('/');
            let id: u64 = parts.next().unwrap_or("").parse()?;
            let mut s = shared.lock().unwrap();
            match parts.next() {
                None => {
                    let Some(t) = s.tasks.by_id.get(&id) else {
                        return Ok((404, serde_json::json!({ "error": "no such task" })));
                    };
                    let v = match &t.state {
                        // (With how many workers asking lately could take it now: a job about
                        // to take it back gives them a moment, ::offload.)
                        task::State::Offered => serde_json::json!({ "state": "offered", "takers": s.takers(t, now) }),
                        // (With how long it's been held and how far it is, as its worker says: a
                        // job waits for it only while it'll be back sooner than its own run.)
                        task::State::Leased { worker, lease } => {
                            let l = s.leases.of(*lease);
                            serde_json::json!({ "state": "leased", "worker": worker, "age_s": l.map(|l| now.duration_since(l.granted).as_secs_f64()), "pace": s.tasks.pace(worker, &t.kind) })
                        }
                        task::State::Done { worker, outputs, removed, secs, peak_mb } => {
                            serde_json::json!({ "state": "done", "worker": worker, "out": t.out, "outputs": outputs, "removed": removed, "secs": secs, "peak_mb": peak_mb })
                        }
                        task::State::Failed { why } => serde_json::json!({ "state": "failed", "why": why }),
                    };
                    Ok((200, v))
                }
                Some("withdraw") => Ok((200, serde_json::json!({ "withdrawn": s.tasks.withdraw(id) }))),
                Some("explore") => {
                    // The job waits for the workers that could take it whose pace isn't measured:
                    // not again for an hour each.
                    let Some(t) = s.tasks.by_id.get(&id) else {
                        return Ok((404, serde_json::json!({ "error": "no such task" })));
                    };
                    let names: Vec<String> = s
                        .takers(t, now)
                        .iter()
                        .filter(|w| w["explore"] == true)
                        .filter_map(|w| w["worker"].as_str().map(str::to_string))
                        .collect();
                    for n in &names {
                        s.tasks.explore(n, now);
                    }
                    Ok((200, serde_json::json!({ "workers": names })))
                }
                Some("close") => {
                    // With the job's own run's time (or what it takes it to be): the worker's pace.
                    let b: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
                    let here_s = b["here_s"].as_f64();
                    if let (Some(here_s), Some(t)) = (here_s, s.tasks.by_id.get(&id)) {
                        let kind = t.kind.clone();
                        s.tasks.note_here(&kind, here_s);
                        let t = &s.tasks.by_id[&id];
                        if let (task::State::Done { worker, .. }, Some(wall_s)) = (t.state.clone(), t.wall_s) {
                            let kind = t.kind.clone();
                            s.tasks.note_pace(&worker, &kind, wall_s, here_s);
                        }
                    }
                    // Run by the job while a worker whose pace isn't measured holds it: kept for that
                    // worker to finish, to measure it.
                    if here_s.is_some_and(|h| s.tasks.measure(id, h)) {
                        return Ok((200, serde_json::json!({ "ok": true, "measuring": true })));
                    }
                    if let Some(l) = s.tasks.close(id) {
                        s.leases.cancel(l);
                    }
                    Ok((200, ok))
                }
                Some(x) => anyhow::bail!("no such task request: {x}"),
            }
        }
        _ => anyhow::bail!("no such endpoint: {path}"),
    }
}

/// The HTTP side: axum, on a runtime of its own. Every request is bounded in
/// time and size, a slow or stalled one holds a task (not a thread), and files stream both ways.
mod http {
    use super::*;
    use axum::body::Body;
    use axum::extract::{ConnectInfo, Path as Url, Request, State};
    use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
    use axum::middleware::Next;
    use axum::response::{IntoResponse, Response};
    use axum::routing::{any, get, post, put};
    use axum::{Json, Router};
    use std::net::SocketAddr;
    use tokio::io::{AsyncSeekExt, AsyncWriteExt};

    /// The build page (docs/coordinator.md §7), built in: (path under the coordinator's root, type,
    /// contents). Its manifest and icons are for a device's own home screen entry (docs/coordinator.md
    /// §7, The page's version).
    const PAGE: &[(&str, &str, &[u8])] = &[
        ("", "text/html; charset=utf-8", include_bytes!("../../../../web/buildpage/index.html")),
        ("index.html", "text/html; charset=utf-8", include_bytes!("../../../../web/buildpage/index.html")),
        // The build at a glance, both pages': its script and styles.
        ("dash.js", "text/javascript", include_bytes!("../../../../web/buildpage/dash.js")),
        ("pool.js", "text/javascript", include_bytes!("../../../../web/buildpage/pool.js")),
        ("sums.js", "text/javascript", include_bytes!("../../../../web/buildpage/sums.js")),
        ("settings.js", "text/javascript", include_bytes!("../../../../web/buildpage/settings.js")),
        // Live on each Mac (the Machines tab), its charts and their sums; the Activity tab's transfers.
        ("live.js", "text/javascript", include_bytes!("../../../../web/buildpage/live.js")),
        ("nas.js", "text/javascript", include_bytes!("../../../../web/buildpage/nas.js")),
        ("activity.js", "text/javascript", include_bytes!("../../../../web/buildpage/activity.js")),
        ("chart.js", "text/javascript", include_bytes!("../../../../web/buildpage/chart.js")),
        ("chartmath.js", "text/javascript", include_bytes!("../../../../web/buildpage/chartmath.js")),
        // The Jobs tab's schedule: its view, gestures and arrows (task #787).
        ("timeline.js", "text/javascript", include_bytes!("../../../../web/buildpage/timeline.js")),
        ("dash.css", "text/css; charset=utf-8", include_bytes!("../../../../web/buildpage/dash.css")),
        // Both pages' text sizes and colours, either theme.
        ("theme.css", "text/css; charset=utf-8", include_bytes!("../../../../web/buildpage/theme.css")),
        // A job's page (task #1105), at /job/<id>: its script, its sums, a run's spans as lanes (the dev
        // job dashboard's too).
        ("job.html", "text/html; charset=utf-8", include_bytes!("../../../../web/buildpage/job.html")),
        ("job.js", "text/javascript", include_bytes!("../../../../web/buildpage/job.js")),
        ("jobview.js", "text/javascript", include_bytes!("../../../../web/buildpage/jobview.js")),
        ("runlanes.js", "text/javascript", include_bytes!("../../../../web/buildpage/runlanes.js")),
        // An open page reloading into a newly published version (the page's version, §7).
        ("version.js", "text/javascript", include_bytes!("../../../../web/buildpage/version.js")),
        // Every module's elements and words (one way to make an element, a count, a token's value).
        ("dom.js", "text/javascript", include_bytes!("../../../../web/buildpage/dom.js")),
        ("words.js", "text/javascript", include_bytes!("../../../../web/buildpage/words.js")),
        // The overview's world map, and the world's countries' outlines it draws (Natural Earth
        // 1:50m, public domain): rings in Web Mercator, the world 0–1000 each way.
        ("worldmap.js", "text/javascript", include_bytes!("../../../../web/buildpage/worldmap.js")),
        // Its Catalogues tab: the range's and the tiles' sums.
        ("catalogues.js", "text/javascript", include_bytes!("../../../../web/buildpage/catalogues.js")),
        ("countries.json", "application/json", include_bytes!("../../../../web/buildpage/countries.json")),
        // The large lakes it draws as the sea (Natural Earth 1:10m lakes, scalerank ≤ 3, simplified,
        // the same rings; the NAS's sources/fetched/natural-earth-lakes-10m, task #831).
        ("lakes.json", "application/json", include_bytes!("../../../../web/buildpage/lakes.json")),
        // The service worker the page had, ending itself on a device that still has it (§7, the
        // page's version: a one-off cleanup).
        ("sw.js", "text/javascript", include_bytes!("../../../../web/buildpage/sw.js")),
        (
            "manifest.webmanifest",
            "application/manifest+json",
            include_bytes!("../../../../web/buildpage/manifest.webmanifest"),
        ),
        ("icons/icon-192.png", "image/png", include_bytes!("../../../../web/buildpage/icons/icon-192.png")),
        ("icons/icon-512.png", "image/png", include_bytes!("../../../../web/buildpage/icons/icon-512.png")),
        (
            "icons/icon-maskable-512.png",
            "image/png",
            include_bytes!("../../../../web/buildpage/icons/icon-maskable-512.png"),
        ),
        (
            "icons/apple-touch-icon.png",
            "image/png",
            include_bytes!("../../../../web/buildpage/icons/apple-touch-icon.png"),
        ),
    ];

    /// The page's version: its files' hash. The page (index.html) is served with it (`__VERSION__`)
    /// and every answer carries it (`PAGE_VERSION`, `stamp`), so an open page reloads into a newly
    /// published one.
    pub(super) fn page_version() -> &'static str {
        static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        V.get_or_init(|| {
            store::naming::hash16(
                &PAGE.iter().flat_map(|(n, _, b)| n.as_bytes().iter().chain(b.iter()).copied()).collect::<Vec<u8>>(),
            )
        })
    }

    /// The header every answer carries with `page_version`.
    pub(super) const PAGE_VERSION: &str = "x-page-version";

    /// The largest JSON body taken, and the largest upload.
    const JSON_MAX: usize = 16 << 20;
    const UPLOAD_MAX: u64 = 8 << 30;

    #[derive(Clone)]
    pub struct Ctx {
        pub shared: Arc<Mutex<Shared>>,
        /// What workers carry, and what this agent's jobs carry.
        pub token: String,
        pub job_token: String,
        pub journal: PathBuf,
        /// Held read by each request's `route`, true once the coordinator has stopped
        /// (Coordinator::stop): then none runs.
        pub routes: Arc<std::sync::RwLock<bool>>,
        /// The origins whose pages may call it from elsewhere (Coordinator::set_brokers).
        pub cors: Arc<std::sync::RwLock<Option<BTreeSet<String>>>>,
    }

    pub use coordwire::net::{allowed, random, served_https, urls};

    /// The workers' token: made once and kept (`workers-token`), so workers keep theirs across
    /// restarts. (`token`, the one pages carried long ago, in their address and their storage, is no
    /// key any more: gone. The Macs' agents read the new one from the NAS once theirs is refused.)
    pub fn token(dir: &Path) -> Result<String> {
        std::fs::remove_file(dir.join("token")).ok();
        coordwire::net::kept_token(&dir.join("workers-token"))
    }

    /// This Mac's jobs' token (`/task/…`): made once and kept (`jobs-token`, this Mac's alone, never
    /// published), so a running job's stays good across its agent's restarts and its coordinator's.
    pub fn job_token(dir: &Path) -> Result<String> {
        coordwire::net::kept_token(&dir.join("jobs-token"))
    }

    /// The answers worth gzipping: tower-http's defaults (not under 32 bytes, images, gRPC, event streams),
    /// and not raw bytes (octet-stream: packs, the NAS reads), tar, zip or a part of a file (a range).
    pub(super) fn compressible() -> impl tower_http::compression::predicate::Predicate {
        use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
        DefaultPredicate::new()
            .and(NotForContentType::const_new("application/octet-stream"))
            .and(NotForContentType::const_new("application/x-tar"))
            .and(NotForContentType::const_new("application/zip"))
            .and(NotForContentType::const_new("application/zstd"))
            .and(|_: StatusCode, _: axum::http::Version, h: &axum::http::HeaderMap, _: &axum::http::Extensions| {
                !h.contains_key(header::CONTENT_RANGE)
            })
    }

    /// Listens on `port`, on a runtime of its own; this Mac's addresses for workers.
    pub fn serve(
        listener: std::net::TcpListener,
        loopback: Option<std::net::TcpListener>,
        port: u16,
        ctx: Ctx,
        stopped: Arc<std::sync::atomic::AtomicBool>,
        wake: Arc<tokio::sync::Notify>,
        taken: Arc<std::sync::atomic::AtomicU64>,
        closed: std::sync::mpsc::Sender<()>,
    ) -> Result<Vec<String>> {
        listener.set_nonblocking(true)?;
        let mut routes = Router::new()
            // The workers' (the Macs' agents', with the build's key).
            .route("/work/ask", any(json))
            .route("/work/beat", any(json))
            .route("/work/done", any(json))
            .route("/work/fail", any(json))
            .route("/work/cancel", any(json))
            .route("/work/in/{lease}/{*path}", get(input))
            .route("/work/out/{lease}/{*path}", put(output))
            .route("/pool/mail", any(json))
            .route("/pool/handoff", any(json))
            .route("/pool/budget/take", any(json))
            .route("/pool/budget/hold", any(json))
            .route("/pool/lease/{name}", any(json))
            .route("/pool/progress/release", any(json))
            .route("/pool/hold", any(json))
            .route("/pool/settings", any(json))
            .route("/pool/beat", any(json))
            .route("/pool/release", any(json))
            .route(crate::agent::gc::REMOVING, any(json))
            .route(crate::agent::gc::CHUNK, any(json))
            .route(crate::agent::gc::GONE, any(json))
            .route(crate::agent::gc::ORPHANS, any(json))
            .route("/pool/view", any(json))
            .route(super::brief::PATH, get(brief))
            .route("/task/{*rest}", any(json))
            // The app's releases (crate::coord::releases, with the build's key).
            .route(coordwire::releases::LIVE, get(super::releases::live))
            .route(&format!("{}/{{version}}", coordwire::releases::UPLOAD), put(super::releases::upload))
            .route(coordwire::releases::INSTALL, post(super::releases::install))
            .route(coordwire::releases::ROLLBACK, post(super::releases::rollback))
            .route("/release/{file}", get(super::releases::archive));
        // The build page at the root (its files; a proxy may serve it under a path: tools/caddy's
        // /build/, its addresses relative), its data and the owner's asks under /api/.
        for (n, _, _) in PAGE {
            routes = routes.route(&format!("/{n}"), get(move || page(n)));
        }
        for n in super::API {
            routes = routes.route(&format!("/api/{n}"), any(json));
        }
        let headers = ctx.shared.lock().unwrap_or_else(|e| e.into_inner()).headers_max_ms.clone();
        // (The map's, answered from memory: maproutes.)
        let shared = ctx.shared.clone();
        let routes = routes.merge(super::maproutes::router::<Ctx>(Arc::new(move || {
            shared.lock().unwrap_or_else(|e| e.into_inner()).maplog.clone()
        })));
        // (A job's spans, log and record: jobspans, its file read off the lock; the history's other
        // runs around it, from the history shared, not copied, those of no end running while a
        // lease holds them.)
        let shared = ctx.shared.clone();
        let routes = routes.merge(super::jobspans::router::<Ctx>(Arc::new(move |job| {
            let (store, all, dir, live, file) = {
                let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                let live = s.sched.leases.live(std::time::Instant::now()).map(Lease::job).collect();
                let file = s.history.dir().map(std::path::Path::to_path_buf);
                (s.jobspans.clone()?, s.history.all(), s.dir.clone(), live, file)
            };
            // (A lease's whole grant from the file: memory keeps its `sized_s` alone.)
            let events = all
                .iter()
                .filter(|e| e.job == Some(job))
                .map(|e| {
                    let mut e = e.clone();
                    if e.kind == "lease" {
                        e.data = file.as_deref().and_then(|p| super::history::data_in_file(p, e.seq)).or(e.data);
                    }
                    e
                })
                .collect();
            let mut v = super::jobspans::view(Some(&store), job, events, || {
                super::jobspans::record_in(&dir.join("timings.jsonl"), job)
            });
            let now = v["now"].as_f64().unwrap_or(0.0);
            super::jobspans::relate(&mut v, &all, job, now, &live);
            Some(v)
        })));
        // (The newest map held for review, from this agent's folder.)
        let shared = ctx.shared.clone();
        let routes = routes.route("/map/held", get(move || held_map(shared.clone())));
        // (A job's page, /job/<id>: the inspector, its files beside the build page's.)
        let routes = routes.route("/job/{id}", get(|| page("job.html")));
        // (A test's handler that waits on a blocking task for good: a stop returns all the same.)
        #[cfg(test)]
        let routes = routes.route("/work/test-block", get(test_block));
        let app = routes
            .layer(axum::middleware::from_fn_with_state(ctx.clone(), gate))
            .layer(axum::middleware::from_fn_with_state(ctx.clone(), stamp))
            .layer(axum::middleware::from_fn_with_state(ctx.clone(), cors))
            .layer(tower_http::catch_panic::CatchPanicLayer::new())
            // (Gzip for a client that asks, outermost so it sees every header; see `compressible`.)
            .layer(
                tower_http::compression::CompressionLayer::new()
                    .no_br()
                    .no_deflate()
                    .no_zstd()
                    .compress_when(compressible()),
            )
            .with_state(ctx);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("coordinator")
            .enable_all()
            .build()?;
        std::thread::Builder::new().name("coordinator".into()).spawn(move || {
            let kept = rt.block_on(async move {
                match (coordwire::net::Listener::new(listener), loopback.map(coordwire::net::Listener::new).transpose())
                {
                    (Ok(l), Ok(lo)) => {
                        let (l, lo) = accept(l, lo, app, headers, stopped, wake, taken).await;
                        Some(super::Listeners { listener: l.into_std(), loopback: lo.map(|l| l.into_std()) })
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        eprintln!("coordinator: its socket: {e}");
                        None
                    }
                }
            });
            // (Every connection's socket closed by `accept` as it returned; its runtime shut down
            // without waiting for its blocking tasks (a stat of a NAS that doesn't answer may never
            // return), which hold no socket; its listeners closed (a test's kept, `keep_listeners`).)
            rt.shutdown_background();
            if let Some(l) = kept {
                super::keep_listeners(l);
            }
            closed.send(()).ok();
        })?;
        Ok(urls(port))
    }

    /// The blocking task a test's request waits on (`/work/test-block`), told to `TEST_BLOCKED` as
    /// it begins: it never returns.
    #[cfg(test)]
    pub(super) static TEST_BLOCKED: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> = std::sync::Mutex::new(None);

    #[cfg(test)]
    async fn test_block() -> &'static str {
        let tx = TEST_BLOCKED.lock().unwrap().take();
        tokio::task::spawn_blocking(move || {
            if let Some(tx) = tx {
                tx.send(()).ok();
            }
            loop {
                std::thread::park();
            }
        })
        .await
        .ok();
        "unreachable"
    }

    /// The most connections at once, how long a request's headers may take to arrive (and an idle
    /// kept-alive connection to stay open: coordwire::client lets its own go sooner), and a
    /// request's whole time, its answer's body too (a connection takes no new request after it).
    const CONNECTIONS: usize = 512;
    pub(super) const HEADERS_MAX: Duration = Duration::from_secs(20);
    const CONNECTION_MAX: Duration = Duration::from_secs(3 * 3600);

    /// Takes connections, on `listener` and its `loopback` beside it when it has one: one from
    /// elsewhere, or past the cap, is closed before a byte is read;
    /// each is kept alive by TCP (a device gone without a word is noticed), its headers bounded in
    /// time (which closes idle ones too), and its whole life bounded. Stopped: its listeners
    /// handed back.
    async fn accept(
        listener: coordwire::net::Listener,
        loopback: Option<coordwire::net::Listener>,
        app: Router,
        headers_max_ms: Arc<std::sync::atomic::AtomicU64>,
        stopped: Arc<std::sync::atomic::AtomicBool>,
        wake: Arc<tokio::sync::Notify>,
        taken: Arc<std::sync::atomic::AtomicU64>,
    ) -> (coordwire::net::Listener, Option<coordwire::net::Listener>) {
        use tower::ServiceExt;
        let room = Arc::new(tokio::sync::Semaphore::new(CONNECTIONS));
        // (Its connections: each ended, its socket closed, before a stop returns.)
        let mut conns = tokio::task::JoinSet::new();
        let (end, ending) = tokio::sync::watch::channel(false);
        loop {
            // (Stopped: every connection told to end, its socket closed at once (reset, not left
            // closing), and waited for, whatever its handler waits on; then the listeners handed
            // back. No connection of it is left once `stop` returns.)
            if stopped.load(std::sync::atomic::Ordering::Relaxed) {
                end.send(true).ok();
                while conns.join_next().await.is_some() {}
                return (listener, loopback);
            }
            while conns.try_join_next().is_some() {}
            let got = tokio::select! {
                _ = wake.notified() => continue,
                got = listener.accept() => got,
                got = async {
                    match &loopback {
                        Some(l) => l.accept().await,
                        None => std::future::pending().await,
                    }
                } => got,
            };
            let (stream, peer) = match got {
                Ok(x) => {
                    taken.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    x
                }
                Err(e) => {
                    eprintln!("coordinator: taking a connection: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
            };
            // (Refused ones closed while no child is being started too, store::spawn.)
            if !allowed(peer.ip()) {
                store::spawn::sockets(|| drop(stream));
                continue;
            }
            let Ok(permit) = room.clone().try_acquire_owned() else {
                store::spawn::sockets(|| drop(stream));
                continue;
            };
            let headers_max = Duration::from_millis(headers_max_ms.load(std::sync::atomic::Ordering::Relaxed));
            let keepalive =
                socket2::TcpKeepalive::new().with_time(Duration::from_secs(60)).with_interval(Duration::from_secs(15));
            socket2::SockRef::from(&stream).set_tcp_keepalive(&keepalive).ok();
            let app = app.clone();
            let mut ending = ending.clone();
            conns.spawn(async move {
                use std::os::fd::{AsRawFd, BorrowedFd};
                let fd = stream.as_raw_fd();
                // (When its last request began: the one under way's end, `CONNECTION_MAX` after.)
                let began = Arc::new(std::sync::Mutex::new(tokio::time::Instant::now()));
                let begins = began.clone();
                let svc = hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
                    *begins.lock().unwrap() = tokio::time::Instant::now();
                    req.extensions_mut().insert(ConnectInfo(peer));
                    app.clone().oneshot(req.map(Body::new))
                });
                // (Kept alive between requests, as hyper does by default: a request's headers have
                // `HEADERS_MAX` from the last answer too, so an idle connection closes then.)
                let conn = hyper::server::conn::http1::Builder::new()
                    .timer(hyper_util::rt::TokioTimer::new())
                    .header_read_timeout(headers_max)
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc);
                let mut conn = Box::pin(conn);
                // (Its life's end: from `CONNECTION_MAX` it takes no new request, closed once the one
                // under way is answered (a client's kept connection never cut mid-request at a busy
                // moment), or once that one has had its own `CONNECTION_MAX`, as when each request
                // had its own connection.)
                let mut life = Box::pin(tokio::time::sleep(CONNECTION_MAX));
                let mut closing = false;
                // (Told to end: no linger set while `conn` still owns the stream, so dropping it
                // resets the connection, the socket gone at once.)
                let end = async {
                    ending.wait_for(|e| *e).await.ok();
                    // SAFETY: `fd` is the stream `conn` owns, still open: `conn` is dropped only after
                    // the `select!`, this future completed or dropped.
                    socket2::SockRef::from(&unsafe { BorrowedFd::borrow_raw(fd) })
                        .set_linger(Some(Duration::ZERO))
                        .ok();
                };
                let mut end = std::pin::pin!(end);
                loop {
                    tokio::select! {
                        _ = conn.as_mut() => break,
                        _ = end.as_mut() => break,
                        _ = life.as_mut() => {
                            if closing {
                                break;
                            }
                            closing = true;
                            conn.as_mut().graceful_shutdown();
                            let cut = *began.lock().unwrap() + CONNECTION_MAX;
                            life.as_mut().reset(cut);
                        }
                    }
                }
                // (Closed while no child is being started, store::spawn: one started by fork would
                // hold it until its exec.)
                store::spawn::sockets(|| drop(conn));
                drop(permit);
            });
        }
    }

    /// `GET /pool/brief`: the records' brief from memory (crate::coord::brief).
    async fn brief(State(c): State<Ctx>, h: HeaderMap) -> Response {
        let served = c.shared.lock().unwrap().brief.clone();
        super::brief::answer(served.as_deref(), &h)
    }

    fn error(code: StatusCode, why: impl std::fmt::Display) -> Response {
        (code, [(header::CACHE_CONTROL, "no-store")], Json(serde_json::json!({ "error": why.to_string() })))
            .into_response()
    }

    /// A request's bearer credential (an empty one is none).
    fn bearer(h: &HeaderMap) -> Option<&str> {
        h.get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
            .filter(|k| !k.is_empty())
    }

    /// Who may ask what. This Mac, its LAN and the tailnet alone (and through the proxy on this Mac,
    /// from those alone: never the internet's, Tailscale Funnel's: coordwire::net::reached), and a
    /// request naming this Mac and from no web page elsewhere (coordwire::net::ours, from_the_page: DNS
    /// rebinding, a site's requests through a browser that reaches here). Then: the page and what
    /// its dashboard reads, anyone's; the Macs' agents' requests, with the build's key; a page's,
    /// with no key, for the owner's asks alone (pausing, settings; never work); and a job's
    /// (`/task/…`), with its own key, from this Mac itself (coordwire::net::own: `tailscale serve` hands
    /// the tailnet's requests over from loopback). A key that isn't one is refused (401), so an
    /// agent with an old one reads the new one. Who it is goes on to the request (`Caller`).
    /// Every answer says the epoch and member this coordinator leads as, while it has them, and the
    /// page's version it serves.
    async fn stamp(State(c): State<Ctx>, req: Request, next: Next) -> Response {
        let mut r = next.run(req).await;
        r.headers_mut().insert(PAGE_VERSION, HeaderValue::from_static(page_version()));
        let (epoch, member, broker) = {
            let s = c.shared.lock().unwrap();
            (s.leases.epoch, s.pool_member.clone(), s.broker)
        };
        // (A member's broker leads nothing: it says epoch 0, so a member asking it as the lead reads
        // the lead's contact again.)
        let epoch = if broker { 0 } else { epoch };
        if let (true, Some(m)) = (epoch > 0 || broker, member) {
            if let (Ok(t), Ok(m)) =
                (axum::http::HeaderValue::from_str(&epoch.to_string()), axum::http::HeaderValue::from_str(&m))
            {
                r.headers_mut().insert(super::POOL_EPOCH, t);
                r.headers_mut().insert(super::POOL_MEMBER, m);
            }
        }
        r
    }

    async fn gate(
        State(c): State<Ctx>,
        ConnectInfo(peer): ConnectInfo<SocketAddr>,
        mut req: Request,
        next: Next,
    ) -> Response {
        let ip = peer.ip();
        if !coordwire::net::reached(ip, req.headers()) {
            return error(StatusCode::FORBIDDEN, "not from here");
        }
        let from = coordwire::net::source(ip, req.headers());
        let local = coordwire::net::own(ip, req.headers());
        // (No Host at all: not a browser.)
        if req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).is_some_and(|h| !coordwire::net::ours(h)) {
            return error(StatusCode::FORBIDDEN, "not this lead's address");
        }
        // (A loopback page is this Mac's own only from this Mac: from another, that Mac's: a
        // member's page opened on itself when the request is from a member's address, `member_page`.)
        let own_page = coordwire::net::from_the_page(req.headers())
            && (coordwire::net::loopback(ip)
                || !req
                    .headers()
                    .get(header::ORIGIN)
                    .and_then(|o| o.to_str().ok())
                    .is_some_and(coordwire::net::local_origin));
        if !own_page && member_page(&c, ip, req.headers()).is_none() {
            return error(StatusCode::FORBIDDEN, "not from the build page");
        }
        let path = req.uri().path().to_string();
        let key = bearer(req.headers()).map(str::to_string);
        // (Not the lead's, a member's port: the page is the lead's, docs/pool.md §10, The build page. A page of
        // its own origin (or none: an address typed) refused; the lead's
        // page asking this Mac's `/api/live`, `/api/settings` and `/api/asked` from its origin
        // answered here.)
        if key.is_none() && own_page && the_leads(&c, &req, &path) {
            return error(StatusCode::NOT_FOUND, "the build page is the lead's");
        }
        let owner = key.as_deref().is_some_and(|k| coordwire::net::same(k, &c.token));
        let job = key.as_deref().is_some_and(|k| coordwire::net::same(k, &c.job_token));
        req.extensions_mut().insert(Caller { local, page: key.is_none(), from });
        let is_page = req.method() == Method::GET
            && (path.starts_with("/job/")
                || path.strip_prefix('/').is_some_and(|p| PAGE.iter().any(|(n, _, _)| *n == p)));
        let api = path.strip_prefix("/api/").unwrap_or("");
        let is_view = (req.method() == Method::POST
            && matches!(
                api,
                "swarm" | "history" | "steps" | "live" | "regions" | "catalogs" | "tocome" | "built" | "timings"
            ))
            || (req.method() == Method::GET && api.starts_with("job/"));
        if is_page || is_view {
            return next.run(req).await;
        }
        // (The owner's asks from a build page, on any device that reaches it (the owner, 21 Oct:
        // no page of this Mac's own first). Not the lead's, a member's port: this Mac's own alone
        // (its settings, its hold, its refused asks seen); the build's (pause, inputs, cancel and
        // retry) are the lead's page's.)
        let (viewer, member) = {
            let s = c.shared.lock().unwrap();
            (s.viewer, s.viewer || s.broker)
        };
        let owners_asks =
            matches!(api, "settings" | "hold" | "asked") || (!member && matches!(api, "pause" | "inputs" | "act"));
        if viewer {
            return if key.is_none() && owners_asks && req.method() == Method::POST {
                next.run(req).await
            } else {
                error(StatusCode::FORBIDDEN, "this Mac answers only the lead's page's calls; it coordinates nothing")
            };
        }
        // A job's: with its key, from this Mac itself.
        if path.starts_with("/task/") {
            return match () {
                _ if !job => error(StatusCode::UNAUTHORIZED, "not this Mac's job's"),
                _ if !local => error(StatusCode::FORBIDDEN, "that comes from the lead itself"),
                _ => next.run(req).await,
            };
        }
        if owner {
            return next.run(req).await;
        }
        if key.is_some() {
            return error(StatusCode::UNAUTHORIZED, "not the build's key");
        }
        // A page: the owner's asks.
        let theirs = req.method() == Method::POST && owners_asks;
        if !theirs {
            return error(StatusCode::FORBIDDEN, "a page reads the build and takes the owner's asks alone");
        }
        next.run(req).await
    }

    /// Whether a keyless request for `path` from a page of its own origin, on a member's port (a
    /// broker, a viewer), is the build page's, the lead's alone (crate::coord::memberpage): refused.
    /// Never on the lead's own coordinator.
    fn the_leads(c: &Ctx, req: &Request, path: &str) -> bool {
        let member = {
            let s = c.shared.lock().unwrap();
            s.broker || s.viewer
        };
        member
            && super::memberpage::the_leads(path, req.method() == Method::GET, |p| PAGE.iter().any(|(n, _, _)| *n == p))
    }

    /// A request's page when it's one of the pool's members' (its `Origin` one of their addresses,
    /// `Coordinator::set_brokers`; or a loopback origin, `peer` a member's address: its page opened
    /// on that Mac itself, at localhost): tasks brokered by every member, docs/pool.md §8. None: no
    /// such page, or the switch off.
    fn member_page(c: &Ctx, peer: std::net::IpAddr, h: &HeaderMap) -> Option<HeaderValue> {
        let o = h.get(header::ORIGIN)?;
        let s = o.to_str().ok()?.to_ascii_lowercase();
        let cors = c.cors.read().unwrap_or_else(|e| e.into_inner());
        let set = cors.as_ref()?;
        (set.contains(&s) || (coordwire::net::local_origin(&s) && super::brokers::member_ip(set, peer)))
            .then(|| o.clone())
    }

    /// CORS for the members' pages (docs/pool.md §8), around the gate: a preflight from one
    /// answered (the methods and headers a page sends: `Authorization`, `X-Worker`, `Range`, `PUT`;
    /// and a private network's ask, a browser's for a page calling a LAN or tailnet address), and
    /// every answer to one allowed to it. Any other request, as before: no CORS header, and a
    /// preflight unanswered.
    async fn cors(
        State(c): State<Ctx>,
        ConnectInfo(peer): ConnectInfo<SocketAddr>,
        req: Request,
        next: Next,
    ) -> Response {
        let Some(origin) = member_page(&c, peer.ip(), req.headers()) else { return next.run(req).await };
        let allow = |r: &mut Response| {
            let h = r.headers_mut();
            h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
            h.append(header::VARY, HeaderValue::from_static("Origin"));
        };
        if req.method() == Method::OPTIONS && req.headers().contains_key(header::ACCESS_CONTROL_REQUEST_METHOD) {
            let mut r = StatusCode::NO_CONTENT.into_response();
            allow(&mut r);
            let h = r.headers_mut();
            h.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static(super::brokers::ALLOW_METHODS));
            h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static(super::brokers::ALLOW_HEADERS));
            h.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from(super::brokers::MAX_AGE_S));
            if req.headers().contains_key("access-control-request-private-network") {
                h.insert("access-control-allow-private-network", HeaderValue::from_static("true"));
            }
            return r;
        }
        let mut r = next.run(req).await;
        allow(&mut r);
        r
    }

    /// `GET /map/held`: the newest map held for review (the pool's `hold-catalog`: this agent's held
    /// maps, crate::agent::publish::HELD), whole, as `/map/snapshot` gives the map (zstd JSON,
    /// store::map::Snapshot; its `seq` in `X-Map-Seq`). 404 while none is held here.
    async fn held_map(shared: Arc<Mutex<Shared>>) -> Response {
        let home = shared.lock().unwrap_or_else(|e| e.into_inner()).settings.as_ref().map(|s| s.0.clone());
        let Some(home) = home else {
            return error(StatusCode::SERVICE_UNAVAILABLE, "this Mac's agent hasn't said where its folder is yet");
        };
        let dir = crate::agent::publish::held_dir(&home);
        let newest = tokio::task::spawn_blocking(move || -> Result<Option<(u64, Vec<u8>)>> {
            let Some(seq) = store::map::seqs_in(&dir)?.first().copied() else { return Ok(None) };
            Ok(Some((seq, std::fs::read(dir.join(store::map::snapshot_name(seq)))?)))
        })
        .await;
        match newest {
            Ok(Ok(Some((seq, b)))) => (
                [
                    (header::CONTENT_TYPE, "application/zstd".to_string()),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                    (header::HeaderName::from_static("x-map-seq"), seq.to_string()),
                ],
                b,
            )
                .into_response(),
            Ok(Ok(None)) => error(StatusCode::NOT_FOUND, "no map is held for review here"),
            Ok(Err(e)) => error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
            Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
        }
    }

    async fn page(file: &str) -> Response {
        match PAGE.iter().find(|(n, _, _)| *n == file) {
            Some(("" | "index.html" | "job.html", t, body)) => (
                [(header::CONTENT_TYPE, *t), (header::CACHE_CONTROL, "no-store")],
                String::from_utf8_lossy(body).replace("__VERSION__", page_version()),
            )
                .into_response(),
            Some((_, t, body)) => {
                ([(header::CONTENT_TYPE, *t), (header::CACHE_CONTROL, "no-store")], *body).into_response()
            }
            None => error(StatusCode::NOT_FOUND, format!("no {file}")),
        }
    }

    /// How long a JSON request's body may take to arrive.
    const JSON_TIME: Duration = Duration::from_secs(120);

    /// A JSON request, answered by `route` off the runtime (it takes the lock and may write a file):
    /// a POST of JSON alone (a page elsewhere can't send that without asking first, which nothing
    /// here answers), from whom the gate found.
    async fn json(State(c): State<Ctx>, req: Request) -> Response {
        let path = req.uri().path().to_string();
        let is_json = req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|t| t.split(';').next())
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"));
        if req.method() != Method::POST || !is_json {
            return error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "a POST of JSON (application/json)");
        }
        let caller = req.extensions().get::<Caller>().cloned().unwrap_or_default();
        let body = match tokio::time::timeout(JSON_TIME, axum::body::to_bytes(req.into_body(), JSON_MAX)).await {
            Ok(Ok(b)) => b,
            Ok(Err(_)) => return error(StatusCode::PAYLOAD_TOO_LARGE, "too big, or cut short"),
            Err(_) => return error(StatusCode::REQUEST_TIMEOUT, "its body didn't come"),
        };
        // (Not once the coordinator has stopped: what it would write is the next one's to keep.)
        let routed = tokio::task::spawn_blocking(move || {
            let stopped = c.routes.read().unwrap_or_else(|e| e.into_inner());
            if *stopped {
                return Ok((503, serde_json::json!({ "error": "this coordinator has stopped" })));
            }
            answer_json(&path, &body, &c.shared, &c.journal, &caller)
        });
        match routed.await {
            Ok(Ok((204, _))) => (StatusCode::NO_CONTENT, [(header::CACHE_CONTROL, "no-store")]).into_response(),
            Ok(Ok((code, v))) => {
                (StatusCode::from_u16(code).unwrap_or(StatusCode::OK), [(header::CACHE_CONTROL, "no-store")], Json(v))
                    .into_response()
            }
            Ok(Err(e)) => error(StatusCode::BAD_REQUEST, format!("{e:#}")),
            Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
        }
    }

    fn worker(h: &HeaderMap) -> String {
        h.get("x-worker").and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
    }

    /// A file streamed: whole, or the one range asked for (`bytes=a-b`).
    pub(super) async fn send_file(
        path: &Path,
        ctype: &'static str,
        size: Option<u64>,
        range: Option<&str>,
    ) -> Response {
        let mut f = match tokio::fs::File::open(path).await {
            Ok(f) => f,
            Err(e) => return error(StatusCode::NOT_FOUND, e),
        };
        let len = match f.metadata().await {
            Ok(m) => m.len(),
            Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e),
        };
        if size.is_some_and(|n| n != len) {
            return error(StatusCode::CONFLICT, "it changed since it was offered");
        }
        let r = range.and_then(|r| r.strip_prefix("bytes=")).and_then(|r| r.split_once('-')).and_then(|(a, b)| {
            let a: u64 = a.parse().ok()?;
            let last = len.checked_sub(1)?;
            let b: u64 = if b.is_empty() { last } else { b.parse::<u64>().ok()?.min(last) };
            (a <= b).then_some((a, b))
        });
        let (code, start, n) = match r {
            Some((a, b)) => (StatusCode::PARTIAL_CONTENT, a, b - a + 1),
            None => (StatusCode::OK, 0, len),
        };
        if start > 0 && f.seek(std::io::SeekFrom::Start(start)).await.is_err() {
            return error(StatusCode::INTERNAL_SERVER_ERROR, "seek");
        }
        let body = Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
            tokio::io::AsyncReadExt::take(f, n),
            1 << 20,
        ));
        let mut resp = (
            code,
            [(header::CONTENT_TYPE, ctype), (header::CACHE_CONTROL, "no-store"), (header::ACCEPT_RANGES, "bytes")],
            body,
        )
            .into_response();
        resp.headers_mut().insert(header::CONTENT_LENGTH, n.into());
        if code == StatusCode::PARTIAL_CONTENT {
            if let Ok(v) = format!("bytes {start}-{}/{len}", start + n - 1).parse() {
                resp.headers_mut().insert(header::CONTENT_RANGE, v);
            }
        }
        resp
    }

    /// A task's input, to the worker holding it.
    async fn input(State(c): State<Ctx>, Url((lease, path)): Url<(u64, String)>, h: HeaderMap) -> Response {
        let found = c.shared.lock().unwrap().tasks.input(lease, &worker(&h), &path);
        match found {
            // (The task ended: the job ran it itself, or the job ended. Its worker stops there.)
            None => error(StatusCode::GONE, "that lease is gone"),
            Some(Some((file, size))) => {
                send_file(
                    &file,
                    "application/octet-stream",
                    Some(size),
                    h.get(header::RANGE).and_then(|v| v.to_str().ok()),
                )
                .await
            }
            Some(None) => error(StatusCode::NOT_FOUND, "not an input of that lease"),
        }
    }

    /// How long an upload may go without a byte.
    const CHUNK_TIME: Duration = Duration::from_secs(120);

    /// A file being uploaded: deleted unless it was renamed into place.
    struct Part(PathBuf, bool);
    impl Drop for Part {
        fn drop(&mut self) {
            if !self.1 {
                std::fs::remove_file(&self.0).ok();
            }
        }
    }

    /// A task's output, from the worker holding it: streamed aside (its own temporary name), flushed,
    /// then renamed into place if the task is still the worker's.
    async fn output(
        State(c): State<Ctx>,
        Url((lease, path)): Url<(u64, String)>,
        h: HeaderMap,
        body: Body,
    ) -> Response {
        if h.get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|n| n > UPLOAD_MAX)
        {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "too big");
        }
        let w = worker(&h);
        let dest = c.shared.lock().unwrap().tasks.upload(lease, &w, &path);
        let Some(dest) = dest else { return error(StatusCode::GONE, "that lease is gone") };
        // (Named by its lease too: a stale upload of the same file, still streaming for the lease
        // before, never shares or removes it.)
        let mut part = Part(PathBuf::from(format!("{}.{lease}.part", dest.display())), false);
        let r: Result<u64> = async {
            tokio::fs::create_dir_all(dest.parent().unwrap()).await?;
            let mut f = tokio::fs::File::create(&part.0).await?;
            let mut stream = body.into_data_stream();
            let mut n = 0u64;
            loop {
                let next = tokio::time::timeout(CHUNK_TIME, futures_util::StreamExt::next(&mut stream))
                    .await
                    .map_err(|_| anyhow::anyhow!("no byte for {} s", CHUNK_TIME.as_secs()))?;
                let Some(chunk) = next else { break };
                let chunk = chunk.map_err(|e| anyhow::anyhow!("{e}"))?;
                n += chunk.len() as u64;
                anyhow::ensure!(n <= UPLOAD_MAX, "too big");
                f.write_all(&chunk).await?;
            }
            f.flush().await?;
            f.sync_data().await?;
            Ok(n)
        }
        .await;
        let n = match r {
            Ok(n) => n,
            Err(e) => return error(StatusCode::BAD_REQUEST, format!("{e:#}")),
        };
        // (Taken back while it came: not put in place.)
        if c.shared.lock().unwrap().tasks.upload(lease, &w, &path).is_none() {
            return error(StatusCode::GONE, "that lease is gone");
        }
        if let Err(e) = tokio::fs::rename(&part.0, &dest).await {
            return error(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
        part.1 = true;
        (StatusCode::OK, Json(serde_json::json!({ "size": n }))).into_response()
    }
}

/// A port for a test's coordinator that no other test in this process has been given (the system's
/// pick, once), its listener kept open (`KEPT`) for the coordinator, broker or viewer the test
/// starts on it (`listeners_on`): no other process can take it between, for the process's life.
/// Asked only in a unit test (`buildstore::out::testing`: crate::agent's `coord_port`).
pub(crate) fn test_port() -> u16 {
    let (l, port) = test_listener();
    keep_listeners(l.into());
    port
}

/// Whether this process keeps listeners for `port` (`KEPT`), none of its coordinators on it now.
#[cfg(test)]
pub(crate) fn port_kept(port: u16) -> bool {
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&port)
}

/// Whether nothing listens on `port`: listened on here, at once let go (std sets SO_REUSEADDR, so
/// a connection of an earlier listener left closing doesn't count; a listener still open does). Not
/// told by connecting: a connection takes a local port of its own, which a loaded Mac, its ports
/// held closing by the suites' many connections, may not have (EADDRNOTAVAIL), saying nothing of
/// the listener.
#[cfg(test)]
pub(crate) fn port_free(port: u16) -> std::io::Result<()> {
    store::spawn::listen((crate::coord::listen_ip(), port)).map(|l| store::spawn::sockets(|| drop(l)))
}

/// A listener on a port no other test of this process has been given, and its port (`test_port`).
fn test_listener() -> (std::net::TcpListener, u16) {
    static GIVEN: std::sync::Mutex<BTreeSet<u16>> = std::sync::Mutex::new(BTreeSet::new());
    // (A test that panicked here poisons it for none of the rest.)
    let mut g = GIVEN.lock().unwrap_or_else(|e| e.into_inner());
    // (Each turn a port given before: not time, but ports.)
    for _ in 0..1000 {
        let l = store::spawn::listen((crate::coord::listen_ip(), 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        if g.insert(port) {
            return (l, port);
        }
    }
    panic!("no port left that wasn't given before")
}

/// A test's coordinator on `the_plan` (its state in `dir`), on a port the test held from the start
/// (`test_port`'s listener, handed over: no other process can take it between); and the port. For
/// pipeline's tests too (`testkit`), which hand in the plan.
#[cfg(any(test, feature = "testkit"))]
pub fn start_on_test_port(
    the_plan: &'static dyn crate::agent::seam::Plan,
    dir: &Path,
    me: &str,
    app: &str,
) -> (Coordinator, u16) {
    let (listener, port) = test_listener();
    (Coordinator::start_on(the_plan, dir, listener, me, app).unwrap(), port)
}

/// `start_on_test_port` on the plan (`seam::for_tests`).
#[cfg(test)]
pub(crate) fn start_for_test(dir: &Path, me: &str, app: &str) -> (Coordinator, u16) {
    start_on_test_port(crate::agent::seam::for_tests(), dir, me, app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coord::client::LeaseCalls;

    /// The floor kept for `target` of `step` (of any way its step ran), as the pool's floors list has it.
    fn floor_of(c: &Coordinator, step: &str, target: &str) -> Option<Floor> {
        c.floors(false, None, None).get(&cost_key(step, target)).copied()
    }

    /// The memory a job of `step` for `target` is packed at when measured (`Coordinator::measured`,
    /// as `pack_need` reads it); None: a cold start.
    fn mem_of(c: &Coordinator, step: &str, target: &str) -> Option<u64> {
        c.measured(step, target).map(|m| m.mem_mb)
    }

    /// docs/coordination.md §2, principle 3 (task #878, step 1): the handlers answer from memory and
    /// the store, never the NAS: no `nasread`, NAS handle or whole-file write in `route`, nor in what
    /// it saves through (`save_leases`, `save_costs`, `set_pause`). `/api/settings` alone still
    /// reaches the NAS's room setting through crate::agent::settings (planned: a pool setting once the
    /// jobs, which read its file, have it from their agent; docs/coordination.md step 5).
    #[test]
    fn coord_handlers_never_touch_the_nas() {
        let src = include_str!("mod.rs");
        let body = |start: &str, end: &str| -> String {
            let a = src.find(start).unwrap_or_else(|| panic!("{start} not found"));
            let b = a + src[a..].find(end).unwrap_or_else(|| panic!("{end} not found after {start}"));
            src[a..b].to_string()
        };
        let route = body("\nfn route(", "\nmod http {");
        let settings = body("\n        \"/api/settings\" => {", "\n        \"/api/act\" => {");
        let route = route.replace(&settings, "");
        let parts = [
            ("route", route),
            ("save_leases", body("    fn save_leases(", "\n    }\n")),
            ("save_costs", body("    fn save_costs(", "\n    }\n")),
            ("set_pause", body("\nfn set_pause(", "\n}\n")),
        ];
        for (name, text) in parts {
            for bad in ["nasread", "NasRoot", "dyn Nas", "pool::nas", "store::whole", "settings::"] {
                assert!(!text.contains(bad), "{name} reaches {bad}");
            }
        }
    }

    /// A grant is on the store's disk before its answer (docs/coordination.md §6.1): a coordinator
    /// killed right after it answered (no stop) and started again from its folder has the lease.
    #[test]
    fn a_grant_is_durable_before_its_answer() {
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(d.path(), "m4", "");
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        c.offer(
            "p",
            vec![Offer {
                step: "unit".into(),
                targets: vec![("6/1/1".into(), "k".into(), 100)],
                job: None,
                args: Vec::new(),
            }],
        );
        let ask = Ask {
            worker: "m1".into(),
            kind: "native".into(),
            can: vec!["unit".into()],
            mem_mb: 4096,
            cores: 8,
            ..Default::default()
        };
        let g = w.ask(&ask).unwrap().expect("granted");
        // (Killed: its writer stopped, nothing more written.)
        c.shared.lock().unwrap().keep.store().unwrap().kill();
        std::mem::forget(c);
        let (b, _) = start_for_test(d.path(), "m4", "");
        let l = b.shared.lock().unwrap().leases.of(g.lease).cloned().expect("the lease kept");
        assert!(l.unconfirmed, "back unconfirmed until its member's beat lists it");
        assert_eq!(l.targets(), [("6/1/1".to_string(), "k".to_string())]);
    }

    /// A restart replays the store: leases, costs, the pause, the epoch past the last.
    #[test]
    fn a_lead_restart_replays_the_store() {
        let d = tempfile::tempdir().unwrap();
        let (c, _) = start_for_test(d.path(), "m4", "");
        let epoch = c.shared.lock().unwrap().keep.store().unwrap().epoch();
        // (Another Mac's: this Mac's own end with the agent before.)
        let id = {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            let id = s.leases.grant(
                "m1",
                Work::Job { step: "unit".into(), targets: vec![("6/1/1".into(), "k".into())] },
                now,
            );
            s.save_leases();
            id
        };
        c.add_costs(&[("6/1/1".into(), Cost { peak_mb: 700, secs: 9, ..Default::default() })]);
        let pause = jobrt::control::Pause { mode: jobrt::control::Mode::Freeze, by: "owner".into(), at: 5 };
        c.set_pause(Some(pause.clone()), 5);
        c.stop();
        let (b, _) = start_for_test(d.path(), "m4", "");
        let s = b.shared.lock().unwrap();
        assert_eq!(s.leases.of(id).map(|l| l.worker.as_str()), Some("m1"));
        assert_eq!(s.costs.get("6/1/1").map(|c| c.peak_mb), Some(700));
        assert_eq!((s.paused.clone(), s.pause_at), (Some(pause), 5));
        assert_eq!(s.keep.store().unwrap().epoch(), epoch + 1);
        // (Nothing of it in the old files: the store holds it.)
        assert!(!d.path().join("leases.json").exists() && !d.path().join("costs.json").exists());
    }

    /// A beat of member `m` holding `held`.
    fn word(m: &str, held: &[u64]) -> held::Beat {
        held::Beat { member: m.into(), held: held.iter().copied().collect(), ..Default::default() }
    }

    fn unit_offer(c: &Coordinator, target: &str) {
        c.offer(
            "p",
            vec![Offer {
                step: "unit".into(),
                targets: vec![(target.into(), "k".into(), 100)],
                job: None,
                args: Vec::new(),
            }],
        );
    }

    /// docs/coordination.md §8, step 2: a member cut off from the lead for 3 h (no beat, no
    /// renewal) keeps its lease: its target goes to no one, its leases shown as held while away;
    /// back, its beat confirms the lease, its job's beat renews it and its end is taken. After 12 h
    /// unheard they'd go (`an_away_member_s_leases_go_after_12_h`).
    #[test]
    fn a_partitioned_member_s_target_is_never_regranted() {
        let (_d, c, w) = start();
        let clock = store::clock::Virtual::new();
        c.shared.lock().unwrap().clock = clock.clone();
        measure_units(&c, 1);
        unit_offer(&c, "6/1/1");
        let g = w.ask(&ask(8192)).unwrap().expect("granted");
        assert!(c.member_beat(&word("m1", &[g.lease])).released.is_empty());
        let other = client::Client::at(w.urls(), c.contact.token.clone(), "m6");
        for _ in 0..18 {
            clock.advance(Duration::from_secs(600));
            assert!(c.expire().is_empty(), "nothing lapses");
            unit_offer(&c, "6/1/1");
            assert!(other.ask(&Ask { worker: "m6".into(), ..ask(8192) }).unwrap().is_none(), "never granted again");
        }
        assert_eq!(c.away().iter().map(|a| (a.member.as_str(), a.jobs)).collect::<Vec<_>>(), [("m1", 1)]);
        assert!(c.member_beat(&word("m1", &[g.lease])).released.is_empty(), "still its");
        assert!(w.beat(g.lease, None).unwrap(), "its job goes on under it");
        // Its job ends: the lease by its word, the target free.
        w.give_back(g.lease, "done").unwrap();
        assert!(!c.held("unit").contains("6/1/1"));
        assert!(c.away().is_empty());
    }

    /// Task #1038 (the pool's simulator, seed 37): a member's beat sent before its ask and taken
    /// after the grant, past `OMIT_GRACE` (held on its way), lists what it held before: it releases
    /// nothing; its next beat, sent after, leaving the lease out, ends it.
    #[test]
    fn a_beat_sent_before_an_ask_and_taken_after_releases_nothing() {
        let (_d, c, w) = start();
        let clock = store::clock::Virtual::new();
        c.shared.lock().unwrap().clock = clock.clone();
        measure_units(&c, 1);
        unit_offer(&c, "6/1/1");
        let before = held::sent();
        let g = w.ask(&ask(8192)).unwrap().expect("granted");
        clock.advance(Duration::from_secs(60));
        let late = held::Beat { sent: Some(before), ..word("m1", &[]) };
        assert!(c.member_beat(&late).released.is_empty());
        assert!(c.held("unit").contains("6/1/1"), "still its lease");
        let next = held::Beat { sent: Some(held::sent()), ..word("m1", &[]) };
        c.member_beat(&next);
        assert!(!c.held("unit").contains("6/1/1"), "its next beat ends lease {}", g.lease);
    }

    /// Task #1437 (the pool's simulator, seed 662 of every fault): the lead killed after a grant,
    /// and the member's beat sent before its ask taken by the lead's next process, which loaded
    /// the lease unconfirmed (released by the first beat leaving it out): it releases nothing, the
    /// lease's ask kept with it; the member's next beat, sent after, leaving it out, ends it.
    #[test]
    fn a_beat_sent_before_an_ask_releases_nothing_after_the_lead_s_restart() {
        let (d, c, w) = start();
        measure_units(&c, 1);
        unit_offer(&c, "6/1/1");
        let before = held::sent();
        let g = w.ask(&ask(8192)).unwrap().expect("granted");
        drop(c);
        let (c, _) = start_for_test(&d.path().join("coord"), "m4", "");
        assert!(c.shared.lock().unwrap().leases.of(g.lease).is_some_and(|l| l.unconfirmed), "loaded unconfirmed");
        let late = held::Beat { sent: Some(before), ..word("m1", &[]) };
        assert!(c.member_beat(&late).released.is_empty());
        assert!(c.held("unit").contains("6/1/1"), "still its lease");
        let next = held::Beat { sent: Some(held::sent()), ..word("m1", &[]) };
        c.member_beat(&next);
        assert!(!c.held("unit").contains("6/1/1"), "its next beat ends lease {}", g.lease);
    }

    /// The 30 Oct decision: unheard 12 h, a member's leases go (a repeat costs doubled work only).
    #[test]
    fn an_away_member_s_leases_go_after_12_h() {
        let (_d, c, w) = start();
        let clock = store::clock::Virtual::new();
        c.shared.lock().unwrap().clock = clock.clone();
        measure_units(&c, 1);
        unit_offer(&c, "6/1/1");
        let g = w.ask(&ask(8192)).unwrap().expect("granted");
        c.member_beat(&word("m1", &[g.lease]));
        clock.advance(Duration::from_secs(held::AWAY_RELEASE_S - 60));
        assert!(c.expire().is_empty());
        clock.advance(Duration::from_secs(120));
        assert_eq!(c.expire().iter().map(|l| l.id).collect::<Vec<_>>(), [g.lease]);
        // Back after it: the lease is said ended; its jobs stop.
        assert_eq!(c.member_beat(&word("m1", &[g.lease])).released, [g.lease]);
    }

    /// docs/coordination.md steps 8a, 8c: a beat's answer says the lead, as its answers' headers
    /// say it (its leases' epoch, its member said); none while it leads none, while its step is
    /// taken as hung (no member said), or while its take-up's epoch isn't told yet. The headers
    /// say the epoch (`POOL_EPOCH`).
    #[test]
    fn a_beat_s_answer_says_the_lead_while_it_leads() {
        let (_d, c, w) = start();
        let lead = crate::pool::Member { id: "m-lead".into(), host: "mini".into(), app: "x".into() };
        let said = || c.member_beat(&word("m1", &[])).leading;
        assert_eq!(said(), None, "leading none");
        (c.set_epoch(841), c.set_member(Some("m-lead")), c.set_led(Some((841, lead.clone()))));
        assert_eq!(said(), Some(lead.clone()));
        c.set_member(None);
        assert_eq!(said(), None, "its pool's step taken as hung");
        c.set_member(Some("m-lead"));
        c.set_led(Some((842, lead.clone())));
        assert_eq!(said(), None, "epoch 842 taken up, its leases' epoch not told yet");
        c.set_epoch(842);
        assert_eq!(said(), Some(lead));
        w.ask(&Ask { kind: "native".into(), ..Default::default() }).ok();
        let a = w.answered().expect("answered");
        assert_eq!((a.epoch, a.member.as_deref()), (Some(842), Some("m-lead")));
        c.set_led(None);
        assert_eq!(said(), None, "stepped down");
    }

    /// The grant on disk, its answer lost to a lead crash: the restarted lead has it, unconfirmed,
    /// and its member's first beat (which can't list it) releases it at once: offered again.
    #[test]
    fn a_crash_before_the_answer_releases_the_grant() {
        let d = tempfile::tempdir().unwrap();
        let (c, _) = start_for_test(d.path(), "m4", "");
        let id = {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            let id = s.leases.grant(
                "m1",
                Work::Job { step: "unit".into(), targets: vec![("6/1/1".into(), "k".into())] },
                now,
            );
            s.save_leases();
            id
        };
        c.stop();
        let (b, _) = start_for_test(d.path(), "m4", "");
        assert!(b.held("unit").contains("6/1/1"));
        assert!(b.member_beat(&word("m1", &[])).released.is_empty());
        assert!(!b.held("unit").contains("6/1/1"), "released in the first beat");
        assert!(b.shared.lock().unwrap().leases.of(id).is_none());
    }

    /// A member's agent restarted without its job: its next beat leaves the lease out and the lead
    /// releases it in that one beat (but a lease granted within `OMIT_GRACE`: its answer may be on
    /// its way).
    #[test]
    fn a_restarted_agent_s_lost_job_is_released_in_one_beat() {
        let (_d, c, w) = start();
        let clock = store::clock::Virtual::new();
        c.shared.lock().unwrap().clock = clock.clone();
        measure_units(&c, 2);
        unit_offer(&c, "6/1/1");
        let g = w.ask(&ask(8192)).unwrap().expect("granted");
        assert!(c.member_beat(&word("m1", &[])).released.is_empty());
        assert!(c.held("unit").contains("6/1/1"), "within the grace");
        c.member_beat(&word("m1", &[g.lease]));
        clock.advance(held::OMIT_GRACE + Duration::from_secs(10));
        // The agent restarted: it holds nothing.
        c.member_beat(&word("m1", &[]));
        assert!(!c.held("unit").contains("6/1/1"));
        // (Its old job's beat, if any, is refused: it stops.)
        assert!(!w.beat(g.lease, None).unwrap());
    }

    /// Task #878 step 3: a member's beat goes from its own thread with the list its loop made last;
    /// a loop stuck after a grant posts a list without it, past the grace. Its age (`held_age_s`)
    /// keeps the lease granted after the list was made; a list made after the grant releases it.
    #[test]
    fn a_stuck_loop_s_old_list_releases_no_later_grant() {
        let (_d, c, w) = start();
        let clock = store::clock::Virtual::new();
        c.shared.lock().unwrap().clock = clock.clone();
        measure_units(&c, 2);
        unit_offer(&c, "6/1/1");
        let g = w.ask(&ask(8192)).unwrap().expect("granted");
        clock.advance(held::OMIT_GRACE * 3);
        // (The list made a moment before the grant, posted since by the beat's thread.)
        let age = (held::OMIT_GRACE * 3).as_secs() + 1;
        assert!(c.member_beat(&held::Beat { held_age_s: age, ..word("m1", &[]) }).released.is_empty());
        assert!(c.held("unit").contains("6/1/1"), "granted after the list was made");
        c.member_beat(&word("m1", &[]));
        assert!(!c.held("unit").contains("6/1/1"), "a list made after the grant leaves it out");
        assert!(!w.beat(g.lease, None).unwrap());
    }

    /// Task #1104: a member's beat carrying its jobs' spans: kept by the lead by job id, from where
    /// it has them (a beat posted again adds nothing), its answer saying it takes them and what it
    /// has; the page reads the job whole at `GET /api/job/<id>`, no key; a job of no spans is
    /// legacy; a beat carrying none is answered with none.
    #[test]
    fn a_member_s_jobs_spans_reach_the_lead_and_the_page() {
        let (_d, _c, w) = start();
        let job: jobrt::jobid::JobId = "5-1794000000001".parse().unwrap();
        let meta = jobspans::Meta {
            name: "unit 6/1/1".into(),
            worker: "m1".into(),
            host: "m1".into(),
            start: 1000,
            ..Default::default()
        };
        let s = [
            r#"{"k":"h","v":1,"start_us":1000000000,"kind":"unit","pid":1}"#,
            r#"{"k":"s","id":"1","name":"sampling","t0":0,"t1":2000000,"w":[500000,0,0,0]}"#,
            r#"{"k":"w","on":"nas","t0":10,"t1":500010,"n":3,"busy":400000}"#,
        ]
        .map(|l| format!("{l}\n"))
        .concat();
        let chunk = jobspans::Chunk {
            job,
            meta: Some(meta),
            s_at: 0,
            s: s.clone(),
            l_at: 0,
            l: "=== run of unit 6/1/1 ===\n".into(),
            end: false,
        };
        let b = held::Beat { spans: vec![chunk], ..word("m1", &[]) };
        let a = w.pool_beat(&b).unwrap();
        assert!(a.speaks.iter().any(|x| x == beats::SPANS), "{:?}", a.speaks);
        assert_eq!(a.spans.len(), 1);
        assert_eq!((a.spans[0].s, a.spans[0].meta, a.spans[0].done), (s.len() as u64, true, false));
        assert_eq!(w.pool_beat(&b).unwrap().spans, a.spans, "posted again: nothing added");
        assert!(w.pool_beat(&word("m1", &[])).unwrap().spans.is_empty(), "a beat carrying none");
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let get = |p: &str| send(&addr, "GET", p, None, &[], &serde_json::json!({}));
        let (code, _, v) = get(&format!("/api/job/{job}"));
        assert_eq!(code, 200, "{v}");
        assert_eq!(
            (v["legacy"].as_bool(), v["running"].as_bool(), v["name"].as_str()),
            (Some(false), Some(true), Some("unit 6/1/1"))
        );
        assert_eq!(v["spans"][0]["kind"], "job");
        let sp = &v["spans"][1];
        assert_eq!(
            (sp["name"].as_str(), sp["t0"].as_f64(), sp["t1"].as_f64()),
            (Some("sampling"), Some(1000.0), Some(1002.0))
        );
        assert_eq!(
            (sp["parent"].as_str(), sp["kind"].as_str(), sp["attrs"]["nas_s"].as_f64()),
            (Some("job"), Some("phase"), Some(0.5))
        );
        assert_eq!(v["waits"][0]["on"], "nas");
        assert_eq!(v["log"]["lines"][0]["text"], "=== run of unit 6/1/1 ===");
        // (The history's other runs around it, none here: jobspans::relate's tests.)
        assert_eq!((v["runs"].as_array().map(Vec::len), v["beside"].as_array().map(Vec::len)), (Some(0), Some(0)));
        // (Its step's medians, the page's from the timings: a page reads them, no key.)
        let (code, _, t) = send(&addr, "POST", "/api/timings", None, &[], &serde_json::json!({ "kind": "unit" }));
        assert_eq!((code, t["runs"].is_array()), (200, true), "{t}");
        let (code, _, v) = get("/api/job/5-2");
        assert_eq!((code, v["legacy"].as_bool(), v["runs"].is_array()), (200, Some(true), true));
        assert_eq!(get("/api/job/nope").0, 400);
    }

    /// A member's beat, with its heartbeat.
    fn heard_beat(m: &str) -> held::Beat {
        let heartbeat = crate::agent::membership::Heartbeat {
            pool: crate::pool::Beat { member: m.into(), host: format!("{m}-host"), beat: 1, ..Default::default() },
            ..Default::default()
        };
        held::Beat {
            member: m.into(),
            heartbeat: Some(heartbeat),
            status: Some(serde_json::json!({ "host": format!("{m}-host") })),
            ..Default::default()
        }
    }

    /// docs/coordination.md step 4: the members' beats are in the store, so a lead's restart has
    /// them (for the page and the members' answers) before their next beats.
    #[test]
    fn a_lead_s_restart_keeps_the_members_beats() {
        let d = tempfile::tempdir().unwrap();
        let (c, _) = start_for_test(&d.path().join("coord"), "m4", "");
        c.set_beats(Some(std::sync::Arc::default()));
        c.member_beat(&heard_beat("m1"));
        drop(c);
        let (c, _) = start_for_test(&d.path().join("coord"), "m4", "");
        let b = std::sync::Arc::new(beats::Beats::default());
        c.set_beats(Some(b.clone()));
        let heard = b.fresh(held::wall(&c.shared.lock().unwrap()));
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].beat.pool.host, "m1-host");
        assert!(heard[0].status.is_none(), "its status not kept: the next beat brings it");
    }

    /// Task #913: the lead's status is answered again whenever its file was written again, even
    /// with the same bytes within one tick of the clock (each write a new file renamed into place),
    /// not while it wasn't; an unparsable file answers no token, so the next ask reads it again.
    #[test]
    fn the_lead_s_status_is_sent_again_only_once_written_again() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("coord");
        let p = d.path().join("status.json");
        assert!(status_beside(&dir, None).at.is_none());
        store::whole::write(&p, b"{\"host\":\"m4\"}").unwrap();
        let a = status_beside(&dir, None);
        assert_eq!(a.v.unwrap()["host"], "m4");
        let same = status_beside(&dir, a.at);
        assert!(same.v.is_none() && same.at == a.at, "unchanged: not read");
        let t = std::fs::metadata(&p).unwrap().modified().unwrap();
        store::whole::write(&p, b"{\"host\":\"m4\"}").unwrap();
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        let b = status_beside(&dir, a.at);
        assert!(b.at != a.at && b.v.is_some(), "rewritten, its time the same: sent again");
        std::fs::write(&p, b"{\"host\":").unwrap();
        let c = status_beside(&dir, b.at);
        assert!(c.at.is_none() && c.v == Some(serde_json::Value::Null));
    }

    /// Task #992: a job's run is from its start as its beats say it (its process's, carried through
    /// a take-over), not its lease's grant: a lease read back at a lead's restart is younger than
    /// its job. Its end's time, the forecast's, the scheduler's record's and the status's time run
    /// say its run; the view its lease shows leaves its run out (its work moved or not by what it
    /// does).
    #[test]
    fn a_job_s_run_is_from_its_start_not_its_lease() {
        let (_d, c, w) = start();
        measure_units(&c, 1);
        unit_offer(&c, "6/1/1");
        let g = w.ask(&ask(8192)).unwrap().expect("granted");
        let live = |ran: u64| crate::agent::jobs::Live { ran_s: Some(ran), targets: 1, ..Default::default() };
        assert!(w.beat_told(g.lease, None, Some(live(600)), None).unwrap().0);
        let (_, leased, _, _) = c.for_forecast();
        assert!((600..700).contains(&leased[0].3), "{leased:?}");
        // (The scheduler's record, which the forecast packs from, has it running since its start.)
        let ran = unix_now() - c.sched_state().leases[0].granted_at;
        assert!((600..700).contains(&ran), "{ran}");
        let s = c.shared.lock().unwrap();
        let l = s.leases.of(g.lease).unwrap();
        assert!(l.taken_up() && l.live.as_ref().unwrap().ran_s.is_none());
        drop(s);
        w.fail(g.lease, "exit status: 1", None).unwrap();
        let fail = c.history_since(0).into_iter().find(|e| e.kind == "fail").unwrap();
        assert!(fail.secs.is_some_and(|x| (600.0..700.0).contains(&x)), "{fail:?}");
    }

    /// `scenic pool release <member>`: the owner releases an away member's leases.
    #[test]
    fn the_owner_releases_a_member_s_leases() {
        let (_d, c, w) = start();
        measure_units(&c, 1);
        unit_offer(&c, "6/1/1");
        let g = w.ask(&ask(8192)).unwrap().expect("granted");
        c.member_beat(&word("m1", &[g.lease]));
        let (code, v) = w.post_json("/pool/release", &serde_json::json!({ "member": "m1" })).unwrap();
        assert_eq!(code, 200);
        assert_eq!(v["released"].as_array().map(Vec::len), Some(1));
        assert!(!c.held("unit").contains("6/1/1"));
    }

    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::{header, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use std::io::Read;
    use tower::ServiceExt;

    fn gzip_app() -> Router {
        let big = serde_json::to_vec(&(0..4000).map(|i| format!("6/{i}/7")).collect::<Vec<_>>()).unwrap();
        let bytes = |ctype: &'static str, status: StatusCode| {
            let b = vec![7u8; 5000];
            move || async move { (status, [(header::CONTENT_TYPE, ctype)], b) }
        };
        Router::new()
            .route("/json", get(move || async move { ([(header::CONTENT_TYPE, "application/json")], big) }))
            .route("/tiny", get(|| async { ([(header::CONTENT_TYPE, "application/json")], "{}") }))
            .route("/pack", get(bytes("application/octet-stream", StatusCode::OK)))
            .route("/webp", get(bytes("image/webp", StatusCode::OK)))
            .route("/tar", get(bytes("application/x-tar", StatusCode::OK)))
            .route(
                "/part",
                get(|| async {
                    (
                        StatusCode::PARTIAL_CONTENT,
                        [(header::CONTENT_TYPE, "text/plain"), (header::CONTENT_RANGE, "bytes 0-4999/9000")],
                        vec![7u8; 5000],
                    )
                }),
            )
            .layer(tower_http::compression::CompressionLayer::new().compress_when(http::compressible()))
    }

    async fn gzip_ask(path: &str, accept: Option<&str>) -> (Option<String>, Vec<u8>) {
        let mut req = Request::get(path);
        if let Some(a) = accept {
            req = req.header(header::ACCEPT_ENCODING, a);
        }
        let r = gzip_app().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let enc = r.headers().get(header::CONTENT_ENCODING).map(|v| v.to_str().unwrap().to_string());
        (enc, axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap().to_vec())
    }

    /// Task #792: a client that asks gets a big JSON answer gzipped, the same body once decoded; one that
    /// doesn't, plain; raw bytes, images, tars and parts of a file are never touched; a tiny answer isn't.
    #[tokio::test]
    async fn gzip_for_big_answers_asked_for() {
        let (enc, plain) = gzip_ask("/json", None).await;
        assert_eq!(enc, None);
        let (enc, zipped) = gzip_ask("/json", Some("gzip, deflate, br")).await;
        assert_eq!(enc.as_deref(), Some("gzip"));
        assert!(zipped.len() * 3 < plain.len(), "{} of {}", zipped.len(), plain.len());
        let mut back = Vec::new();
        flate2::read::GzDecoder::new(&zipped[..]).read_to_end(&mut back).unwrap();
        assert_eq!(back, plain);
        for p in ["/tiny", "/pack", "/webp", "/tar", "/part"] {
            let (enc, body) = gzip_ask(p, Some("gzip")).await;
            assert_eq!((enc, body.len() > 5), (None, p != "/tiny"), "{p}");
        }
    }

    /// Task #423: a lease lapsed for its worker's silence says so in the history, never nothing.
    #[test]
    fn a_lapse_says_why() {
        let now = Instant::now();
        let mut l = Leases::new(Duration::from_millis(10));
        let id =
            l.grant("m1 #2", Work::Job { step: "unit".into(), targets: vec![("6/12/25".into(), "k".into())] }, now);
        let gone = l.expire(now + Duration::from_millis(20));
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].id, id);
        let why = lapse_why(&gone[0]);
        assert!(why.starts_with("unit 6/12/25: no word from m1 #2 for 10 min"), "{why}");
    }

    /// A stop returns whatever a blocking task of the coordinator waits on (a stat of a NAS that
    /// doesn't answer, here one that never returns), its listener kept: no clock decides it.
    #[test]
    fn a_stop_returns_while_a_blocking_task_never_does() {
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(&d.path().join("a"), "m4", "");
        let (tx, rx) = std::sync::mpsc::channel();
        *http::TEST_BLOCKED.lock().unwrap() = Some(tx);
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "a page");
        let asked = std::thread::spawn(move || w.get_bytes("/work/test-block").is_err());
        // (Its blocking task under way, for good; a request that never reached it fails here.)
        rx.recv_timeout(WATCHDOG).expect("the request reached its handler");
        c.stop();
        assert!(port_kept(port), "its listener kept for the next");
        // (The request's connection ended with the runtime: it fails, it doesn't hang.)
        assert!(asked.join().unwrap());
    }

    use store::testkit::WATCHDOG;

    /// The next coordinator, this process's (a member that takes the lead again), starts on the port
    /// a stopped one answered on, a request answered by it before: it takes the listener the first
    /// kept (no other process could take the port between), no wait and no retry. It answers
    /// there, the state the first left loaded.
    #[test]
    fn the_next_coordinator_starts_on_the_port_a_stopped_one_answered_on() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("a");
        let (c, port) = start_for_test(&dir, "m4", "");
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        w.ask(&ask(4096)).unwrap();
        c.stop();
        // (Held meanwhile: another process's listen there is refused.)
        assert_eq!(port_free(port).unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
        let next = Coordinator::start(crate::agent::seam::for_tests(), &dir, port, "m4", "").unwrap();
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], next.contact.token.clone(), "m1");
        w.ask(&ask(4096)).unwrap();
    }

    /// A pool lead's coordinator whose agent hasn't said it may grant for `UNTOLD_S` (held up, or
    /// just woken before its step: its view maybe old) grants nothing; told again, it does.
    #[test]
    fn a_lead_not_stepped_for_a_stall_grants_nothing() {
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(&d.path().join("a"), "m4", "");
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        c.set_moving(None);
        c.shared.lock().unwrap().told = Some(wall_now() - crate::coord::UNTOLD_S - 1);
        let e = w.ask(&ask(4096)).unwrap_err();
        assert!(format!("{e:#}").contains("not stepped"), "{e:#}");
        assert!(c.ask_own(&ask(4096), &BTreeSet::new(), 0).is_none());
        c.set_moving(None);
        w.ask(&ask(4096)).unwrap();
        // A step's checks, then a hang (a write on the share) before the tell: told as of the
        // checks, it grants nothing once `UNTOLD_S` has passed since them.
        c.set_moving_as_of(None, wall_now() - crate::coord::UNTOLD_S - 1);
        assert!(format!("{:#}", w.ask(&ask(4096)).unwrap_err()).contains("not stepped"));
        c.set_moving_as_of(None, wall_now() - 5);
        w.ask(&ask(4096)).unwrap();
    }

    /// Task #1119: a lead's beats' answers say how to reach it (its addresses, its page) once its
    /// agent asked (`reach`), and only while it leads.
    #[test]
    fn a_leads_answers_say_how_to_reach_it() {
        let (_d, c, _w) = start();
        let b = held::Beat { member: "m-0000000000000001".into(), ..Default::default() };
        assert_eq!(c.member_beat(&b).reach, None, "not leading: nothing");
        let contact = c.reach();
        let m = crate::pool::Member { id: "m-00000000000000aa".into(), host: "m6".into(), app: "dev".into() };
        {
            let mut s = c.shared.lock().unwrap();
            let e = s.leases.epoch;
            s.led = Some((e, m.clone()));
            s.pool_member = Some(m.id.clone());
        }
        let a = c.member_beat(&b);
        assert_eq!(a.leading.map(|l| l.id), Some(m.id));
        assert_eq!(a.reach, Some(held::Reach { urls: contact.urls, page: None }));
    }

    /// #666 (25 Oct, the mini: its loop stuck ~10 min on the NAS lost a worldwide job at 56 %, and a
    /// second was granted): past the TTL with no beat the leases the lead's slots run (`keep_own`)
    /// stay, renewable and finishable; one of the lead's whose job ended unsaid lapses, as a member's
    /// does; a job of no targets blocks another of its step, and is held again once its holder's
    /// lapsed.
    #[test]
    fn a_stalled_loop_keeps_the_leads_running_leases() {
        let (_d, c, _w) = start();
        let clock = store::clock::Virtual::new();
        c.shared.lock().unwrap().clock = clock.clone();
        let z8 = c.hold("buildings", &[]).unwrap();
        let unit = c.hold("unit", &[("6/1/1".into(), "k".into())]).unwrap();
        let dead = c.hold("unit", &[("6/1/2".into(), "k".into())]).unwrap();
        let member = {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            s.leases.grant("m1", Work::Job { step: "gc".into(), targets: Vec::new() }, now)
        };
        c.keep_own([(z8, 0), (unit, 1)].into());
        // No duplicate of a job of no targets, the lead's or a member's, with targets or none.
        assert_eq!(c.hold("buildings", &[]), None);
        assert_eq!(c.hold("gc", &[]), None);
        assert_eq!(c.hold("gc", &[("x".into(), "k".into())]), None);
        clock.advance(TTL + Duration::from_secs(60));
        let gone: BTreeSet<u64> = c.expire().iter().map(|l| l.id).collect();
        assert_eq!(gone, [dead, member].into(), "a job ended unsaid lapses as a member's does");
        assert_eq!(c.hold("buildings", &[]), None, "the lead's job still holds its step");
        assert!(c.renew_live(z8, None, None));
        assert!(c.held("unit").contains("6/1/1") && !c.held("unit").contains("6/1/2"));
        // Its job ended, the loop still stuck: finished all the same, past its deadline.
        c.finish(unit, &[]);
        assert!(!c.held("unit").contains("6/1/1"));
        // Said no more (its job gone): z8's lapses too.
        c.keep_own(BTreeMap::new());
        clock.advance(TTL + Duration::from_secs(60));
        assert_eq!(c.expire().iter().map(|l| l.id).collect::<Vec<_>>(), [z8]);
        // The member's gone: its step is the lead's to hold.
        assert!(c.hold("gc", &[]).is_some());
    }

    fn start() -> (tempfile::TempDir, Coordinator, client::Client) {
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", "");
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        (d, c, w)
    }

    /// A member's requests one after another share one kept-alive connection (task #958), and a
    /// coordinator stopped and started again is reached at once on a new one.
    #[test]
    fn a_members_requests_keep_one_connection() {
        let (d, c, w) = start();
        for _ in 0..200 {
            w.beat(1, None).unwrap();
        }
        assert_eq!(c.connections_taken(), 1);
        let token = c.contact.token.clone();
        let port = c.port;
        drop(c);
        let c = Coordinator::start_on(
            crate::agent::seam::for_tests(),
            &d.path().join("coord"),
            listeners_on(port).unwrap(),
            "m4",
            "",
        )
        .unwrap();
        assert_eq!(c.contact.token, token);
        w.new_round();
        w.beat(1, None).unwrap();
        assert!(!w.round_failed());
        assert_eq!(c.connections_taken(), 1);
    }

    /// `start`, a member's broker.
    fn start_broker() -> (tempfile::TempDir, Broker, client::Client) {
        let d = tempfile::tempdir().unwrap();
        let (c, port) = broker::start_for_test(&d.path().join("coord"), "m4", "");
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact().token.clone(), "m1");
        (d, c, w)
    }

    /// Z6 tiles 6/1/1 to 6/1/`n` measured: 3 GB, a minute, a thread each.
    fn measure_units(c: &Coordinator, n: usize) {
        for i in 1..=n {
            let sizes = [("threads".to_string(), 1)].into();
            let cost =
                Cost { peak_mb: 3000, secs: 60, worker: None, v: cost_version("unit"), sizes, ..Default::default() };
            c.add_costs(&[(format!("6/1/{i}"), cost)]);
        }
    }

    fn ask(mem_mb: u64) -> Ask {
        Ask {
            worker: "m1".into(),
            kind: "native".into(),
            can: vec!["unit".into()],
            mem_mb,
            cores: 8,
            ..Default::default()
        }
    }

    #[test]
    fn asks_parse_with_and_without_a_capacity() {
        // An older agent's ask: no capacity, the rest as before.
        let old = r#"{"worker":"m1","kind":"native","can":["unit"],"mem_mb":6144,"cores":8,"max":6,"disk_mb":90000}"#;
        let a: Ask = serde_json::from_str(old).unwrap();
        assert_eq!((a.mem_mb, a.disk_mb, a.cap.clone()), (6144, Some(90_000), None));
        assert!(!serde_json::to_string(&a).unwrap().contains("cap"), "none said: none written");
        // A newer one's: its capacity, a field this app doesn't know ignored, ones missing defaulted.
        let new = r#"{"worker":"m1","can":["unit"],"mem_mb":6144,"cap":{"at":5,"limit_mb":12288,"held_mb":2000,"mem_mb":8000,"cores":8,"cores_free":6,"disk_mb":50000,"in_use":true,"ac":false,"battery":54,"nas":true,"home":true,"guard":true,"leases":[3,4],"nas_share":0.5}}"#;
        let a: Ask = serde_json::from_str(new).unwrap();
        let cap = a.cap.clone().unwrap();
        assert_eq!(
            (cap.limit_mb, cap.mem_mb, cap.cores_free, cap.disk_mb, cap.reserved_mb, cap.battery, cap.leases.clone()),
            (12_288, 8000, 6, 50_000, 0, Some(54), vec![3, 4])
        );
        assert!(cap.in_use && !cap.ac && cap.nas);
        let partial: Capacity = serde_json::from_str(r#"{"limit_mb":1}"#).unwrap();
        assert_eq!(partial, Capacity { limit_mb: 1, ..Default::default() });
        // Round trip.
        assert_eq!(serde_json::from_str::<Ask>(&serde_json::to_string(&a).unwrap()).unwrap().cap, Some(cap));
    }

    #[test]
    fn the_coordinator_keeps_each_members_capacity() {
        let (_d, c, w) = start();
        c.offer_units("2026-09-28", vec![("6/1/1".into(), "k1".into(), 100 << 20)]);
        // The lead's own, then a member's from its ask; an older member's ask says none.
        c.set_capacity(Some(Capacity { at: unix_now(), limit_mb: 36_000, cores: 10, ac: true, ..Default::default() }));
        let cap = Capacity {
            at: unix_now(),
            limit_mb: 12_288,
            mem_mb: 9000,
            cores: 8,
            cores_free: 7,
            disk_mb: 40_000,
            nas: true,
            home: true,
            leases: vec![],
            ..Default::default()
        };
        w.ask(&Ask { cap: Some(cap.clone()), ..ask(4096) }).unwrap();
        let old = client::Client::at(w.urls(), c.contact.token.clone(), "old");
        old.ask(&ask(4096)).unwrap();
        let caps = c.capacities();
        assert_eq!(
            caps.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            ["m4", "m1"],
            "the lead's first; the older member's none"
        );
        assert_eq!(caps[0].1.limit_mb, 36_000);
        assert_eq!(caps[1].1, cap);
        // A capacity past CAP_FRESH_S (a busy member's last ask) left out, though its worker is around.
        c.shared.lock().unwrap().workers.get_mut("m1").unwrap().cap.as_mut().unwrap().at = unix_now() - CAP_FRESH_S;
        assert_eq!(c.capacities().len(), 1);
        // Shown by the swarm, for the build page.
        let s = c.shared.lock().unwrap();
        assert_eq!(s.workers["m1"].cap.as_ref().map(|c| c.mem_mb), Some(9000), "kept, though stale");
        assert!(s.workers["old"].cap.is_none());
    }

    /// Task #517: the NAS as the lead sees it: the probes kept, the limits, the gate's reading and
    /// the disks', and the pool's traffic, the members' with a measure summed.
    #[test]
    fn the_nas_mount_is_named_from_what_it_mounts() {
        let m = NasMount::of("//brandontsang@fishandchips.local/personal", "smbfs", 7);
        assert_eq!(m, NasMount { name: "fishandchips".into(), proto: "SMB".into(), free: 7 });
        assert_eq!(NasMount::of("nas.lan:/volume1/x", "nfs", 0).name, "nas.lan");
        assert_eq!(
            NasMount::of("/dev/disk3s1", "apfs", 0),
            NasMount { name: "dev".into(), proto: "apfs".into(), free: 0 }
        );
    }

    /// Task #634: the pool's NAS calls, the members' with a measure summed.
    #[test]
    fn the_pool_calls_sum_the_members_saying_them() {
        let cap = |c| ("m".to_string(), Capacity { nas_calls: c, ..Default::default() });
        assert_eq!(pool_calls(&[cap(None)]), None);
        assert_eq!(
            pool_calls(&[cap(Some([2.0, 0.5, 12.0])), cap(None), cap(Some([1.0, 0.0, 12.0]))]),
            Some([3.0, 0.5, 24.0])
        );
    }

    #[test]
    fn the_status_shows_the_nas_as_the_lead_sees_it() {
        let (_d, c, w) = start();
        assert_eq!(c.nas_view(), None, "nothing probed or read yet");
        let mut tr = [0.0; 7];
        tr[0] = 12.5;
        tr[3] = 4.0;
        c.set_capacity(Some(Capacity {
            at: unix_now(),
            nas_traffic: Some(tr),
            nas_ms: Some(6.5),
            nas_floor_ms: Some(6.5),
            nas_at: unix_now(),
            ..Default::default()
        }));
        w.ask(&Ask {
            cap: Some(Capacity { at: unix_now(), nas_traffic: Some(tr), ..Default::default() }),
            ..ask(4096)
        })
        .unwrap();
        let old = client::Client::at(w.urls(), c.contact.token.clone(), "old");
        old.ask(&Ask { cap: Some(Capacity { at: unix_now(), ..Default::default() }), ..ask(4096) }).unwrap();
        let p = jobrt::budget::nas::Probe { at: unix_now(), bytes_s: 80e6, creates_s: 40.0, ..Default::default() };
        {
            let mut s = c.shared.lock().unwrap();
            s.nas_probes = vec![p];
            s.nas_own = jobrt::budget::nas::Probes(vec![p]).limits(None);
            let k = jobrt::budget::nas::Tuning::default();
            let answers = super::pool_answers(&s.capacities(&c.me), &BTreeSet::new(), unix_now(), &k);
            let m4 = jobrt::budget::nas::Answer {
                mac: "m4".into(),
                ms: 6.5,
                floor_ms: 6.5,
                fresh: true,
                ..Default::default()
            };
            assert_eq!(answers, [m4], "the lead's own; m1 and old measuring none");
            let busy = [60.0, 91.0];
            let sample = jobrt::budget::nas::Sample {
                t: unix_now(),
                answers: &answers,
                blind: false,
                busy: Some(&busy),
                pct: 85,
                in_use: 600,
                moving: &[],
                wants: None,
            };
            s.nas_pace.read(&sample, &k);
            s.nas_disks = vec![60.0, 91.0];
        }
        let v = c.nas_view().unwrap();
        assert_eq!(v.probes, vec![p]);
        assert_eq!(v.limits.map(|l| l.bytes_s), Some(80e6));
        assert_eq!((v.load_pct, v.target_pct), (Some(91.0), 85));
        let r = v.pace.as_ref().unwrap();
        assert_eq!(
            (r.in_use, r.verdict, v.window),
            (600, jobrt::budget::nas::Verdict::Cut, 300),
            "started at what is in use, over the target: half"
        );
        assert_eq!(r.counted.as_ref().map(|a| (a.mac.as_str(), a.ms, a.floor_ms)), Some(("m4", 6.5, 6.5)));
        assert_eq!(v.tuning, jobrt::budget::nas::Tuning::default(), "the bounds as set: none, the defaults");
        assert_eq!(v.disks_pct, vec![60.0, 91.0]);
        let t = v.traffic.unwrap();
        assert_eq!((t[0], t[3], t[2]), (25.0, 8.0, 0.0), "the lead's and m1's summed; the unmeasured left out");
        // A disk read as NaN: left out, and the status still reads back.
        c.shared.lock().unwrap().nas_disks = vec![f64::NAN, 50.0];
        let v = c.nas_view().unwrap();
        assert_eq!(v.disks_pct, vec![50.0]);
        let back: NasView = serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        assert_eq!(back, v);
        // A lead on an app writing its reading another way (a held one without its reason, as
        // 20261119-1219-c25a53c5f wrote it): read as none, never as a held reading saying no why.
        let old = serde_json::json!({"window": 50, "pace": {"at": 1795100241, "past": false, "load_pct": 10.4,
            "in_use": 0, "fresh": true, "verdict": "held"}});
        let back: NasView = serde_json::from_value(old).unwrap();
        assert_eq!((back.pace, back.window), (None, 50));
    }

    fn handoff(units: &[(&str, &str)]) -> Handoff {
        let changes = units
            .iter()
            .map(|(u, _)| {
                (
                    format!("base/{}", u.replace('/', "-")),
                    Some(format!("base/{}.0000000000000003.base", u.replace('/', "-"))),
                )
            })
            .collect();
        Handoff {
            changes,
            done: Some(("unit".into(), units.iter().map(|(u, k)| (u.to_string(), k.to_string())).collect())),
            ..Default::default()
        }
    }

    #[test]
    fn a_cost_measured_another_way_says_nothing_of_memory() {
        // Terrain measured holding its whole z3 tile (before it wrote a z6 tile at a time): its
        // estimate instead; measured since: what it took.
        let mut costs = BTreeMap::new();
        costs.insert(
            cost_key("terrain-hi", "3/0/2"),
            Cost { peak_mb: 32_900, secs: 3000, worker: None, v: 0, ..Default::default() },
        );
        assert_eq!(job_peak(crate::agent::seam::for_tests(), &costs, "terrain-hi", "3/0/2", 2400), 2400);
        costs.insert(
            cost_key("terrain-hi", "3/0/2"),
            Cost { peak_mb: 2100, secs: 3000, worker: None, v: cost_version("terrain-hi"), ..Default::default() },
        );
        assert_eq!(job_peak(crate::agent::seam::for_tests(), &costs, "terrain-hi", "3/0/2", 2400), 2100);
        // Slope likewise (written a z6 tile at a time too); other steps' measures stand.
        costs.insert(
            cost_key("slope-hi", "3/0/2"),
            Cost { peak_mb: 20_000, secs: 300, worker: None, v: 0, ..Default::default() },
        );
        assert_eq!(job_peak(crate::agent::seam::for_tests(), &costs, "slope-hi", "3/0/2", 2000), 2000);
        costs.insert(
            cost_key("peaks", "6/1/1"),
            Cost { peak_mb: 5000, secs: 300, worker: None, v: cost_version("peaks"), ..Default::default() },
        );
        assert_eq!(job_peak(crate::agent::seam::for_tests(), &costs, "peaks", "6/1/1", 2500), 5000);
    }

    /// One dense z6 tile measured the way z6 tiles run now doesn't keep the others, not yet measured, off
    /// a 12 GB worker: they go by their extracts' guess (crate::needs::GUESS_FIRST), it by its own.
    #[test]
    fn a_dense_unit_leaves_the_small_ones_to_a_12_gb_worker() {
        let (_d, c, w) = start();
        let units: Vec<(String, String, u64)> =
            (1..=3).map(|i| (format!("6/1/{i}"), format!("k{i}"), 100 << 20)).collect();
        c.offer_units("2026-09-28", units);
        c.add_costs(&[(
            "6/1/1".into(),
            Cost { peak_mb: 14_000, secs: 600, worker: None, v: cost_version("unit"), ..Default::default() },
        )]);
        let g = w.ask(&Ask { ..ask(12 << 10) }).unwrap().unwrap();
        let Granted::Job { targets, .. } = &g.work else { panic!("a job") };
        // (Its first: a job a target while none has a time measured.)
        assert_eq!(targets.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), ["6/1/2"]);
    }

    #[test]
    fn the_history_and_the_swarm_say_what_happened_and_why() {
        let (_d, c, w) = start();
        let units: Vec<(String, String, u64)> =
            (1..=3).map(|i| (format!("6/1/{i}"), format!("k{i}"), 100 << 20)).collect();
        c.offer_units("2026-09-28", units);
        // A worker that spares 4 GB takes two z3 tiles (the third too big), hands one back.
        // (Each measured: a z6 tile not measured would take its step's largest, crate::needs.)
        for (u, mb) in [("6/1/1", 9000), ("6/1/2", 3000), ("6/1/3", 3000)] {
            c.shared.lock().unwrap().costs.insert(
                u.into(),
                Cost { peak_mb: mb, secs: 60, worker: None, v: cost_version("unit"), ..Default::default() },
            );
        }
        let g = w.ask(&Ask { ..ask(4096) }).unwrap().unwrap();
        let Granted::Job { targets, .. } = &g.work else { panic!("a job") };
        let one: Vec<(&str, &str)> = targets.iter().take(1).map(|(t, k)| (t.as_str(), k.as_str())).collect();
        w.done(&Done { worker: "m1".into(), lease: g.lease, handoff: Some(handoff(&one)), ..Default::default() })
            .unwrap();
        c.note(history::Event {
            worker: Some("m4".into()),
            targets: vec!["ohio".into()],
            ..history::Event::new("catalog")
        });
        // What happened, in order, after a number.
        let (code, h) = w.post_json("/api/history", &serde_json::json!({ "since": 0 })).unwrap();
        assert_eq!(code, 200);
        let kinds: Vec<&str> = h["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["agent", "worker", "lease", "done", "catalog"]);
        let last = h["seq"].as_u64().unwrap();
        assert!(w.post_json("/api/history", &serde_json::json!({ "since": last })).unwrap().1["events"]
            .as_array()
            .unwrap()
            .is_empty());
        // The swarm: the history's number and the hours; the worker's fit (the z3 tile it holds, the one
        // too big for it); the tasks by state.
        let (_, sw) = w.post_json("/api/swarm", &serde_json::json!({})).unwrap();
        assert_eq!(sw["seq"].as_u64(), Some(last));
        assert_eq!(sw["rates"]["rows"].as_array().unwrap().len(), 24);
        let m1 = sw["workers"].as_array().unwrap().iter().find(|x| x["name"] == "m1").unwrap();
        let fit = &m1["fit"][0];
        assert_eq!(
            (fit["offered"].as_u64(), fit["done"].as_u64(), fit["too_big"].as_u64(), fit["fits"].as_u64()),
            (Some(3), Some(1), Some(1), Some(1))
        );
        assert!(sw["tasks"].is_object() && sw["leases"].as_array().unwrap().is_empty());
        // (Task #409) the view the lead writes: the same workers, tasks and task_mb, its times as
        // unix seconds, and the same until something changes.
        let v = view_of(&c.shared.lock().unwrap());
        assert_eq!((&v["tasks"], &v["task_mb"], &v["pause"]), (&sw["tasks"], &sw["task_mb"], &sw["pause"]));
        let vm1 = v["workers"].as_array().unwrap().iter().find(|x| x["name"] == "m1").unwrap();
        assert_eq!((&vm1["fit"], &vm1["label"], &vm1["done"]), (&m1["fit"], &m1["label"], &m1["done"]));
        assert!(vm1["seen"].as_u64().unwrap() + 5 >= unix_now() && vm1.get("seen_s").is_none());
        assert_eq!(view_of(&c.shared.lock().unwrap()), v);
    }

    #[test]
    fn a_runs_timings_come_with_its_hand_off_and_are_read_from_another_mac() {
        use jobrt::timings::{PhaseRec, RunRec};
        let (d, c, w) = start();
        c.offer_units("2026-09-28", vec![("6/1/1".into(), "k1".into(), 100 << 20)]);
        let g = w.ask(&ask(4096)).unwrap().unwrap();
        let run = |kind: &str, host: &str| RunRec {
            v: 1,
            kind: kind.into(),
            host: host.into(),
            wall_s: 10.0,
            ok: true,
            phases: vec![PhaseRec { name: "reading records".into(), wall_s: 1.0, n: 1, ..Default::default() }],
            ..Default::default()
        };
        // A member's, with its hand-off (its host as its lease says, whatever it said); this Mac's own.
        assert_eq!(
            w.done(&Done {
                lease: g.lease,
                handoff: Some(handoff(&[("6/1/1", "k1")])),
                timings: Some(run("unit", "someone")),
                ..Default::default()
            })
            .unwrap(),
            client::Handed::Taken
        );
        c.add_timings(&run("gc", "m4"));
        let kept = jobrt::timings::read_log(&d.path().join("coord/timings.jsonl"));
        assert_eq!(
            kept.iter().map(|r| (r.kind.as_str(), r.host.as_str())).collect::<Vec<_>>(),
            [("unit", "m1"), ("gc", "m4")]
        );
        // (Task #1103: a record that names no run, an older job's, kept under its lease's.)
        assert_eq!(kept[0].job, Some(jobrt::jobid::JobId { epoch: g.epoch, n: g.lease }));
        // Asked from another Mac: a kind's last runs.
        let (code, v) = w.post_json("/api/timings", &serde_json::json!({ "kind": "unit", "last": 5 })).unwrap();
        assert_eq!(code, 200);
        let runs: Vec<RunRec> = serde_json::from_value(v["runs"].clone()).unwrap();
        assert_eq!(runs, kept[..1]);
        // An older worker's done, without them, or one whose don't read: nothing kept, nothing refused.
        let body = serde_json::json!({ "worker": "m1", "lease": 999 });
        assert!(serde_json::from_value::<Done>(body).unwrap().timings.is_none());
        let body = serde_json::json!({ "worker": "m1", "lease": 999, "timings": { "kind": 5 } });
        assert!(serde_json::from_value::<Done>(body).unwrap().timings.is_none());
        // One with no CPU time and its phases' classes, as an older record has them.
        let page = serde_json::json!({ "v": 1, "kind": "task tail", "id": "task 7", "start": 1, "wall_s": 9.5, "ok": true, "untimed_s": 0.5, "overhead_s": 0, "phases": [{ "name": "fetching its files from the coordinator", "class": "net", "wall_s": 2.0, "n": 1, "bytes": 1000, "files": 3 }, { "name": "sampling the elevations (elev)", "class": "mixed", "wall_s": 7.0, "n": 1, "bytes": 0, "files": 0 }] });
        let d: Done =
            serde_json::from_value(serde_json::json!({ "worker": "ipad", "lease": 999, "timings": page })).unwrap();
        let t = d.timings.unwrap();
        assert_eq!(
            (t.kind.as_str(), t.phases.len(), t.phases[1].class.as_str(), t.phases[0].cpu_s),
            ("task tail", 2, "mixed", None)
        );
    }

    /// (Task #863) a lease names the slot running its job once its worker says (a member's beat, the
    /// lead's loop's `keep_own`): the forecast's input names that slot's lane; one not said yet, or
    /// read back from an older app's leases, names its Mac.
    #[test]
    fn a_lease_names_the_slot_its_worker_says_runs_it() {
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", "");
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        c.offer_units("2026-09-28", vec![("6/55/25".into(), "k".into(), 100 << 20)]);
        let g = w.ask(&ask(4096)).unwrap().unwrap();
        let own = c.hold("unit", &[("6/1/1".into(), "k".into())]).unwrap();
        let workers = |c: &Coordinator| {
            let mut v: Vec<(String, bool)> = c.for_forecast().1.into_iter().map(|l| (l.0, l.4)).collect();
            v.sort();
            v
        };
        assert_eq!(workers(&c), [("m1".to_string(), false), ("m4".to_string(), false)], "not said yet: its Mac");
        assert!(w.beat_told(g.lease, None, None, Some(2)).unwrap().0);
        c.keep_own([(own, 1)].into());
        assert_eq!(workers(&c), [("m1 #3".to_string(), true), ("m4 #2".to_string(), true)]);
        // (An older app's lease, no slot: read back as its Mac's.)
        let mut v = {
            let s = c.shared.lock().unwrap();
            serde_json::to_value(s.leases.get(own, "m4", s.now()).unwrap()).unwrap()
        };
        assert_eq!(v["slot"], 1);
        v.as_object_mut().unwrap().remove("slot");
        assert_eq!(serde_json::from_value::<Lease>(v).unwrap().slot, None);
    }

    /// Task #986: a leased job is judged by how long its work hasn't moved, by its worker's
    /// beats, against its step's usual stillness from its jobs that ended well (their "done" and
    /// "end" events' `still_s`); nothing is said before its first beat. A step none of whose jobs
    /// measured it (its first runs, every step as the stillness was first recorded) is held to its
    /// target's time at most as measured (#978's rule: a target never run itself, its step's
    /// runs' 90th percentile), else to the longest usual stillness of any step; nothing measured
    /// at all, to nothing.
    #[test]
    fn a_job_is_judged_by_its_stillness_against_its_steps_jobs() {
        use crate::agent::flags::Usual;
        let d = tempfile::tempdir().unwrap();
        let app = "20261018-0100-aaaaaaa";
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", app);
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        c.offer_units("2026-09-28", vec![("6/55/25".into(), "k".into(), 100 << 20)]);
        let g = w.ask(&Ask { app: Some(app.into()), ..ask(4096) }).unwrap().unwrap();
        assert_eq!(c.runs(3.0)[0].still, None, "no beat heard yet");
        let live = crate::agent::jobs::Live {
            target: Some("unit 6/55/25".into()),
            phase: Some("copying the piece from the NAS".into()),
            nas_read: Some(1 << 20),
            targets: 1,
            ..Default::default()
        };
        assert!(w.beat_told(g.lease, None, Some(live), None).unwrap().0);
        let usual = || c.runs(3.0)[0].still.as_ref().unwrap().usual;
        let s = c.runs(3.0).remove(0).still.expect("a beat heard");
        assert_eq!((s.secs, s.usual), (0, None), "it moved at its first beat; nothing measured");
        assert_eq!((s.target.as_str(), s.phase.as_deref()), ("6/55/25", Some("copying the piece from the NAS")));
        let done = |step: &str, still: u64, ok: bool| {
            c.note(history::Event {
                step: Some(step.into()),
                ok: Some(ok),
                still_s: Some(still),
                ..history::Event::new("done")
            })
        };
        // Another step's stillness measured, none of its own and no target time: the longest.
        done("other", 500, true);
        done("other", 50, true);
        assert_eq!(usual(), Some((500, Usual::Pool)));
        // Its step's targets measured (eight small, two big: their 90th percentile 200 s), not its
        // target: that percentile at most, never their mean.
        let cost = |secs: u64| Cost { peak_mb: 500, secs, worker: None, v: cost_version("unit"), ..Default::default() };
        let costs: Vec<_> =
            (0..10).map(|i| (cost_key("unit", &format!("6/1/{i}")), cost(if i < 8 { 10 } else { 200 }))).collect();
        c.add_costs_by(&costs, "m1");
        assert_eq!(usual(), Some((200, Usual::Target)), "its step's runs' 90th percentile");
        c.add_costs_by(&[(cost_key("unit", "6/55/25"), cost(20))], "m1");
        assert_eq!(usual(), Some((20, Usual::Target)), "its own run's");
        // Its step's jobs that ended well, and one that failed (left out).
        for (still, ok) in [(60, true), (120, true), (240, true), (9_000, false)] {
            done("unit", still, ok);
        }
        assert_eq!(usual(), Some((240, Usual::Step)), "their 90th percentile");
        c.stop();
    }

    /// The owner's cancel (task #373, `scenic job cancel`): a member's lease told in its beat's
    /// answer; given back, nothing kept from it (no failure, no backoff); with --rerun-after-update
    /// its target held from every worker, the lead's own jobs too, until the lead runs a newer app,
    /// the hold kept across a restart and carried in the lease snapshot; a member's agent's ask
    /// over HTTP the same.
    #[test]
    fn a_cancelled_job_is_given_back_and_held_until_a_newer_app() {
        use jobrt::control::Cancel;
        let (old, new) = ("20261018-0100-aaaaaaa", "20261018-0300-bbbbbbb");
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", old);
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        let on = |app: &str| Ask { app: Some(app.into()), ..ask(4096) };
        c.offer_units("2026-09-28", vec![("6/55/25".into(), "k".into(), 100 << 20)]);
        let g = w.ask(&on(old)).unwrap().unwrap();
        // Nothing told before a cancel; a cancel of another target tells nothing.
        assert!(w.beat_told(g.lease, None, None, None).unwrap().2.is_none());
        // (Task #518: what its job is doing now, as its beat says, kept on the lease and shown.)
        let live = crate::agent::jobs::Live { phase: Some("z6 tiles".into()), targets: 1, ..Default::default() };
        assert!(w.beat_told(g.lease, None, Some(live), None).unwrap().0);
        let v = view_of(&c.shared.lock().unwrap());
        assert_eq!(v["leases"][0]["live"]["phase"], "z6 tiles", "{v}");
        let long = crate::agent::jobs::Live { target: Some("x".repeat(WHAT_MAX + 50)), ..Default::default() };
        assert!(w.beat_told(g.lease, None, Some(long), None).unwrap().0);
        let v = view_of(&c.shared.lock().unwrap());
        assert_eq!(v["leases"][0]["live"]["target"].as_str().unwrap().len(), WHAT_MAX, "capped at the lead");
        assert!(c.cancel(&Cancel::new("6/1/1", None, true, "scenic job cancel on m4")).is_empty());
        assert!(c.cancel(&Cancel::new("6/55/25", Some("pack"), true, "x")).is_empty(), "another step's");
        let told = c.cancel(&Cancel::new("6/55/25", None, true, "scenic job cancel on m4"));
        assert_eq!(told, vec![(g.lease, "m1".to_string(), "unit 6/55/25".to_string())]);
        let (alive, _, cancel) = w.beat_told(g.lease, None, None, None).unwrap();
        assert!(alive && cancel.is_some_and(|x| x.rerun_after_update && x.by == "scenic job cancel on m4"));
        // Given back, not failed: nothing kept from m1, no failure counted.
        w.end_with(&Fail {
            lease: g.lease,
            error: "cancelled by scenic job cancel on m4".into(),
            interrupted: true,
            ..Default::default()
        })
        .unwrap();
        {
            let s = c.shared.lock().unwrap();
            assert!(s.failed.is_empty() && s.workers.get("m1").is_none_or(|w| w.failed == 0));
            assert!(s.history.since(0, 1000).iter().any(|e| e.kind == "cancel" && e.job.map(|j| j.n) == Some(g.lease)));
        }
        // Held on this app: no worker gets it, nor the lead's own job.
        assert!(c.held("unit").contains("6/55/25"));
        assert!(w.ask(&on(old)).unwrap().is_none());
        assert!(c.hold("unit", &[("6/55/25".into(), "k".into())]).is_none());
        assert_eq!(c.holds().len(), 1);
        assert!(c.pool_state().leases["holds"][0]["newer_than"] == old, "kept with the leases");
        // Kept across a restart on the same app; released by a restart on a newer one, whose
        // workers (on the lead's app) get it again.
        c.stop();
        drop(c);
        let (c, _) = start_for_test(&d.path().join("coord"), "m4", old);
        assert!(c.held("unit").contains("6/55/25"));
        c.stop();
        drop(c);
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", new);
        assert!(c.held("unit").is_empty() && c.holds().is_empty());
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        // (A plan after the cancel: lease::Cancelled.)
        c.set_plan(crate::agent::plan::next_n(0, std::time::SystemTime::now() + Duration::from_secs(1)));
        c.offer_units("2026-09-28", vec![("6/55/25".into(), "k".into(), 100 << 20)]);
        let g = w.ask(&on(new)).unwrap().unwrap();
        // A member's agent passes on its owner's cancel (no hold asked): told, nothing held.
        let m2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        let told = m2.cancel(&Cancel::new("6/55/25", None, false, "scenic job cancel on m2")).unwrap();
        assert_eq!(told, vec![(g.lease, "m1".to_string(), "unit 6/55/25".to_string())]);
        assert!(w.beat_told(g.lease, None, None, None).unwrap().2.is_some_and(|x| !x.rerun_after_update));
        w.end_with(&Fail { lease: g.lease, error: "cancelled".into(), interrupted: true, ..Default::default() })
            .unwrap();
        assert!(c.held("unit").is_empty());
        // Not from the plan it was cancelled under (lease::Cancelled); the next plan reruns it.
        assert!(w.ask(&on(new)).unwrap().is_none());
        c.set_plan(crate::agent::plan::next_n(0, std::time::SystemTime::now() + Duration::from_secs(2)));
        c.offer_units("2026-09-28", vec![("6/55/25".into(), "k".into(), 100 << 20)]);
        assert!(w.ask(&on(new)).unwrap().is_some(), "it reruns from the next plan");
        // (A hold's release by app: another app not older than its own, or any in a test's "".)
        let h = lease::Hold { step: "u".into(), target: "t".into(), newer_than: new.into(), by: String::new(), at: 0 };
        assert!(!h.released(new) && !h.released(old) && h.released("20261019-0000-ccccccc") && h.released(""));
    }

    #[test]
    fn a_plan_begun_before_a_cancel_never_grants_its_target() {
        // Task #907: a plan starts, the owner cancels one of its targets, and its offers come after:
        // no worker is granted it, the lead's own job of it neither; a lead restarted meanwhile
        // keeps the cancel; the next plan grants it again.
        use jobrt::control::Cancel;
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", "");
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        let units = vec![("6/55/25".to_string(), "k".to_string(), 100 << 20)];
        let now = std::time::SystemTime::now();
        let n = crate::agent::plan::next_n(0, now);
        c.plan_started(n);
        assert!(c.cancel(&Cancel::new("6/55/25", None, false, "scenic job cancel on m4")).is_empty());
        c.set_plan(n);
        c.offer_units("2026-09-28", units.clone());
        assert!(w.ask(&ask(4096)).unwrap().is_none(), "the plan begun before the cancel grants it not");
        let own = Offer {
            step: "pack".into(),
            targets: vec![("6/55/25".into(), "k".into(), 1)],
            job: Some("j".into()),
            args: Vec::new(),
        };
        assert_eq!(c.shared.lock().unwrap().leases.unoffered(n, &own), None, "nor the lead's own job");
        // A restart keeps it while it matters: the offers of a plan no newer still leave it out.
        c.stop();
        drop(c);
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", "");
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        assert_eq!(c.shared.lock().unwrap().leases.cancelled().len(), 1);
        c.set_plan(n);
        c.offer_units("2026-09-28", units.clone());
        assert!(w.ask(&ask(4096)).unwrap().is_none(), "kept across the restart");
        // A plan begun after the cancel: granted again, the cancel forgotten.
        c.set_plan(crate::agent::plan::next_n(n, now + Duration::from_secs(1)));
        c.offer_units("2026-09-28", units.clone());
        let g = w.ask(&ask(4096)).unwrap().unwrap();
        assert!(matches!(&g.work, Granted::Job { targets, .. } if targets[0].0 == "6/55/25"));
        assert!(c.shared.lock().unwrap().leases.cancelled().is_empty());
    }

    #[test]
    fn a_cancel_drops_the_offers_standing() {
        // Offers set before the cancel, from a plan no newer: its target left out at once.
        use jobrt::control::Cancel;
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", "");
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        c.set_plan(crate::agent::plan::next_n(0, std::time::SystemTime::now()));
        c.offer_units("2026-09-28", vec![("6/55/25".into(), "k".into(), 100 << 20)]);
        c.cancel(&Cancel::new("6/55/25", None, false, "x"));
        assert!(w.ask(&ask(4096)).unwrap().is_none());
        // A newer plan offering nothing still forgets it (`cancelled` never grows past a plan).
        c.set_plan(crate::agent::plan::next_n(0, std::time::SystemTime::now() + Duration::from_secs(1)));
        c.offer("", Vec::new());
        assert!(c.shared.lock().unwrap().leases.cancelled().is_empty());
    }

    #[test]
    fn the_builds_pause_holds_for_every_worker() {
        use jobrt::control::{Mode, Pause};
        let (d, c, w) = start();
        let units: Vec<(String, String, u64)> =
            (1..=3).map(|i| (format!("6/1/{i}"), format!("k{i}"), 100 << 20)).collect();
        measure_units(&c, 3);
        c.offer_units("2026-09-28", units.clone());
        let g = w.ask(&ask(4096)).unwrap().unwrap();
        // Paused (from a member's menu, passed on by its agent): no work; an agent's told why and the
        // pause; a worker's beat hears it; no lease lapses meanwhile.
        let p = Pause::new(Mode::Drain, "the menu bar on m1");
        w.set_pause(Some(&p), p.at).unwrap();
        // (An ask from before it, held by a Mac that couldn't reach this one: passed over.)
        w.set_pause(None, p.at - 60).unwrap();
        assert_eq!(c.pause().map(|p| p.by), Some("the menu bar on m1".to_string()));
        let e = w.ask(&ask(4096)).unwrap_err();
        let r = e.downcast_ref::<client::Refused>().unwrap();
        assert!(r.why.contains("paused") && r.pause.as_ref().is_some_and(|p| p.mode == Mode::Drain));
        assert!(w.beat_paused(g.lease, None).unwrap().1.is_some());
        assert!(c.expire().is_empty());
        // A restart keeps it.
        drop(c);
        let (c, port2) = start_for_test(&d.path().join("coord"), "m4", "");
        assert!(c.pause().is_some());
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port2}")], c.contact.token.clone(), "m1");
        c.offer_units("2026-09-28", units.clone());
        // Going on: work again. A job paused at a safe point hands off what it did (those done, the
        // rest offered again); one stopped before any is given back, not held against its targets.
        c.set_pause(None, p.at + 1);
        assert_eq!(
            w.beat_paused(g.lease, None).unwrap(),
            (true, None),
            "its lease kept through the pause and the restart"
        );
        let Granted::Job { targets, .. } = &g.work else { panic!() };
        assert_eq!(targets.len(), 3);
        let part = handoff(&[("6/1/3", "k3")]);
        assert_eq!(
            w.done(&Done { lease: g.lease, handoff: Some(part), ..Default::default() }).unwrap(),
            client::Handed::Taken
        );
        let g = w.ask(&ask(4096)).unwrap().unwrap();
        let Granted::Job { targets, .. } = &g.work else { panic!() };
        assert_eq!(targets.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["6/1/1", "6/1/2"]);
        w.give_back(g.lease, "the build paused before it finished a z3 tile").unwrap();
        let g = w.ask(&ask(4096)).unwrap().unwrap();
        let Granted::Job { targets, .. } = &g.work else { panic!() };
        assert_eq!(targets.len(), 2, "given back, not failed: offered to it again at once");
    }

    #[test]
    fn candidates_are_expected_to_take_what_their_unit_did() {
        let cost = |mb: u64| Cost { peak_mb: mb, secs: 1, worker: None, v: cost_version("unit"), ..Default::default() };
        let mut costs = BTreeMap::new();
        // Before either ran: as a z6 tile on its extract would (ten times it, at least 3.7 GB).
        assert_eq!(job_peak(crate::agent::seam::for_tests(), &costs, "pois", "6/1/1", 500 << 20), 5000);
        assert_eq!(job_peak(crate::agent::seam::for_tests(), &costs, "pois", "6/1/1", 100 << 20), 3700);
        // The z6 tile's run, then its own.
        costs.insert("6/1/1".to_string(), cost(4200));
        assert_eq!(job_peak(crate::agent::seam::for_tests(), &costs, "pois", "6/1/1", 100 << 20), 4200);
        costs.insert("pois 6/1/1".to_string(), Cost { v: cost_version("pois"), ..cost(1200) });
        assert_eq!(job_peak(crate::agent::seam::for_tests(), &costs, "pois", "6/1/1", 100 << 20), 1200);
        // Another step: its own, else its offer's guess.
        assert_eq!(job_peak(crate::agent::seam::for_tests(), &costs, "slope-hi", "3/2/2", 3000), 3000);
    }

    /// Task #1593 (docs/pool.md §7.10): a portable own job (names-todo) goes by fit to a member
    /// whose ask names its step, on the lead's app, with its plan's arguments; never to an ask that
    /// doesn't name it (an app from before portable jobs) nor to one on another app; one job of it
    /// at a time; and a lead restarted while it runs keeps its lease, answers the member's beat, and
    /// grants it to no one else.
    #[test]
    fn a_portable_own_job_goes_by_fit_to_a_member_that_names_it() {
        let app = "20261121-1200-abcdef0";
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", app);
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        let args: Vec<String> =
            ["--translations-index", "t.idx", "--descriptions-index", "d.idx"].map(String::from).into();
        let key = "k names-todo";
        let offer = Offer {
            step: "names-todo".into(),
            targets: vec![("names-todo".into(), key.into(), 0)],
            job: Some(format!("names-todo {key}")),
            args: args.clone(),
        };
        let cost = Cost {
            peak_mb: 9300,
            secs: 900,
            v: cost_version("names-todo"),
            sizes: [("threads".to_string(), 1)].into(),
            ..Default::default()
        };
        c.add_costs_by(&[(cost_key("names-todo", "names-todo"), cost)], "m4");
        c.add_disks(&[(cost_key("names-todo", "names-todo"), 7100)]);
        c.offer("2026-10-01", vec![offer.clone()]);
        let on = |worker: &str, can: &[&str], app: &str| Ask {
            app: Some(app.to_string()),
            can: can.iter().map(|s| s.to_string()).collect(),
            ..every_ask(worker, "pack", 40_000, 40_000)
        };
        // (An ask not naming it, an app from before portable jobs: nothing.)
        assert!(w.ask(&on("m1", &["pack"], app)).unwrap().is_none());
        // (On another app: refused, whatever it names.)
        assert!(w.ask(&on("m1", &["names-todo"], "20261120-1200-0000000")).is_err());
        // (Naming it, on the lead's app, its room fitting: granted whole, with its arguments.)
        let g = w.ask(&on("m1", &["pack", "names-todo"], app)).unwrap().expect("granted");
        assert_eq!(g.job.as_deref(), Some("names-todo k names-todo"));
        let Granted::Job { step, targets, pass, args: got } = &g.work else { panic!("a job: {:?}", g.work) };
        assert_eq!(
            (step.as_str(), targets.clone(), pass.as_str(), got.clone()),
            ("names-todo", vec![("names-todo".to_string(), key.to_string())], "2026-10-01", args.clone())
        );
        // (One job of it at a time.)
        let m2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        assert!(m2.ask(&on("m2", &["names-todo"], app)).unwrap().is_none());
        // (The lead restarted while it runs.)
        c.stop();
        drop(c);
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", app);
        c.offer("2026-10-01", vec![offer]);
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        assert!(w.beat_told(g.lease, None, None, None).unwrap().0, "its lease kept");
        let m2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        assert!(m2.ask(&on("m2", &["names-todo"], app)).unwrap().is_none(), "granted to no one else");
    }

    /// Task #1593 review: a cold portable own job (names-todo, never measured) never drains the
    /// lead (`own_cold_waits`): the lead holding jobs is granted the other work offered, not held
    /// for it as a cold start, and an idle member naming its step is granted it.
    #[test]
    fn a_cold_portable_own_job_never_drains_the_lead() {
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 4, Some(1));
        let mut offers = c.shared.lock().unwrap().offers.clone();
        offers.insert(
            0,
            Offer {
                step: "names-todo".into(),
                targets: vec![("names-todo".into(), "k".into(), 0)],
                job: Some("names-todo names-todo".into()),
                args: Vec::new(),
            },
        );
        c.offer("p", offers);
        let held = c.hold("slope-hi", &[("6/1/1".into(), "k 6/1/1".into())]).unwrap();
        let a = Ask {
            want: 2,
            can: vec!["slope-hi".into(), "names-todo".into()],
            ..every_ask("m4", "slope-hi", 64_000, 100_000)
        };
        let g = c.ask_own(&a, &BTreeSet::new(), 0);
        let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
        let g = g.unwrap_or_else(|| panic!("the lead drained: {why}"));
        assert!(matches!(&g.work, Granted::Job { step, .. } if step == "slope-hi"), "{:?}", g.work);
        assert!(!why.contains("a cold job of names-todo"), "{why}");
        let m = Ask { can: vec!["names-todo".into()], ..every_ask("m1", "names-todo", 16_000, 100_000) };
        let g = w.ask(&m).unwrap().expect("to the idle member");
        assert_eq!(g.job.as_deref(), Some("names-todo names-todo"));
        c.finish(held, &[]);
    }

    /// Task #1593 review: a member's portable own job is weighed against the NAS budget as a
    /// member's job (`member_nas_fits`): beside a member's job weighing the whole NAS it's held
    /// back, its wait noted; once that job ends, it's granted.
    #[test]
    fn a_members_portable_own_job_waits_for_the_nas_budget() {
        let (_d, c, w, _clock) = every((0, 0));
        c.set_nas(Some(jobrt::budget::nas::Limits {
            bytes_s: 100e6,
            creates_s: 40.0,
            downloads: None,
            ..Default::default()
        }));
        // (slope-hi's target 200 MB/s of a 100 MB/s NAS: the whole; names-todo's 30 MB/s.)
        packable(&c, "slope-hi", 1, Some(1));
        for (step, t, bytes) in
            [("slope-hi", "6/1/1", 120_000_000_000u64), ("names-todo", "names-todo", 18_000_000_000)]
        {
            let sizes = [("threads".to_string(), 1), ("bytes".to_string(), bytes)];
            let cost = Cost {
                peak_mb: 2000,
                secs: 600,
                worker: None,
                v: cost_version(step),
                sizes: sizes.into(),
                ..Default::default()
            };
            c.add_costs_by(&[(cost_key(step, t), cost)], "m1");
            c.add_disks(&[(cost_key(step, t), 100)]);
        }
        let mut offers = c.shared.lock().unwrap().offers.clone();
        offers.push(Offer {
            step: "names-todo".into(),
            targets: vec![("names-todo".into(), "k".into(), 0)],
            job: Some("names-todo names-todo".into()),
            args: Vec::new(),
        });
        c.offer("p", offers);
        let m2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        let heavy = m2.ask(&every_ask("m2", "slope-hi", 64_000, 100_000)).unwrap().expect("the whole, beside nothing");
        let m = Ask { can: vec!["names-todo".into()], ..every_ask("m1", "names-todo", 16_000, 100_000) };
        assert!(w.ask(&m).unwrap().is_none(), "the NAS full: held back");
        let key = ("names-todo".to_string(), "names-todo".to_string());
        assert!(c.shared.lock().unwrap().nas_waits.lock().unwrap().contains_key(&key), "its wait noted");
        m2.give_back(heavy.lease, "the test").unwrap();
        let g = w.ask(&m).unwrap().expect("the NAS free: granted");
        assert_eq!(g.job.as_deref(), Some("names-todo names-todo"));
    }

    #[test]
    fn an_agent_on_another_app_gets_no_work() {
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", "20261005-1508-84142d3");
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.contact.token.clone(), "m1");
        c.offer_units("2026-09-28", vec![("6/1/1".into(), "k1".into(), 100 << 20)]);
        // One from before agents said (an older member's ask), or on another: refused, why given.
        let e = w.ask(&ask(4096)).unwrap_err();
        assert!(
            e.downcast_ref::<client::Refused>().is_some_and(|r| r.why.contains("an older one")
                && r.why.contains("5 Oct 15:08 UTC")
                && r.pause.is_none()),
            "{e:#}"
        );
        let e = w.ask(&Ask { app: Some("20261005-0819-7638722".into()), ..ask(4096) }).unwrap_err();
        assert!(e.to_string().contains("5 Oct 08:19 UTC"), "{e:#}");
        assert!(c.held("unit").is_empty());
        // On the same: the z6 tile.
        let g = w.ask(&Ask { app: Some("20261005-1508-84142d3".into()), ..ask(4096) }).unwrap().unwrap();
        assert!(matches!(g.work, Granted::Job { ref step, .. } if step == "unit"));
        // A page (its code is this coordinator's) never says.
        assert_eq!(app_when("development"), "development");
        // A newer one doesn't either (its results would go under the older code's keys), saying it
        // waits for the lead; development ones only with their like.
        let e = w.ask(&Ask { app: Some("20261006-0900-1234567".into()), ..ask(4096) }).unwrap_err();
        assert!(e.to_string().contains("once the lead runs the same"), "{e:#}");
        assert!(!app_ok(Some("20261005-1613-d05125b"), "20261005-1508-84142d3"));
        assert!(
            app_newer("20261005-1613-d05125b", "20261005-1508-84142d3")
                && !app_newer("20261005-1508-84142d3", "20261005-1613-d05125b")
                && !app_newer("development", "20261005-1508-84142d3")
        );
        assert!(
            !app_ok(Some("20261005-1508-aaaaaaa"), "20261005-1613-d05125b") && !app_ok(None, "20261005-1508-84142d3")
        );
        assert!(
            app_ok(Some("development"), "development")
                && !app_ok(Some("development"), "20261005-1508-84142d3")
                && !app_ok(Some("20261005-1613-d05125b"), "development")
        );
        assert!(app_ok(None, ""));
        // Once a readers' switch is recorded on a newer app than the lead's, nothing for any
        // (the lead's own the same as the worker's), a page included; on the switch's own, again.
        c.set_min_app(Some("20261005-1600-ffffffff".into()));
        let e = w.ask(&Ask { app: Some("20261005-1508-84142d3".into()), ..ask(4096) }).unwrap_err();
        assert!(e.to_string().contains("readers' switch was recorded on"), "{e:#}");
        c.set_min_app(Some("20261005-1508-84142d3".into()));
        assert!(w.ask(&Ask { app: Some("20261005-1508-84142d3".into()), ..ask(4096) }).is_ok());
        c.set_min_app(None);
        // Never a panic, whatever a worker says.
        assert!(
            !app_ok(Some("20261005-150é-x"), "20261005-1508-84142d3")
                && !app_ok(Some("é"), "20261005-1508-84142d3")
                && !app_ok(Some(""), "x")
        );
    }

    /// A target offered under its step's "none" key (crate::agent::build::is_none_key) is a drop:
    /// sized by its step's drops (crate::needs::Book::drop_need), never by its builds, its own run
    /// as a build before it became a drop among them (task #1087: a hollow deep target that ran);
    /// until a drop has run, by its step's model as before.
    #[test]
    fn a_drop_is_sized_by_its_steps_drops() {
        let (_d, c, _w) = start();
        let none = |t: &str| crate::agent::steps::none_key("terrain-deep", t).unwrap();
        c.offer(
            "p",
            vec![Offer {
                step: "terrain-deep".into(),
                targets: vec![
                    ("10/100/252".into(), none("10/100/252"), 7000),
                    ("10/256/400".into(), "k".into(), 7000),
                    ("10/256/352".into(), none("10/256/352"), 7000),
                ],
                job: None,
                args: Vec::new(),
            }],
        );
        let v = cost_version("terrain-deep");
        let put = |t: &str, mb: u64, secs: u64, drop: bool| {
            let sizes = if drop { [(crate::needs::DROPS.to_string(), 1)].into() } else { BTreeMap::new() };
            c.shared
                .lock()
                .unwrap()
                .costs
                .insert(format!("terrain-deep {t}"), Cost { peak_mb: mb, secs, v, sizes, ..Default::default() });
        };
        for (i, t) in ["10/256/352", "10/256/353", "10/257/352"].iter().enumerate() {
            put(t, 7000 + i as u64, 236, false);
        }
        let build = c.measured("terrain-deep", "10/256/400").unwrap().mem_mb;
        assert!(build >= 7000);
        assert_eq!(c.measured("terrain-deep", "10/100/252").unwrap().mem_mb, build, "no drop ran yet: as a build");
        put("10/100/250", 150, 2, true);
        assert_eq!(c.measured("terrain-deep", "10/100/252").unwrap().mem_mb, 150, "its step's drops'");
        assert_eq!(c.measured("terrain-deep", "10/256/400").unwrap().mem_mb, build, "a build as before");
        assert_eq!(c.measured("terrain-deep", "10/256/352").unwrap().mem_mb, 150, "its own build's run isn't a drop's");
        let s = c.shared.lock().unwrap();
        assert_eq!(s.secs_of("terrain-deep", "10/100/252", "m1"), Some(2));
        assert_eq!(s.secs_of("terrain-deep", "10/256/400", "m1"), Some(236));
        assert_eq!(s.secs_of("terrain-deep", "10/256/352", "m1"), Some(2));
    }

    /// Task #1507: a step whose reruns of the way it runs now (on as many threads) took more than
    /// `needs-off` times less memory than their runs before is flagged once `needs-relearn` of its
    /// targets did and they are most of its reruns that count: its code moved with no cost
    /// version raised. A rerun on other threads or of an older way notes nothing; one
    /// within the factor counts among the reruns; one whose larger peak is under its step's bar by
    /// its runs alone (`needs::Book::move_bar_mb`: their peaks over their threads at the memory
    /// percentile, none scaled to a target's size; where none said more than one thread, at the
    /// lightest quarter's) doesn't count at all.
    #[test]
    fn memory_moved_with_no_version_raised_is_flagged() {
        let (_d, c, _w) = start();
        let v = cost_version("lo");
        let t = jobrt::needs::Tuning::default();
        let run = |peak: u64, threads: u64| Cost {
            peak_mb: peak,
            secs: 60,
            v,
            sizes: [("threads".to_string(), threads)].into(),
            ..Default::default()
        };
        let rerun = |t: &str, before: u64, now: u64| {
            c.add_costs(&[(cost_key("lo", t), run(before, 2))]);
            c.add_costs(&[(cost_key("lo", t), run(now, 2))]);
        };
        let n = t.relearn as usize;
        for i in 0..n {
            assert!(c.not_raised().is_empty(), "{i}: not yet");
            rerun(&format!("3/{i}/1"), 12_000, 900);
        }
        rerun("3/7/7", 12_000, 5_000);
        rerun("3/7/4", 30, 3);
        c.add_costs(&[(cost_key("lo", "3/7/6"), run(12_000, 1))]);
        c.add_costs(&[(cost_key("lo", "3/7/6"), run(900, 2))]);
        c.add_costs(&[(cost_key("lo", "3/7/5"), Cost { v: v - 1, ..run(12_000, 2) })]);
        c.add_costs(&[(cost_key("lo", "3/7/5"), Cost { v: v - 1, ..run(900, 2) })]);
        // (The bar: its runs' peaks over their threads, 450 to 2,500 MB, past 3/7/4's 30.)
        // (The lock let go before asserting: a panic holding it poisons it for the coordinator's
        // threads.)
        let bar = c.shared.lock().unwrap().book().move_bar_mb("lo");
        assert!(bar.is_some_and(|b| b > 30 && b < 12_000), "{bar:?}");
        assert!(t.off < 12_000.0 / 900.0 && t.off > 12_000.0 / 5_000.0);
        let nr = c.not_raised();
        assert_eq!(
            nr,
            [NotRaised {
                step: "lo".into(),
                v,
                lower: true,
                targets: n,
                reruns: n + 1,
                target: "3/0/1".into(),
                was_mb: 12_000,
                now_mb: 900,
                mac: "m4".into()
            }]
        );
        let f = crate::agent::flags::not_raised(&crate::agent::Status { not_raised: nr, ..Default::default() });
        assert_eq!(f.len(), 1);
        assert!(
            f[0].line().starts_with(&format!(
                "cost-version: lo: {n} of its {} reruns of the way it runs now took far less memory than their runs before (3/0/1 11.7 GB then, 0.9 GB now)",
                n + 1
            )),
            "{}",
            f[0].line()
        );
        // Not most of the reruns that count: none.
        for i in 0..n - 2 {
            rerun(&format!("3/{i}/6"), 12_000, 11_000);
        }
        assert_eq!(c.not_raised().len(), 1, "{n} of {}: most", 2 * n - 1);
        rerun("3/6/6", 12_000, 11_000);
        assert!(c.not_raised().is_empty(), "half");

        // Task #1528 review: a target its step's largest by far, inputs/regions (4.6 GB on its
        // one thread, its siblings' runs 20-221 MB), is past the bar: its reruns at 40 GB count,
        // and flag the step.
        let (_d, c, _w) = start();
        let one = |peak: u64| Cost {
            peak_mb: peak,
            secs: 60,
            sizes: [("threads".to_string(), 1)].into(),
            ..Default::default()
        };
        for (i, peak) in [20, 137, 25, 221, 41, 58, 23, 20, 20].into_iter().enumerate() {
            c.add_costs(&[(cost_key("inputs", &format!("inputs/s{i}")), one(peak))]);
        }
        c.add_costs(&[(cost_key("inputs", "inputs/r0"), one(4_600))]);
        let bar = c.shared.lock().unwrap().book().move_bar_mb("inputs");
        assert!(bar.is_some_and(|b| b < 4_600), "{bar:?}");
        for i in 0..n {
            let r = format!("inputs/r{i}");
            c.add_costs(&[(cost_key("inputs", &r), one(4_600))]);
            c.add_costs(&[(cost_key("inputs", &r), one(40_000))]);
        }
        let nr = c.not_raised();
        assert_eq!(
            nr.iter().map(|r| (r.step.as_str(), r.lower, r.targets)).collect::<Vec<_>>(),
            [("inputs", false, n)]
        );
        // (Task #1536's re-review: its small targets rerun within their spread, 20 to 221 MB, each
        // at another's peak, count for nothing: under a tenth of its 95th-percentile peak.)
        let (_d, c, _w) = start();
        let small = [20, 137, 25, 221, 41, 58, 23, 20, 20];
        for (i, peak) in small.into_iter().enumerate() {
            c.add_costs(&[(cost_key("inputs", &format!("inputs/s{i}")), one(peak))]);
        }
        c.add_costs(&[(cost_key("inputs", "inputs/r0"), one(4_600))]);
        for i in 0..small.len() {
            c.add_costs(&[(cost_key("inputs", &format!("inputs/s{i}")), one(small[(i + 3) % small.len()]))]);
        }
        let bar = c.shared.lock().unwrap().book().move_bar_mb("inputs");
        assert!(bar.is_some_and(|b| b > 221 && b < 4_600), "{bar:?}");
        assert_eq!(c.not_raised(), [], "its small targets within their spread");

        // Task #1536 and its reviews: a step whose runs record no threads (bldtile's, tail's,
        // terrainsub's and treeblock's) has a bar too, each run's whole peak one thread's, as
        // admission sizes it, a tenth of its 95th-percentile peak (`needs::model::HEAVY_SHARE`,
        // `HEAVY_PCT`). On a continuous distribution through the lead's peaks of each (least,
        // 10th, 25th, 50th, 75th, 90th and 97th percentiles, most; its coord/costs.json of 31 Oct
        // and its coord store of 20 Nov 12:56), a typical target's memory four times over flags
        // its step, and so does a quarter of it (tail's 250 to 300 MB past its bar, 226 MB on the
        // 31 Oct peaks, where a tenth of its 9 GB heaviest was 916); small targets' moves, 6 to
        // 20 MB, count for nothing.
        let at = [0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 0.97, 1.0];
        for (step, q) in [
            ("bldtile", [74, 115, 828, 1_660, 2_665, 2_941, 3_484, 4_014]),
            ("tail", [6, 165, 187, 242, 701, 1_549, 3_067, 9_161]),
            ("terrainsub", [27, 32, 89, 269, 302, 387, 440, 440]),
            ("treeblock", [79, 189, 217, 264, 351, 367, 370, 370]),
            ("bldtile", [74, 394, 863, 1_437, 1_992, 2_692, 3_288, 4_250]),
            ("tail", [6, 176, 215, 288, 528, 1_358, 2_049, 9_161]),
            ("terrainsub", [12, 53, 89, 116, 176, 242, 289, 440]),
            ("treeblock", [79, 239, 284, 302, 340, 358, 397, 474]),
        ] {
            const N: usize = 40;
            let peak = |i: usize| {
                let f = (i as f64 + 0.5) / N as f64;
                let j = at.iter().rposition(|&a| a <= f).unwrap().min(at.len() - 2);
                let w = (f - at[j]) / (at[j + 1] - at[j]);
                (q[j] as f64 + w * (q[j + 1] - q[j]) as f64).round() as u64
            };
            // (Of the way its kind runs now: a task's kind has one, task #1607.)
            let bare = |peak: u64| Cost { peak_mb: peak, secs: 60, v: cost_version(step), ..Default::default() };
            let case = |by: f64| {
                let (_d, c, _w) = start();
                for i in 0..N {
                    c.add_costs(&[(cost_key(step, &format!("8/{i}/1")), bare(peak(i)))]);
                }
                for i in 0..n {
                    let s = format!("9/{i}/1");
                    c.add_costs(&[(cost_key(step, &s), bare(6))]);
                    c.add_costs(&[(cost_key(step, &s), bare(20))]);
                }
                for i in N / 2..N / 2 + n {
                    let now = (peak(i) as f64 * by).round() as u64;
                    c.add_costs(&[(cost_key(step, &format!("8/{i}/1")), bare(now))]);
                }
                let bar = c.shared.lock().unwrap().book().move_bar_mb(step);
                let nr = c.not_raised().iter().map(|r| (r.lower, r.targets, r.reruns)).collect::<Vec<_>>();
                (nr, bar)
            };
            let (up, bar) = case(4.0);
            assert!(bar.is_some_and(|b| b > 20), "{step}: {bar:?}");
            assert_eq!(up, [(false, n, n)], "{step}: four times over, past its bar {bar:?}");
            assert_eq!(case(0.25).0, [(true, n, n)], "{step}: a quarter, the bar {bar:?}");
            assert_eq!(case(1.0).0, [], "{step}: its small targets' moves count for nothing");
        }
    }

    #[test]
    fn a_disk_floor_is_learned_rises_and_moves_and_a_step_measured_once_has_a_prior() {
        let (_d, c, w) = start();
        c.offer(
            "p",
            vec![Offer {
                step: "peaks".into(),
                targets: vec![("6/1/1".into(), "k 6/1/1".into(), 2500)],
                job: None,
                args: Vec::new(),
            }],
        );
        let g = w.ask(&Ask { can: vec!["peaks".into()], ..ask(8192) }).unwrap().unwrap();
        // A cold start: no target of its step measured.
        assert_eq!(c.measured("peaks", "6/1/1"), None);
        // Given back with what it took on the disk (its lease's targets' alone).
        w.end_with(&Fail {
            lease: g.lease,
            error: "the build paused".into(),
            interrupted: true,
            disks: vec![(cost_key("peaks", "6/1/1"), 7000), (cost_key("peaks", "6/9/9"), 1)],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(c.disks(), [(cost_key("peaks", "6/1/1"), 7000)].into());
        // Only rises; it moves with the pool's state.
        c.add_disks(&[(cost_key("peaks", "6/1/1"), 3000)]);
        assert_eq!(c.disks().get(&cost_key("peaks", "6/1/1")), Some(&7000));
        assert_eq!(c.pool_state().disks.get(&cost_key("peaks", "6/1/1")), Some(&7000));
        // Measured once: its own memory and disk; another target of its step, the step's largest
        // (a prior learned), until its own run says.
        c.add_costs(&[(
            cost_key("peaks", "6/1/1"),
            Cost { peak_mb: 3000, secs: 60, worker: None, v: cost_version("peaks"), ..Default::default() },
        )]);
        assert_eq!(c.measured("peaks", "6/1/1"), Some(Measured { mem_mb: 3000, disk_mb: 7000, own: true }));
        assert_eq!(c.measured("peaks", "6/2/2"), Some(Measured { mem_mb: 3000, disk_mb: 7000, own: false }));
        assert_eq!(c.measured("pois", "6/2/2"), None);
        // A target measured at 0 keeps its 0, not its step's prior; one outlier doesn't make the
        // step's prior (its model's high percentile, not its most: crate::needs).
        c.add_disks(&[(cost_key("peaks", "6/3/3"), 0)]);
        assert_eq!(c.measured("peaks", "6/3/3").map(|m| m.disk_mb), Some(0));
        let many: Vec<(String, u64)> = (10..50).map(|i| (cost_key("peaks", &format!("6/{i}/1")), 1000)).collect();
        c.add_disks(&many);
        c.add_disks(&[(cost_key("peaks", "6/30/1"), 50_000)]);
        assert_eq!(c.measured("peaks", "6/99/1").map(|m| m.disk_mb), Some(1000));
        // A batch: its targets' disks summed, or its step's last jobs' 90th percentile, the larger.
        assert_eq!(c.measured_batch("peaks", &["6/1/1".into(), "6/10/1".into()]).map(|m| m.disk_mb), Some(8000));
        c.add_job_disk("peaks", 20_000);
        assert_eq!(c.measured_batch("peaks", &["6/1/1".into(), "6/10/1".into()]).map(|m| m.disk_mb), Some(20_000));
        assert_eq!(c.pool_state().job_disks.get("peaks"), Some(&20_000));
        // (Task #392: not the most ever, the last runs' 90th percentile: one big job is passed over
        // once ten more have run.)
        for _ in 0..10 {
            c.add_job_disk("peaks", 2_000);
        }
        assert_eq!(c.job_disk("peaks"), 2_000);
        assert_eq!(c.pool_state().job_peaks["peaks"].len(), 11);
        for _ in 0..JOB_PEAKS {
            c.add_job_disk("peaks", 3_000);
        }
        assert_eq!(c.pool_state().job_peaks["peaks"], vec![3_000; JOB_PEAKS], "the last JOB_PEAKS kept");
        // A halo step's batch (task #260: `pack`): the most of its targets', not their sum; its runs
        // a floor of each job, as any step's reading no shared cache (task #396: its reads its own).
        let halo: Vec<String> = (0..110).map(|i| format!("6/{i}/2")).collect();
        c.add_disks(&halo.iter().map(|t| (cost_key("pack", t), 1300)).collect::<Vec<_>>());
        c.add_costs(&[(
            cost_key("pack", &halo[0]),
            Cost { peak_mb: 1000, secs: 30, worker: None, v: cost_version("pack"), ..Default::default() },
        )]);
        assert_eq!(c.measured_batch("pack", &halo).map(|m| m.disk_mb), Some(1300));
        c.add_job_run("pack", &halo[..1], 1_500);
        assert_eq!((c.job_disk("pack"), c.fill_mb("base packs")), (1_500, 0));
        // A step reading a shared cache (task #392; `depth`, the local copies, task #551): a run past
        // its target's output that cache's fill (`fills`), not a floor of each job; a warm run's
        // leaves it.
        let (u, cache) = (["6/1/1".to_string()], buildstore::localread::CACHE);
        c.add_job_run("depth", &u, 18_584);
        assert_eq!((c.job_disk("depth"), c.fill_mb(cache)), (0, 18_584));
        for _ in 0..20 {
            c.add_job_run("depth", &u, 5_900);
        }
        assert_eq!(c.fill_mb(cache), 18_584, "warm runs leave the fill");
        c.add_job_run("depth", &u, 5_900 + 3_000);
        assert_eq!(c.fill_mb(cache), 18_584, "a part refilled after an eviction leaves it");
        c.floors(true, Some("pack"), None);
        c.add_disks(&halo.iter().map(|t| (cost_key("pack", t), 1300)).collect::<Vec<_>>());
        assert_eq!(c.measured_batch("pack", &halo).map(|m| m.disk_mb), Some(1300));
        // A folder without the file: none, its disks as they were.
        let fresh = tempfile::tempdir().unwrap();
        let mut d: BTreeMap<String, u64> = [(cost_key("pack", "6/1/1"), 300)].into();
        assert_eq!(job_disks_load(fresh.path(), &mut d), Default::default());
        assert_eq!(d.len(), 1);
        std::fs::write(fresh.path().join(JOB_DISKS), r#"{"peaks":[1300]}"#).unwrap();
        assert_eq!(job_disks_load(fresh.path(), &mut d), ([("peaks".to_string(), vec![1300])].into(), BTreeMap::new()));
        // Cleared with the floors.
        c.floors(true, Some("peaks"), None);
        c.floors(true, Some("pack"), None);
        c.floors(true, Some("depth"), None);
        assert!(c.disks().is_empty());
    }

    /// Task #398: depth-lo's 35 GB job peak (its targets 65 MB) and a target's outlier are dropped
    /// as the coordinator loads them, so its jobs are sized by their measured use and fit any Mac.
    #[test]
    fn depth_lo_is_sized_by_its_measured_use() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("coord");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(JOB_DISKS), r#"{"depth-lo":[35000,70,65],"peaks":[35000]}"#).unwrap();
        std::fs::write(
            dir.join("disks.json"),
            serde_json::to_vec(&BTreeMap::from([
                ("depth-lo 3/1/3".to_string(), 65u64),
                ("depth-lo 3/2/2".into(), 60),
                ("depth-lo 3/2/3".into(), 36_000),
                ("peaks 6/1/1".into(), 10),
            ]))
            .unwrap(),
        )
        .unwrap();
        let (c, _port) = start_for_test(&dir, "m4", "");
        // (A shared cache's step since task #551: its jobs' runs that cache's fill, never a job floor.)
        assert_eq!(c.job_disk("depth-lo"), 0);
        assert!(!c.disks().contains_key("depth-lo 3/2/3"));
        assert_eq!(c.disks().get("depth-lo 3/1/3"), Some(&65));
        // Another step's measures stay as they were.
        assert_eq!(c.job_disk("peaks"), 35_000);
        assert!(super::super::agent::every::offered(crate::agent::seam::for_tests(), "depth-lo"));
    }

    /// Task #381: `lo` a halo step (a pass's z3 tiles their owners' base packs): a job of them
    /// reserves the most of its tiles' own, not the sum; task #392: the z3 `terrain` and `trees`
    /// runs' measures (an old step shape) gone; the fills only of the caches there are.
    #[test]
    fn lo_jobs_take_their_tiles_disk_and_stale_measures_go() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("coord");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(JOB_DISKS), r#"{"slope-hi":[65]}"#).unwrap();
        std::fs::write(dir.join(FILLS), r#"{"base packs":42471,"DEM":12684,"whole copies":900}"#).unwrap();
        std::fs::write(
            dir.join("disks.json"),
            // (A map, not one raw string across lines: the guards' scanners read a line at a time.)
            serde_json::to_vec(&BTreeMap::from([
                ("terrain-hi 3/1/1".to_string(), 9000),
                ("terrain-hi 6/1/1".into(), 900),
            ]))
            .unwrap(),
        )
        .unwrap();
        let cost =
            |mb: u64| Cost { peak_mb: mb, secs: 60, worker: None, v: cost_version("terrain-hi"), ..Default::default() };
        std::fs::write(
            dir.join("costs.json"),
            serde_json::to_vec(&BTreeMap::from([
                ("terrain-hi 3/1/1".to_string(), cost(30_000)),
                ("trees 3/1/1".to_string(), cost(30_000)),
                ("terrain-hi 6/1/1".to_string(), cost(3_000)),
            ]))
            .unwrap(),
        )
        .unwrap();
        let (c, _port) = start_for_test(&dir, "m4", "");
        assert_eq!(
            (c.fill_mb("base packs"), c.fill_mb("DEM"), c.fill_mb(buildstore::localread::CACHE)),
            (0, 0, 900),
            "only the caches there are: the base packs' and the DEM cache's gone"
        );
        assert_eq!((c.job_disk("lo"), c.job_disk("pack"), c.job_disk("slope-hi")), (0, 0, 65));
        assert_eq!(c.measured("terrain-hi", "6/9/9").map(|m| (m.mem_mb, m.disk_mb)), Some((3_000, 900)));
        assert!(!c.disks().contains_key("terrain-hi 3/1/1"));
        // Each tile its own disk: the most of theirs, not their sum; a job's run a floor of the next.
        let tiles: Vec<String> = (0..=2).map(|i| format!("3/{i}/1")).collect();
        for (t, mb) in tiles.iter().zip([500, 2_000, 400]) {
            c.add_costs(&[(
                cost_key("lo", t),
                Cost { peak_mb: 800, secs: 90, worker: None, v: cost_version("lo"), ..Default::default() },
            )]);
            c.add_disks(&[(cost_key("lo", t), mb)]);
        }
        assert_eq!(c.measured_batch("lo", &tiles).map(|m| m.disk_mb), Some(2_000));
        c.add_job_run("lo", &tiles, 2_100);
        drop(c);
        // Started again: v6 read, nothing more dropped.
        let (c, _port) = start_for_test(&dir, "m4", "");
        assert_eq!((c.job_disk("lo"), c.fill_mb("base packs")), (2_100, 0));
        assert_eq!(c.disks().get("lo 3/1/1"), Some(&2_000));
    }

    #[test]
    fn a_floor_keeps_a_target_from_a_worker_too_small_and_a_measure_takes_its_place() {
        let (_d, c, w) = start();
        let o = |ts: &[(&str, u64)], _: usize| Offer {
            step: "peaks".into(),
            targets: ts.iter().map(|(t, m)| (t.to_string(), format!("k {t}"), *m)).collect(),
            job: None,
            args: Vec::new(),
        };
        c.offer("p", vec![o(&[("6/1/1", 2500)], 1)]);
        let can = |mem: u64| Ask { can: vec!["peaks".into()], ..ask(mem) };
        let f = |mb: u64, alone: bool| Floor { mb, alone, v: cost_version("peaks") };
        let g = w.ask(&can(4096)).unwrap().unwrap();
        // Stopped past its Mac's limit: given back with what it held, the floor of its target (not
        // another's, nor a target of no lease of it).
        w.give_back_with(
            g.lease,
            "stopped by the memory guard",
            &[(cost_key("peaks", "6/1/1"), f(9000, true)), (cost_key("peaks", "6/9/9"), f(1, true))],
        )
        .unwrap();
        assert_eq!((floor_of(&c, "peaks", "6/1/1"), floor_of(&c, "peaks", "6/9/9")), (Some(f(9000, true)), None));
        assert_eq!(mem_of(&c, "peaks", "6/1/1"), Some(9000), "never below its floor");
        // Not to a worker that spares less; to one that spares more.
        assert!(w.ask(&can(4096)).unwrap().is_none());
        let g = w.ask(&can(10 << 10)).unwrap().unwrap();
        // A floor only rises (a lower one seen later changes nothing); it moves with the pool's state.
        w.give_back_with(g.lease, "the build paused", &[(cost_key("peaks", "6/1/1"), f(5000, true))]).unwrap();
        assert_eq!(floor_of(&c, "peaks", "6/1/1").map(|f| f.mb), Some(9000));
        assert_eq!(c.pool_state().floors.get(&cost_key("peaks", "6/1/1")).map(|f| f.mb), Some(9000));
        // A run's measure takes its place.
        c.add_costs(&[(
            cost_key("peaks", "6/1/1"),
            Cost { peak_mb: 3000, secs: 60, worker: None, v: cost_version("peaks"), ..Default::default() },
        )]);
        assert_eq!((floor_of(&c, "peaks", "6/1/1"), mem_of(&c, "peaks", "6/1/1")), (None, Some(3000)));
        let g = w.ask(&can(4096)).unwrap().unwrap();
        // A member's done carries its floors (of the lease's targets alone).
        let h = Handoff {
            changes: [("work/peaks/6-1-1".to_string(), Some("work/peaks/6-1-1.0000000000000003.sect".to_string()))]
                .into(),
            done: Some(("peaks".into(), vec![("6/1/1".into(), "k 6/1/1".into())])),
            ..Default::default()
        };
        w.done(&Done {
            lease: g.lease,
            handoff: Some(h),
            floors: vec![(cost_key("peaks", "6/1/1"), f(3500, true)), (cost_key("peaks", "6/7/7"), f(9, true))],
            ..Default::default()
        })
        .unwrap();
        assert_eq!((floor_of(&c, "peaks", "6/1/1").map(|f| f.mb), floor_of(&c, "peaks", "6/7/7")), (Some(3500), None));
        // A batch's floor gives way to one learned alone, even lower; a floor of an older way of its
        // step sizes no measure of the target (crate::needs: a z6 tile's v1 floors held malloc's
        // cached blocks), only its cold start's room (task #1253 review, `Sched::cold_floor`).
        c.add_floors(&[(cost_key("peaks", "6/2/2"), f(20_000, false))]);
        c.add_floors(&[(cost_key("peaks", "6/2/2"), f(4000, true))]);
        assert_eq!(floor_of(&c, "peaks", "6/2/2"), Some(f(4000, true)));
        c.add_floors(&[(cost_key("terrain-hi", "6/3/3"), Floor { mb: 20_000, alone: true, v: 1 })]);
        let cold = c.holding_floor("terrain-hi", "6/3/3").map(|f| f.mb);
        assert_eq!((cold, mem_of(&c, "terrain-hi", "6/3/3")), (Some(20_000), None));
        // The OSM pass's floor puts an earlier pass's away.
        c.add_floors(&[(cost_key("osm-pass", "2026-08-01"), f(30_000, true))]);
        c.add_floors(&[(cost_key("osm-pass", "2026-09-28"), f(31_000, true))]);
        assert_eq!(
            (floor_of(&c, "osm-pass", "2026-08-01"), floor_of(&c, "osm-pass", "2026-09-28").map(|f| f.mb)),
            (None, Some(31_000))
        );
        // A target whose floor is a batch's, under what a worker spares, goes in a run as any.
        c.offer("p", vec![o(&[("6/4/1", 100), ("6/4/2", 100), ("6/4/3", 100)], 3)]);
        c.add_floors(&[(cost_key("peaks", "6/4/2"), f(2000, false))]);
        let g = w.ask(&can(8 << 10)).unwrap().unwrap();
        let Granted::Job { targets, .. } = g.work else { panic!() };
        assert_eq!(targets.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["6/4/1", "6/4/2", "6/4/3"]);
        // Kept across a restart of the coordinator; cleared as the owner asks (`scenic pool floors`).
        let docs = c.shared.lock().unwrap().keep.store().unwrap().snapshot().docs;
        let kept = kept::Loaded::of(&docs).floors;
        assert_eq!(kept.get(&cost_key("peaks", "6/2/2")), Some(&f(4000, true)));
        let (code, v) = w
            .post_json("/api/floors", &serde_json::json!({ "clear": true, "step": "peaks", "target": "6/2/2" }))
            .unwrap();
        assert!(
            code == 200
                && v["floors"].get(cost_key("peaks", "6/2/2")).is_none()
                && v["floors"].get(cost_key("peaks", "6/1/1")).is_some(),
            "{v}"
        );
        assert!(c.floors(true, Some("peaks"), None).keys().all(|k| !k.starts_with("peaks ")));
        assert!(c.floors(true, None, None).is_empty());
    }

    /// Task #1510: `scenic pool needs` prints the model this coordinator holds (its measures, as
    /// its store keeps them), asked of it: a step measured now is in it.
    #[test]
    fn the_needs_table_is_the_coordinators() {
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "depth", &[("6/1/1", Some((500, 20_000, 2000)))]);
        let (code, v) = w.post_json("/api/needs", &serde_json::json!({})).unwrap();
        assert_eq!(code, 200, "{v}");
        let table = v["table"].as_str().unwrap();
        assert!(table.lines().any(|l| l.starts_with("depth ")), "{table}");
    }

    #[test]
    fn a_clear_over_http_changes_what_the_running_coordinator_sizes_and_holds() {
        let (_d, c, w) = start();
        c.offer(
            "p",
            vec![Offer {
                step: "peaks".into(),
                targets: vec![("6/1/1".into(), "k".into(), 2500)],
                job: None,
                args: Vec::new(),
            }],
        );
        c.add_floors(&[(cost_key("peaks", "6/1/1"), Floor { mb: 43_000, alone: true, v: cost_version("peaks") })]);
        assert_eq!(mem_of(&c, "peaks", "6/1/1"), Some(43_000));
        assert!(c.holding_floor("peaks", "6/1/1").is_some());
        let (code, v) = w.post_json("/api/floors", &serde_json::json!({ "clear": true, "step": "peaks" })).unwrap();
        assert_eq!(code, 200);
        assert_eq!((v["cleared"]["floors"].as_u64(), v["cleared"]["disks"].as_u64()), (Some(1), Some(0)), "{v}");
        assert_eq!(c.holding_floor("peaks", "6/1/1"), None, "the floor held it off a Mac still");
        assert_eq!(mem_of(&c, "peaks", "6/1/1"), None, "and sized it: a cold start again");
    }

    /// Task #780: the owner's redo (`scenic redo`, with the build's key) is taken for the agent, its
    /// step's current name and its targets once each, numbered; a step with no key per target, a
    /// bad target or a page's ask is refused.
    #[test]
    fn the_owners_redo_is_taken_for_the_agent() {
        let (_d, c, w) = start();
        let (code, v) = w
            .post_json(
                "/api/redo",
                &serde_json::json!({ "step": "terrain", "targets": ["6/18/22", "6/18/22", "6/18/23"], "by": "t" }),
            )
            .unwrap();
        assert_eq!(code, 200, "{v}");
        assert!(v["after"]["term"].is_u64() && v["after"]["n"].is_u64(), "{v}");
        let asks = c.take_redo_asks();
        assert_eq!(asks.len(), 1);
        assert_eq!(
            (asks[0].n, asks[0].step.as_str(), asks[0].targets.clone()),
            (v["n"].as_u64().unwrap(), "terrain-hi", vec!["6/18/22".to_string(), "6/18/23".into()])
        );
        for bad in [
            serde_json::json!({ "step": "catalog", "targets": ["x"] }),
            serde_json::json!({ "step": "terrain-hi", "targets": [] }),
            serde_json::json!({ "step": "terrain-hi", "targets": ["6/1/../2"] }),
        ] {
            assert_ne!(w.post_json("/api/redo", &bad).map(|r| r.0).unwrap_or(500), 200, "{bad}");
        }
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let page = send(
            &addr,
            "POST",
            "/api/redo",
            None,
            &[],
            &serde_json::json!({ "step": "terrain-hi", "targets": ["6/1/1"] }),
        )
        .0;
        assert_eq!(page, 403, "not a page's");
        assert!(c.take_redo_asks().is_empty());
    }

    /// A floor of another way than its step's now (from before a fix) sizes no measure of the
    /// target (`peak_of`, the needs); while the target is a cold start, it is what its cold start
    /// held at least (task #1253 review: `Sched::cold_floor`), so it holds it off a Mac short of
    /// it, `scenic pool floors --clear` lifting it.
    #[test]
    fn a_floor_of_before_a_steps_fix_sizes_only_its_cold_start() {
        let (_d, c, _w) = start();
        let old = cost_version("bld-fetch").wrapping_add(1);
        c.add_floors(&[(cost_key("bld-fetch", "6/1/1"), Floor { mb: 43_000, alone: true, v: old })]);
        assert_eq!(c.holding_floor("bld-fetch", "6/1/1").map(|f| f.mb), Some(43_000));
        assert!(mem_of(&c, "bld-fetch", "6/1/1").is_none());
        assert!(c.shared.lock().unwrap().peak_of("bld-fetch", "6/1/1", 0, 0) < 43_000);
        c.floors(true, Some("bld-fetch"), None);
        assert_eq!(c.holding_floor("bld-fetch", "6/1/1"), None);
    }

    /// Task #1253 confirm review (M1): an old way's floor past the most any Mac that runs its step
    /// holds for jobs at its best (`Sched::step_room`) is dropped from its cold start: no figure,
    /// so it runs alone and the guard learns its floor of the way it runs now, where it would
    /// have waited for the owner to clear it. One within that room sizes and holds it.
    #[test]
    fn an_old_floor_past_every_macs_room_leaves_its_cold_start_with_no_figure() {
        let (_d, c, _w) = start();
        let old = cost_version("bld-fetch").wrapping_add(1);
        let t = vec!["6/1/1".to_string()];
        c.add_floors(&[(cost_key("bld-fetch", "6/1/1"), Floor { mb: 43_000, alone: true, v: old })]);
        let mac = Ask {
            can: vec!["bld-fetch".into()],
            cap: Some(Capacity { at: unix_now(), limit_mb: 32_000, ..Default::default() }),
            ..ask(32_000)
        };
        {
            let mut s = c.shared.lock().unwrap();
            s.sched.set_step_rooms([&mac]);
            assert_eq!(s.cold_floor("bld-fetch", "6/1/1"), None);
            assert!(s.provisional("bld-fetch", &t).is_none() && s.no_figure("bld-fetch", &t), "no figure: alone");
        }
        c.add_floors(&[(
            cost_key("bld-fetch", "6/1/1"),
            Floor { mb: 20_000, alone: true, v: cost_version("bld-fetch") },
        )]);
        assert_eq!(c.holding_floor("bld-fetch", "6/1/1").map(|f| f.mb), Some(20_000), "its new floor learned");
        c.floors(true, Some("bld-fetch"), None);
        c.add_floors(&[(cost_key("bld-fetch", "6/1/1"), Floor { mb: 30_000, alone: true, v: old })]);
        let s = c.shared.lock().unwrap();
        assert_eq!(s.cold_floor("bld-fetch", "6/1/1"), Some(30_000), "within the room: sized by it");
    }

    /// Task #1253 confirm review (L5): a cold start of several targets whose old floors differ
    /// needs the room of the largest: an idle Mac short of it isn't sent the job, where it is sent
    /// its lighter target alone, and a Mac with the room is sent both.
    #[test]
    fn a_cold_start_of_several_targets_needs_its_largest_old_floor() {
        let (_d, c, _w) = start();
        let old = cost_version("peaks").wrapping_add(1);
        c.add_floors(&[
            (cost_key("peaks", "6/1/1"), Floor { mb: 2_000, alone: true, v: old }),
            (cost_key("peaks", "6/1/2"), Floor { mb: 10_900, alone: true, v: old }),
        ]);
        let ts = |t: &[&str]| t.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        let can = |mem: u64| Ask { can: vec!["peaks".into()], ..ask(mem) };
        let s = c.shared.lock().unwrap();
        let now = Instant::now();
        assert!(!s.cold_fits("peaks", &ts(&["6/1/1", "6/1/2"]), &can(8192), now), "short of its largest");
        assert!(s.cold_fits("peaks", &ts(&["6/1/1"]), &can(8192), now), "its lighter alone");
        assert!(s.cold_fits("peaks", &ts(&["6/1/1", "6/1/2"]), &can(16 << 10), now));
    }

    /// Task #1253 review (H2): a cold start whose one measure is a floor of another way learned
    /// alone (region-tiles' 10.9 GB on 21 Nov, its runs' costs none) is sized by it, as it is: a
    /// Mac whose ask is short of it, idle or not, isn't granted it; one with the room is, at that
    /// figure. A floor of another way learned in a batch says nothing (its batch's caches), and
    /// one of a target measured the way it runs now holds nothing (`peak_of` and the needs alone).
    #[test]
    fn a_cold_start_known_by_an_old_floor_alone_waits_for_a_mac_with_its_room() {
        let (_d, c, w) = start();
        let old = cost_version("peaks").wrapping_add(1);
        let offer = |t: &str| Offer {
            step: "peaks".into(),
            targets: vec![(t.into(), format!("k {t}"), 0)],
            job: None,
            args: Vec::new(),
        };
        c.offer("p", vec![offer("6/1/1")]);
        let can = |mem: u64| Ask { can: vec!["peaks".into()], ..ask(mem) };
        c.add_floors(&[(cost_key("peaks", "6/1/1"), Floor { mb: 10_900, alone: true, v: old })]);
        assert!(!c.shared.lock().unwrap().never_measured("peaks"));
        assert_eq!(c.holding_floor("peaks", "6/1/1").map(|f| f.mb), Some(10_900), "the guard holds by it");
        assert!(w.ask(&can(8192)).unwrap().is_none(), "an idle Mac short of it: held");
        let g = w.ask(&can(16 << 10)).unwrap().expect("a Mac with the room");
        assert_eq!(g.peak_mb, 10_900, "at the figure its floor gives");
        w.give_back(g.lease, "the build paused").unwrap();
        // (One learned in a batch: no figure, so the cold start goes alone to an idle Mac.)
        c.floors(true, Some("peaks"), None);
        c.add_floors(&[(cost_key("peaks", "6/1/1"), Floor { mb: 10_900, alone: false, v: old })]);
        assert_eq!(c.holding_floor("peaks", "6/1/1"), None);
        let g = w.ask(&can(8192)).unwrap().expect("a batch's floor holds nothing");
        assert_eq!(g.peak_mb, 0);
    }

    /// Task #1606 (30 Nov, live): unit's way moved (#1263), so its 1128 runs were all of another
    /// way, and its last z6 tiles' extract guesses (20.1 GB for 6/18/23's) fit no Mac. A guess-first
    /// step with no run of the way it runs now is a cold start (crate::needs::From::Table), not
    /// sized by its guess as if measured: it goes alone to a Mac holding no job, though its
    /// provisional need fits none and no floor of its says anything, one job of its step in the
    /// pool at a time; never beside a job, nor a second cold start on that Mac. Task #1607 (30 Nov,
    /// live): the same where the Macs' limit (31 GB, the mini's) holds the guess but their sustained
    /// room (5.4 GB, its `Capacity::best`) doesn't: a guess is weighed against what they sustain.
    #[test]
    fn a_guess_first_steps_cold_start_past_every_mac_goes_alone_to_an_idle_mac() {
        let best = |mem_mb: u64| crate::agent::forecast::MacRoom { mem_mb, cores: 8 };
        for (limit_mb, best) in [(16_000, None), (31_744, Some(best(5_444)))] {
            guess_past_every_mac_goes_alone(limit_mb, best);
        }
    }

    /// `a_guess_first_steps_cold_start_past_every_mac_goes_alone_to_an_idle_mac` on Macs of
    /// capacity limit `limit_mb` and sustained best `best`.
    fn guess_past_every_mac_goes_alone(limit_mb: u64, best: Option<crate::agent::forecast::MacRoom>) {
        let (_d, c, m1, _clock) = every((0, 0));
        let m2 = client::Client::at(m1.urls(), c.contact.token.clone(), "m2");
        let old = cost_version("unit").wrapping_add(1);
        let costs: Vec<(String, Cost)> = (1..=12u64)
            .map(|i| (format!("6/1/{i}"), Cost { peak_mb: 13_000, secs: 600, v: old, ..Default::default() }))
            .collect();
        c.add_costs_by(&costs, "m1");
        measured_offer(&c, "lo", &[("3/1/1", Some((500, 100, 60)))]);
        let units: Vec<(String, String, u64)> =
            ["6/18/23", "6/18/24"].iter().map(|t| (t.to_string(), format!("k {t}"), 2058 << 20)).collect();
        let lo = vec![("3/1/1".to_string(), "k 3/1/1".to_string(), 0)];
        c.offer(
            "p",
            vec![
                Offer { step: "unit".into(), targets: units, job: None, args: Vec::new() },
                Offer { step: "lo".into(), targets: lo, job: None, args: Vec::new() },
            ],
        );
        let t = vec!["6/18/23".to_string()];
        {
            let s = c.shared.lock().unwrap();
            assert_eq!(s.cold_floor("unit", "6/18/23"), None, "no floor of its says anything");
            assert!(s.provisional("unit", &t).is_some_and(|m| m.mem_mb > 16_000), "past every Mac");
        }
        // (Each Mac holds `limit_mb` for jobs at its best (its capacity's limit, `Sched::step_room`)
        // and sustains `best` (`Sched::sustained_room`).)
        let idle = |w: &str, want: usize| {
            let a = every_ask(w, "unit", 3_600, 100_000);
            let cap = a.cap.clone().map(|c| Capacity { limit_mb, best, ..c });
            Ask { want, can: vec!["unit".into(), "lo".into()], cap, ..a }
        };
        // (m2 holds a job of another step: no cold start past its room beside it, the job's cores
        // left idle too (`Capacity::idle`), so its Mac's cores don't keep the cold start out alone.)
        let lo = m2.ask(&Ask { can: vec!["lo".into()], ..idle("m2", 1) }).unwrap().expect("lo");
        let beside = idle("m2", 3);
        let cap = beside.cap.clone().map(|c| Capacity { idle: vec![lo.lease], ..c });
        assert!(granted(&m2, &Ask { cap, ..beside }).is_empty(), "never beside a job");
        // (m1 holds nothing: one job of it, alone, though it wants three.)
        let g = m1.ask(&idle("m1", 3)).unwrap().expect("alone, to the idle Mac");
        assert!(matches!(&g.work, Granted::Job { targets, .. } if targets.len() == 1 && targets[0].0 == "6/18/23"));
        assert!(g.more.is_empty(), "nothing beside it");
        m2.give_back(lo.lease, "the test").unwrap();
        let unit_only = |w: &str| Ask { can: vec!["unit".into()], ..idle(w, 3) };
        assert!(granted(&m2, &unit_only("m2")).is_empty(), "one cold start of its step in the pool at a time");
        assert!(granted(&m1, &unit_only("m1")).is_empty(), "nor a second on its Mac");
        assert!(c.shared.lock().unwrap().measured("unit", "6/18/24").is_none(), "no run of the way it runs now");
        // (Its first run of the way it runs now, 3 GB: 6/18/24's guess past what every Mac sustains
        // is still no measure, so it too goes alone to an idle Mac, one at a time.)
        m1.give_back(g.lease, "the test").unwrap();
        c.add_costs_by(
            &[(
                "6/18/23".to_string(),
                Cost { peak_mb: 3_000, secs: 600, v: cost_version("unit"), ..Default::default() },
            )],
            "m1",
        );
        let next = vec![("6/18/24".to_string(), "k 6/18/24".to_string(), 2058 << 20)];
        c.offer("p", vec![Offer { step: "unit".into(), targets: next, job: None, args: Vec::new() }]);
        assert!(c.shared.lock().unwrap().measured("unit", "6/18/24").is_none(), "a guess past every Mac");
        let g = m2.ask(&unit_only("m2")).unwrap().expect("alone, to the idle Mac");
        assert!(matches!(&g.work, Granted::Job { targets, .. } if targets.len() == 1 && targets[0].0 == "6/18/24"));
        assert!(granted(&m1, &unit_only("m1")).is_empty(), "one at a time");
    }

    /// Task #1253 review: a z6 tile's run of another way than unit's now, one that would sort after
    /// it too, sizes nothing (`unit_peak`): its extract's guess does.
    #[test]
    fn a_z6_tiles_peak_of_a_later_way_is_no_measure() {
        let v = cost_version("unit");
        let costs =
            |v: u32| BTreeMap::from([("6/1/1".to_string(), Cost { peak_mb: 9000, secs: 60, v, ..Default::default() })]);
        assert_eq!(unit_peak(v, &costs(v), "6/1/1", 500 << 20), 9000);
        assert_eq!(unit_peak(v, &costs(v.wrapping_add(1)), "6/1/1", 500 << 20), 5000);
    }

    /// Task #1253: a step whose code version moved (its cost version, derived from it, another
    /// now: the costs and floors kept are of its way before, here a greater one, as a way that
    /// sorted after it would be) is sized by none of them: neither its old peak nor its old floor
    /// raises `peak_of` (they size its cold start alone); its next run's peak sizes it, and a floor of the old way
    /// learned after it raises nothing, where one of the way it runs now does. Another step's
    /// measures of its own way, kept beside them, size it throughout.
    #[test]
    fn a_ways_change_leaves_its_old_peak_and_floors_out_and_its_next_run_sizes_it() {
        let (_d, c, _w) = start();
        let (step, t, key) = ("terrain-hi", "6/1/1", cost_key("terrain-hi", "6/1/1"));
        let (now, old) = (cost_version(step), cost_version(step).wrapping_add(1));
        let run = |mb: u64, v: u32| Cost { peak_mb: mb, secs: 60, v, ..Default::default() };
        let peak = |c: &Coordinator| c.shared.lock().unwrap().peak_of(step, t, 0, 0);
        let other = cost_key("slope-hi", "6/1/1");
        c.add_costs_by(&[(other.clone(), run(800, cost_version("slope-hi")))], "m1");
        c.add_costs_by(&[(key.clone(), run(10_700, old))], "m1");
        c.add_floors(&[(key.clone(), Floor { mb: 20_000, alone: true, v: old })]);
        assert!(mem_of(&c, step, t).is_none(), "a cold start: nothing of the way it runs now");
        // (Its cold start alone is sized by them: its old run's 3/2, or its old floor as it is.)
        assert_eq!(c.holding_floor(step, t).map(|f| f.mb), Some(20_000), "its cold start's room");
        let cold = c.shared.lock().unwrap().provisional(step, &[t.to_string()]).map(|m| m.mem_mb);
        assert_eq!(cold, Some(20_000));
        assert!(peak(&c) < 10_700, "neither its old peak nor its old floor sizes it: {}", peak(&c));
        assert_eq!(mem_of(&c, "slope-hi", t), Some(800), "another step's own way, as kept");
        c.add_costs_by(&[(key.clone(), run(1_500, now))], "m1");
        assert_eq!((mem_of(&c, step, t), peak(&c)), (Some(1_500), 1_500), "its next run");
        c.add_floors(&[(key.clone(), Floor { mb: 20_000, alone: true, v: old })]);
        assert_eq!(peak(&c), 1_500, "a floor of its old way raises nothing");
        assert_eq!(c.holding_floor(step, t), None);
        c.add_floors(&[(key.clone(), Floor { mb: 3_000, alone: true, v: now })]);
        assert_eq!(peak(&c), 3_000, "one of the way it runs now does");
        c.add_floors(&[(key, Floor { mb: 20_000, alone: true, v: old })]);
        assert_eq!(peak(&c), 3_000, "nor does a later floor of the old way take its place");
        assert_eq!(mem_of(&c, "slope-hi", t), Some(800));
    }

    /// Task #657: the scheduler's look-ups kept (`Sched::offered`, `measured_of`, the Book's NAS
    /// rates) grant as they'd grant worked out afresh. Two coordinators take one random run of
    /// offers, measures (costs, floors, disk floors), asks, finishes, failures and lapses; before
    /// each ask the second's kept look-ups are dropped (its offers indexed again, its memo and
    /// models emptied). Their grants are the same, every one; and the offer index, `failed_any` and
    /// `done_any` say what a scan of the whole says.
    #[test]
    fn kept_lookups_grant_as_fresh_ones() {
        let (_da, a, _wa) = start();
        let (_db, b, _wb) = start();
        let t0 = Instant::now();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n.max(1)
        };
        let steps = ["pack", "peaks", "terrain-hi", "depth"];
        let tile = |i: u64| format!("6/{}/{}", i % 7, i / 7);
        // (Each job's lease in each: their ids are each coordinator's own.)
        let mut leases: Vec<(u64, u64)> = Vec::new();
        let (mut grants, mut offered) = (0usize, 0usize);
        for round in 0..600u64 {
            let now = t0 + Duration::from_secs(round * 7);
            let clock = sched::Clock { now, unix: 1_800_000_000 + round * 7 };
            match rnd(10) {
                0 => {
                    let offers: Vec<Offer> = (0..1 + rnd(3))
                        .map(|_| {
                            let st = steps[rnd(steps.len() as u64) as usize];
                            let n = 1 + rnd(12);
                            Offer {
                                step: st.into(),
                                targets: (0..n)
                                    .map(|_| {
                                        let t = tile(rnd(12));
                                        (t.clone(), format!("k {t}"), rnd(3) * 400)
                                    })
                                    .collect(),
                                job: None,
                                args: Vec::new(),
                            }
                        })
                        .collect();
                    offered += 1;
                    a.offer("p", offers.clone());
                    b.offer("p", offers);
                }
                1 => {
                    let (st, t) = (steps[rnd(4) as usize], tile(rnd(12)));
                    let c = Cost {
                        peak_mb: 100 + rnd(30) * 500,
                        secs: 10 + rnd(600),
                        worker: None,
                        v: if rnd(5) == 0 { 0 } else { cost_version(st) },
                        sizes: [("threads".to_string(), 1)].into(),
                        ..Default::default()
                    };
                    a.add_costs_by(&[(cost_key(st, &t), c.clone())], "m1");
                    b.add_costs_by(&[(cost_key(st, &t), c)], "m1");
                }
                2 | 3 => {
                    let (st, t, mb) = (steps[rnd(4) as usize], tile(rnd(12)), rnd(40) * 1000);
                    a.add_disks(&[(cost_key(st, &t), mb)]);
                    b.add_disks(&[(cost_key(st, &t), mb)]);
                }
                4 => {
                    let (st, t) = (steps[rnd(4) as usize], tile(rnd(12)));
                    let f = Floor { mb: 1000 + rnd(20) * 1000, alone: rnd(2) == 0, v: cost_version(st) };
                    a.add_floors(&[(cost_key(st, &t), f)]);
                    b.add_floors(&[(cost_key(st, &t), f)]);
                }
                5 if !leases.is_empty() => {
                    // A job ended: its targets done, or some failed, or its lease lapsed.
                    let ids = leases.remove(rnd(leases.len() as u64) as usize);
                    let how = rnd(3);
                    for (c, id) in [(&a, ids.0), (&b, ids.1)] {
                        let mut s = c.shared.lock().unwrap();
                        let Some(l) = s.leases.all(now).into_iter().find(|l| l.id == id) else { continue };
                        if let Work::Job { step, targets } = &l.work {
                            for (t, k) in targets {
                                match how {
                                    0 => {
                                        s.done.insert((step.clone(), t.clone()), k.clone());
                                    }
                                    1 => {
                                        s.failed.insert((l.worker.clone(), cost_key(step, t)), (now, 1));
                                    }
                                    _ => {}
                                }
                            }
                        }
                        s.end(id);
                    }
                }
                _ => {
                    let lead = rnd(3) == 0;
                    let ask = Ask {
                        worker: if lead { "m4".into() } else { format!("w{}", rnd(3)) },
                        kind: "native".into(),
                        can: steps.iter().map(|s| s.to_string()).collect(),
                        mem_mb: 2_000 + rnd(30) * 1_000,
                        cores: 8,
                        disk_mb: Some(5_000 + rnd(40) * 1_000),
                        ..Default::default()
                    };
                    // (What each offered target and live job measures, as kept and afresh.)
                    let measures = |s: &Shared| {
                        let m: Vec<_> = s
                            .offers
                            .iter()
                            .flat_map(|o| o.targets.iter().map(|t| s.measured(&o.step, &t.0)).collect::<Vec<_>>())
                            .collect();
                        let l: Vec<u64> = s.leases.all(now).iter().map(|l| s.lease_mem(l)).collect();
                        (m, l)
                    };
                    let (ma, pa) = {
                        let mut s = a.shared.lock().unwrap();
                        let offers = s.offers.clone();
                        (measures(&s), s.sched.pack(&ask, &offers, lead, clock).0)
                    };
                    let pb = {
                        let mut s = b.shared.lock().unwrap();
                        let offers = s.offers.clone();
                        s.set_offers(offers.clone());
                        s.needs = Default::default();
                        // (The offer index and the shortcuts against a scan of the whole.)
                        for o in &offers {
                            for t in &o.targets {
                                let first = offers
                                    .iter()
                                    .filter(|x| x.step == o.step)
                                    .find_map(|x| x.targets.iter().find(|y| y.0 == t.0))
                                    .map(|y| y.2);
                                assert_eq!(s.offered_size(&o.step, &t.0), first);
                            }
                            assert_eq!(s.done_any(&o.step), s.done.keys().any(|(st, _)| *st == o.step));
                        }
                        assert_eq!(s.failed_any(&ask.worker), s.failed.keys().any(|(w, _)| *w == ask.worker));
                        assert_eq!(ma, measures(&s), "round {round}: the measures kept");
                        s.sched.pack(&ask, &offers, lead, clock).0
                    };
                    let same = |p: &[sched::Pick]| -> Vec<sched::Pick> {
                        p.iter().map(|x| sched::Pick { lease: 0, ..x.clone() }).collect()
                    };
                    assert_eq!(same(&pa), same(&pb), "round {round}: {ask:?}");
                    grants += pa.len();
                    leases.extend(pa.iter().zip(&pb).map(|(x, y)| (x.lease, y.lease)));
                }
            }
        }
        assert!(grants > 30 && offered > 30, "the run granted {grants} jobs over {offered} offers");
    }

    /// Task #1163 review: placement's slack order moved from the `/work/ask` route into
    /// `Sched::pack` grants as the route's did. Two coordinators take one random run of offers,
    /// measures, slacks, asks (members' and the lead's, one job or several) and ends. The first
    /// packs as before the move: a member's offers sorted by slack before the packing, its
    /// placement's slacks all equal (so the packing orders nothing; its draws are the same); the
    /// second packs offers in plan order by the real slacks. Their grants are the same, every one.
    #[test]
    fn slack_order_in_the_packing_grants_as_the_routes_did() {
        let (_da, a, _wa) = start();
        let (_db, b, _wb) = start();
        let t0 = Instant::now();
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n.max(1)
        };
        let steps = ["pack", "peaks", "terrain-hi", "depth", "slope-hi"];
        let tile = |i: u64| format!("6/{}/{}", i % 7, i / 7);
        let mut slack: Option<crate::agent::placement::Placement> = None;
        let mut leases: Vec<(u64, u64)> = Vec::new();
        let (mut grants, mut reordered) = (0usize, 0usize);
        let mut refusals: BTreeSet<sched::Rule> = BTreeSet::new();
        for round in 0..800u64 {
            let now = t0 + Duration::from_secs(round * 7);
            let clock = sched::Clock { now, unix: 1_800_000_000 + round * 7 };
            match rnd(10) {
                0 => {
                    let some: Vec<&str> = steps.iter().copied().filter(|_| rnd(3) > 0).collect();
                    let offers: Vec<Offer> = some
                        .into_iter()
                        .map(|st| Offer {
                            step: st.to_string(),
                            targets: (0..1 + rnd(8))
                                .map(|_| {
                                    let t = tile(rnd(12));
                                    (t.clone(), format!("k {t}"), rnd(3) * 400)
                                })
                                .collect(),
                            job: None,
                            args: Vec::new(),
                        })
                        .collect();
                    a.offer("p", offers.clone());
                    b.offer("p", offers);
                }
                1 => {
                    let (st, t) = (steps[rnd(5) as usize], tile(rnd(12)));
                    let c = Cost {
                        peak_mb: 100 + rnd(30) * 500,
                        secs: 10 + rnd(900),
                        v: cost_version(st),
                        sizes: [("threads".to_string(), 1 + rnd(4))].into(),
                        ..Default::default()
                    };
                    a.add_costs_by(&[(cost_key(st, &t), c.clone())], "m1");
                    b.add_costs_by(&[(cost_key(st, &t), c)], "m1");
                }
                2 => {
                    let (st, t, mb) = (steps[rnd(5) as usize], tile(rnd(12)), rnd(40) * 1000);
                    a.add_disks(&[(cost_key(st, &t), mb)]);
                    b.add_disks(&[(cost_key(st, &t), mb)]);
                }
                3 => {
                    // Placement turned off, or on with new slacks (some steps given none).
                    slack = (rnd(4) > 0).then(|| crate::agent::placement::Placement {
                        slack: steps
                            .iter()
                            .map(|s| (s.to_string(), rnd(5)))
                            .filter(|x| x.1 < 4)
                            .map(|(s, v)| (s, v * 600))
                            .collect(),
                    });
                    let flat = slack.as_ref().map(|p| crate::agent::placement::Placement {
                        slack: p
                            .slack
                            .keys()
                            .map(|s| (s.clone(), 0))
                            .chain(steps.iter().map(|s| (s.to_string(), 0)))
                            .collect(),
                    });
                    a.shared.lock().unwrap().placement = flat.map(|p| (p, t0));
                    b.shared.lock().unwrap().placement = slack.clone().map(|p| (p, t0));
                }
                4 if !leases.is_empty() => {
                    let ids = leases.remove(rnd(leases.len() as u64) as usize);
                    let done = rnd(2) == 0;
                    for (c, id) in [(&a, ids.0), (&b, ids.1)] {
                        let mut s = c.shared.lock().unwrap();
                        let Some(l) = s.leases.all(now).into_iter().find(|l| l.id == id) else { continue };
                        if let (true, Work::Job { step, targets }) = (done, &l.work) {
                            for (t, k) in targets {
                                s.done.insert((step.clone(), t.clone()), k.clone());
                            }
                        }
                        s.end(id);
                    }
                }
                _ => {
                    let lead = rnd(3) == 0;
                    let cores = [4, 8, 12][rnd(3) as usize];
                    let ask = Ask {
                        worker: if lead { "m4".into() } else { format!("w{}", rnd(3)) },
                        kind: "native".into(),
                        can: steps.iter().filter(|_| rnd(5) > 0).map(|s| s.to_string()).collect(),
                        mem_mb: 2_000 + rnd(30) * 1_000,
                        cores,
                        want: 1 + rnd(4) as usize,
                        disk_mb: Some(5_000 + rnd(40) * 1_000),
                        cap: (rnd(4) > 0).then(|| Capacity {
                            at: clock.unix,
                            cores,
                            cores_free: cores,
                            ..Default::default()
                        }),
                        ..Default::default()
                    };
                    let pa = {
                        let mut s = a.shared.lock().unwrap();
                        // (The route's sort as it was: a member's offers it can take, by slack.)
                        let mut offers: Vec<Offer> =
                            s.offers.iter().filter(|o| ask.can.contains(&o.step)).cloned().collect();
                        if let Some(p) = slack.as_ref().filter(|_| !lead) {
                            let before = offers.clone();
                            offers.sort_by_key(|o| p.slack_of(&o.step));
                            reordered += usize::from(offers != before);
                        }
                        s.sched.pack(&ask, &offers, lead, clock).0
                    };
                    let pb = {
                        let mut s = b.shared.lock().unwrap();
                        let offers: Vec<Offer> =
                            s.offers.iter().filter(|o| ask.can.contains(&o.step)).cloned().collect();
                        let (picks, why) = s.sched.pack(&ask, &offers, lead, clock);
                        if let Some(h) = why {
                            refusals.insert(h.rule);
                        }
                        picks
                    };
                    let same = |p: &[sched::Pick]| -> Vec<sched::Pick> {
                        p.iter().map(|x| sched::Pick { lease: 0, ..x.clone() }).collect()
                    };
                    assert_eq!(same(&pa), same(&pb), "round {round}: {ask:?}");
                    grants += pa.len();
                    leases.extend(pa.iter().zip(&pb).map(|(x, y)| (x.lease, y.lease)));
                }
            }
        }
        assert!(grants > 40 && reordered > 20, "the run granted {grants} jobs, {reordered} asks' offers reordered");
        assert!(refusals.contains(&sched::Rule::Cores) && refusals.contains(&sched::Rule::Room), "{refusals:?}");
    }

    /// A resumable job offered to the worker whose Mac holds its progress (crate::agent::resume):
    /// granted whole to it alone, whatever another asks with, once while its lease holds it, and
    /// before the plan's other work; none once it's taken off.
    #[test]
    fn a_resumable_job_goes_to_the_worker_holding_its_progress_alone() {
        let (_d, c, m1) = start();
        let port = m1.urls()[0].clone();
        let m2 = client::Client::at(vec![port], c.contact.token.clone(), "m2");
        c.offer(
            "2026-09-01",
            vec![Offer {
                step: "slope-hi".into(),
                targets: vec![("3/2/2".into(), "k".into(), 100)],
                job: None,
                args: Vec::new(),
            }],
        );
        c.offer_resume(Some((
            "m1".into(),
            Offer {
                step: "osm-pass".into(),
                targets: vec![("2026-10-01".into(), "sources/osm/2026-10-01/planet.osm.pbf".into(), 0)],
                job: None,
                args: Vec::new(),
            },
        )));
        let can = |steps: &[&str]| Ask { can: steps.iter().map(|s| s.to_string()).collect(), ..ask(4096) };
        // Another worker asking for it: not its (the plan's work instead, or nothing).
        assert!(w_step(&m2, &can(&["osm-pass"])).is_none());
        // Its own, not asking for it (its file no longer holds it): the plan's work.
        assert_eq!(w_step(&m1, &can(&["slope-hi"])).as_deref(), Some("slope-hi 3/2/2"));
        // Asking for it: granted whole, its pass the job's.
        let g = m1.ask(&can(&["osm-pass", "slope-hi"])).unwrap().unwrap();
        let Granted::Job { step, targets, pass, .. } = g.work else { panic!("a job") };
        assert_eq!((step.as_str(), pass.as_str()), ("osm-pass", "2026-10-01"));
        assert_eq!(targets, vec![("2026-10-01".to_string(), "sources/osm/2026-10-01/planet.osm.pbf".to_string())]);
        // Held by its lease: not granted twice.
        assert!(w_step(&m1, &can(&["osm-pass"])).is_none());
        c.finish(g.lease, &[]);
        c.offer_resume(None);
        assert!(w_step(&m1, &can(&["osm-pass"])).is_none());
    }

    /// This Mac's own agent asking lately with `own` room (memory, disk: MB), as the lead's agent
    /// asks (crate::agent's `lead_grants`).
    fn lead_asks(c: &Coordinator, own: (u64, u64)) {
        let mut s = c.shared.lock().unwrap();
        let now = s.now();
        let a = Ask {
            worker: "m4".into(),
            kind: "native".into(),
            can: crate::agent::steps::TABLE.iter().map(|r| r.name.to_string()).collect(),
            mem_mb: own.0,
            disk_mb: Some(own.1),
            ..Default::default()
        };
        s.seen("m4", "asked".into(), Some(&a), now);
    }

    /// Every step to every member (docs/pool.md §7.2, §7.7): a coordinator on a
    /// clock of the test's (none moves it but the test), this Mac's own agent asking with room
    /// `own` (none asking with (0, 0)); a step's offer of `ts` (target, its measures: memory, disk,
    /// seconds; None: never run).
    fn every(own: (u64, u64)) -> (tempfile::TempDir, Coordinator, client::Client, Arc<store::clock::Virtual>) {
        let (d, c, w) = start();
        let clock = store::clock::Virtual::new();
        c.shared.lock().unwrap().clock = clock.clone();
        if own != (0, 0) {
            lead_asks(&c, own);
        }
        (d, c, w, clock)
    }

    fn measured_offer(c: &Coordinator, step: &str, ts: &[(&str, Option<(u64, u64, u64)>)]) {
        for (t, m) in ts {
            if let Some((mem, disk, secs)) = m {
                // (Measured on m1: its own pace; on a Mac with no runs of the step, another worker's
                // run counts twice its time, crate::needs::Book::secs_on. Its run's threads said: a
                // serial step's.)
                let sizes = [("threads".to_string(), 1)].into();
                c.add_costs_by(
                    &[(
                        cost_key(step, t),
                        Cost {
                            peak_mb: *mem,
                            secs: *secs,
                            worker: None,
                            v: cost_version(step),
                            sizes,
                            ..Default::default()
                        },
                    )],
                    "m1",
                );
                c.add_disks(&[(cost_key(step, t), *disk)]);
            }
        }
        c.offer(
            "p",
            vec![Offer {
                step: step.into(),
                targets: ts.iter().map(|(t, _)| (t.to_string(), format!("k {t}"), 0)).collect(),
                job: None,
                args: Vec::new(),
            }],
        );
    }

    /// A new app's ask (it carries its Mac's capacity: `Ask::cap`).
    fn every_ask(worker: &str, can: &str, mem_mb: u64, disk_mb: u64) -> Ask {
        Ask {
            worker: worker.into(),
            kind: "native".into(),
            can: vec![can.into()],
            mem_mb,
            cores: 8,
            disk_mb: Some(disk_mb),
            cap: Some(Capacity { at: unix_now(), cores: 8, cores_free: 8, ..Default::default() }),
            ..Default::default()
        }
    }

    fn granted(w: &client::Client, a: &Ask) -> Vec<String> {
        match w.ask(a).unwrap().map(|g| g.work) {
            Some(Granted::Job { targets, .. }) => targets.into_iter().map(|t| t.0).collect(),
            _ => Vec::new(),
        }
    }

    /// A member offered the map tiles' `pack` (no shared step) by its measures: a run from the front
    /// of the plan, as many targets as fit a quarter of an hour by their measured times (the run's
    /// first whatever its time), and its next run just after its last.
    #[test]
    fn every_step_a_member_takes_pack_in_runs_of_a_quarter_hour_by_measured_time() {
        let (_d, c, w, _clock) = every((0, 0));
        let m = Some((500, 100, 300));
        measured_offer(
            &c,
            "pack",
            &[("6/1/1", m), ("6/1/2", m), ("6/1/3", m), ("6/1/4", m), ("6/1/5", Some((500, 100, 2000))), ("6/1/6", m)],
        );
        let a = every_ask("m1", "pack", 4096, 10_000);
        // Three of 300 s: 900 s, a quarter of an hour; a fourth would pass it.
        assert_eq!(granted(&w, &a), ["6/1/1", "6/1/2", "6/1/3"]);
        // Next, just after its last: 6/1/4, then 6/1/5's 2000 s past the quarter hour, so alone.
        assert_eq!(granted(&w, &a), ["6/1/4"]);
        assert_eq!(granted(&w, &a), ["6/1/5"], "a run's first whatever its time");
        assert_eq!(granted(&w, &a), ["6/1/6"]);
        assert!(granted(&w, &a).is_empty());
        // A target measured of a step with no time: one a job.
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "lo", &[("3/1/1", Some((500, 0, 0))), ("3/1/2", Some((500, 0, 0)))]);
        c.shared.lock().unwrap().costs.clear();
        c.add_floors(&[
            (cost_key("lo", "3/1/1"), Floor { mb: 500, alone: true, v: 0 }),
            (cost_key("lo", "3/1/2"), Floor { mb: 500, alone: true, v: 0 }),
        ]);
        assert_eq!(granted(&w, &every_ask("m1", "lo", 4096, 10_000)), ["3/1/1"]);
    }

    /// A member short of a target's measured memory or disk is offered none of it; its disk summed
    /// over a run ends the run within its room.
    #[test]
    fn every_step_a_member_short_of_a_targets_measures_is_offered_none_of_it() {
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "pack", &[("6/1/1", Some((9000, 100, 60))), ("6/1/2", Some((500, 50_000, 60)))]);
        assert!(granted(&w, &every_ask("m1", "pack", 4096, 10_000)).is_empty());
        assert_eq!(granted(&w, &every_ask("m1", "pack", 10_000, 10_000)), ["6/1/1"], "one with the memory");
        assert_eq!(granted(&w, &every_ask("m2", "pack", 10_000, 60_000)), ["6/1/2"], "one with the disk");
        // Each fits, two together don't: the run ends at the disk.
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "terrain-lo", &[("3/1/1", Some((500, 6000, 60))), ("3/1/2", Some((500, 6000, 60)))]);
        assert_eq!(granted(&w, &every_ask("m1", "terrain-lo", 4096, 10_000)), ["3/1/1"]);
        // A halo step's (`lo`, task #381): one cache, so both within the room.
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "lo", &[("3/1/1", Some((500, 6000, 60))), ("3/1/2", Some((500, 6000, 60)))]);
        assert_eq!(granted(&w, &every_ask("m1", "lo", 4096, 10_000)), ["3/1/1", "3/1/2"]);
    }

    /// A cold start (a step none of whose targets has run) goes, alone in its job, to a worker its
    /// provisional need fits (task #499: the step's declared memory times 3/2), one job of the step
    /// in the pool at a time; once one has run (measured), the hold lifts: the others are offered by
    /// its measures, batched.
    #[test]
    fn every_step_a_cold_start_goes_by_its_provisional_need_one_at_a_time() {
        let (_d, c, m1, _clock) = every((1000, 1000));
        let m2 = client::Client::at(m1.urls(), c.contact.token.clone(), "m2");
        measured_offer(&c, "lo", &[("3/1/1", None), ("3/1/2", None), ("3/1/3", None)]);
        let g = m2.ask(&every_ask("m2", "lo", 8192, 100_000)).unwrap().unwrap();
        assert!(
            matches!(&g.work, Granted::Job { targets, .. } if targets.len() == 1 && targets[0].0 == "3/1/1"),
            "one target, the first"
        );
        // While a job of the step is under way (a member's, or the lead's own: its lease), no other
        // cold start of it.
        assert!(granted(&m1, &every_ask("m1", "lo", 16_000, 100_000)).is_empty(), "one under way");
        m2.give_back(g.lease, "the test").unwrap();
        let own = c.hold("lo", &[("3/1/3".into(), "k 3/1/3".into())]).unwrap();
        assert!(granted(&m1, &every_ask("m1", "lo", 16_000, 100_000)).is_empty(), "the lead's own under way");
        c.finish(own, &[]);
        let g = m1.ask(&every_ask("m1", "lo", 16_000, 100_000)).unwrap().unwrap();
        assert!(matches!(&g.work, Granted::Job { targets, .. } if targets.len() == 1), "to the next asker");
        // Measured: the hold lifts, the others offered by its measures, batched, beside the first.
        c.add_costs(&[(
            cost_key("lo", "3/1/1"),
            Cost { peak_mb: 500, secs: 60, worker: None, v: cost_version("lo"), ..Default::default() },
        )]);
        assert_eq!(granted(&m2, &every_ask("m2", "lo", 4096, 100_000)), ["3/1/2", "3/1/3"]);
    }
    /// `n` targets of `step` measured (2 GB, 100 MB of disk, ten minutes: a job each), their runs'
    /// threads said when `threads` is.
    fn packable(c: &Coordinator, step: &str, n: usize, threads: Option<u64>) {
        let ts: Vec<String> = (1..=n).map(|i| format!("6/1/{i}")).collect();
        for t in &ts {
            let sizes = threads.map(|t| [("threads".to_string(), t)].into()).unwrap_or_default();
            let cost =
                Cost { peak_mb: 2000, secs: 600, worker: None, v: cost_version(step), sizes, ..Default::default() };
            c.add_costs_by(&[(cost_key(step, t), cost)], "m1");
            c.add_disks(&[(cost_key(step, t), 100)]);
        }
        c.offer(
            "p",
            vec![Offer {
                step: step.into(),
                targets: ts.iter().map(|t| (t.clone(), format!("k {t}"), 0)).collect(),
                job: None,
                args: Vec::new(),
            }],
        );
    }

    fn all_granted(w: &client::Client, a: &Ask) -> Vec<Vec<String>> {
        let Some(mut g) = w.ask(a).unwrap() else { return Vec::new() };
        let more = std::mem::take(&mut g.more);
        std::iter::once(g)
            .chain(more)
            .map(|g| match g.work {
                Granted::Job { targets, .. } => targets.into_iter().map(|t| t.0).collect(),
                Granted::Task { .. } => Vec::new(),
            })
            .collect()
    }

    /// Task #1178: a job's "lease" event keeps the NAS weight it was granted under (in the file, as
    /// its job's page reads it): a slope-hi target measured at 50 MB/s of a 100 MB/s NAS, half;
    /// with the NAS budget off, none.
    #[test]
    fn a_lease_event_keeps_the_nas_weight_its_job_was_granted_under() {
        let granted = |c: &Coordinator| {
            let history = c.history();
            let lease = history.iter().rev().find(|e| e.kind == "lease").unwrap();
            let file = c.shared.lock().unwrap().history.dir().map(Path::to_path_buf).unwrap();
            history::data_in_file(&file, lease.seq).unwrap()
        };
        let a = Ask { want: 1, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        let (_d, c, w, _clock) = every((0, 0));
        c.set_nas(Some(jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, ..Default::default() }));
        heavy_slope(&c);
        assert!(w.ask(&a).unwrap().is_some());
        let data = granted(&c);
        assert_eq!((data["nas_w"].as_u64(), data["nas_measured"].as_bool()), (Some(500), Some(true)), "{data}");
        let (_d, c, w, _clock) = every((0, 0));
        heavy_slope(&c);
        assert!(w.ask(&a).unwrap().is_some());
        let data = granted(&c);
        assert!(data.get("nas_w").is_none() && data.get("nas_measured").is_none(), "{data}");
    }

    /// The NAS budget (jobrt::budget::nas): with packing, an ask is granted only the jobs whose NAS
    /// weights fit what every job leased in the pool leaves (the lead's own held ones among them);
    /// the rest wait until one ends. Off, as before. A fetching step's jobs only under the
    /// downloads' cap.
    #[test]
    fn the_nas_budget_holds_the_pools_jobs_to_the_nas() {
        // (Each target 50 MB/s of a 100 MB/s NAS: 500 thousandths.)
        let heavy = |c: &Coordinator, step: &str| {
            packable(c, step, 6, Some(1));
            for i in 1..=6 {
                let sizes = [
                    ("threads".to_string(), 1),
                    ("bytes".to_string(), 18_000_000_000),
                    ("wrote".to_string(), 6_000_000_000),
                    ("read_back".to_string(), 6_000_000_000),
                ];
                let cost = Cost {
                    peak_mb: 2000,
                    secs: 600,
                    worker: None,
                    v: cost_version(step),
                    sizes: sizes.into(),
                    ..Default::default()
                };
                c.add_costs_by(&[(cost_key(step, &format!("6/1/{i}")), cost)], "m1");
            }
        };
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        let a = Ask { want: 6, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        let (_d, c, w, _clock) = every((0, 0));
        heavy(&c, "slope-hi");
        assert_eq!(all_granted(&w, &a).len(), 6, "off: by its room and cores alone (its measured 1 each)");
        let (_d, c, w, _clock) = every((0, 0));
        c.set_nas(Some(limits));
        heavy(&c, "slope-hi");
        assert_eq!(all_granted(&w, &a), [["6/1/1"], ["6/1/2"]], "on: two halves of the NAS");
        assert!(all_granted(&w, &a).is_empty(), "the NAS full: queued");
        // (Its refusal says the NAS budget, not the room alone: task #931.)
        let why = c.refusals().remove("m1").unwrap_or_default();
        assert!(why.starts_with("the NAS budget: 4 targets it would take wait"), "{why}");
        let (_d, c, w, _clock) = every((0, 0));
        c.set_nas(Some(limits));
        heavy(&c, "slope-hi");
        assert!(c.hold("slope-hi", &[("6/1/6".into(), "k 6/1/6".into())]).is_some());
        assert_eq!(all_granted(&w, &a).len(), 1, "the lead's own job counts");
        // Downloads: a fetching step's jobs under the cap (the lead's own: no fetching step is
        // offered to every member).
        let (_d, c, _w, _clock) = every((0, 0));
        c.set_nas(Some(jobrt::budget::nas::Limits { downloads: Some(1), ..limits }));
        packable(&c, "rail-feeds", 1, Some(1));
        packable(&c, "bld-fetch", 1, Some(1));
        let own = |step: &str| Offer {
            step: step.into(),
            targets: vec![("6/1/1".into(), "k 6/1/1".into(), 0)],
            job: Some(format!("{step} 6/1/1")),
            args: Vec::new(),
        };
        c.offer("p", vec![own("rail-feeds"), own("bld-fetch")]);
        let a = Ask {
            want: 3,
            can: vec!["rail-feeds".into(), "bld-fetch".into()],
            ..every_ask("m4", "rail-feeds", 64_000, 100_000)
        };
        let g = c.ask_own(&a, &BTreeSet::new(), 0).unwrap();
        assert!(g.more.is_empty(), "one download at a time");
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none());
    }

    /// Task #1417: the pool's NAS-heavy jobs are paced by the NAS's answers. A coordinator starting
    /// holds the window at a step, a job beside nothing going all the same; while the NAS has room
    /// (the disks quiet, the answers not rising with what the jobs move) and a job waits, it
    /// doubles a minute until that job fits, once the job out shows in the answers; once the
    /// answers pass the knee rising with what the jobs move (task #1506: m1's, as its beats carry
    /// them, the lead's answers counting) it drops to half what's in use, holding back what fit
    /// before, and the lead's waiting line says why; calm again, it grows a step a minute.
    #[test]
    fn the_pools_nas_jobs_are_paced_by_the_nas_answers() {
        let (_d, c, w, clock) = every((0, 0));
        heavy_slope(&c);
        c.set_nas(Some(jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, ..Default::default() }));
        // (A reading: the lead's answers `ms`, m1's a little slower (its link's), m1's `jobs`
        // moving half the NAS each.)
        let read = |ms: f64, jobs: f64| {
            clock.advance(Duration::from_secs(jobrt::budget::nas::READ_EVERY_S));
            let mut s = c.shared.lock().unwrap();
            let at = s.wall_s();
            // (Each Mac's answers as its beat carries them: m1 holds the jobs, and with none fresh
            // from it the window wouldn't grow. Its last ask long past `CAP_FRESH_S`, as a Mac too
            // busy to ask: its beat's answers count all the same.)
            let asked = at.saturating_sub(10 * CAP_FRESH_S);
            let cap =
                Capacity { at: asked, nas_ms: Some(ms), nas_floor_ms: Some(5.0), nas_at: at, ..Default::default() };
            s.own_cap = Some(cap.clone());
            let half_mb = 50e6 / (1u64 << 20) as f64;
            let traffic = [jobs * half_mb, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            if let Some(w) = s.workers.get_mut("m1") {
                w.cap = Some(Capacity { nas_ms: Some(ms + 0.5), nas_traffic: Some(traffic), ..cap });
            }
            s.pace_nas("m4", Some(&[2.0]), 85, &jobrt::budget::nas::Tuning::default());
            assert_eq!(s.nas.map(|l| l.window), s.nas_own.map(|l| l.window));
            s.nas_own.unwrap().window
        };
        let a = Ask { want: 1, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        assert_eq!(read(5.0, 0.0), jobrt::budget::nas::STEP);
        let g1 = w.ask(&a).unwrap().expect("a half of the NAS beside nothing");
        let mut readings = 0;
        loop {
            assert!(w.ask(&a).unwrap().is_none(), "the window under two halves: the second waits");
            assert!(w.beat(g1.lease, None).unwrap());
            readings += 1;
            if read(5.0, 1.0) >= 1000 {
                break;
            }
        }
        // (Held a span for the job's answers to show and a growth cadence for them to be read, 9
        // readings; then 50 to 1000 doubling a minute, 25 or 26.)
        assert!(
            (33..=36).contains(&readings),
            "doubling a minute from a step, once the job out is judged in the answers: {readings} readings"
        );
        let g2 = w.ask(&a).unwrap().expect("two halves now");
        // (The NAS answering four times its best as what m1 moves rose a job: half what's in use,
        // once five in six of a growth cadence's readings, against those a job lighter, show it.)
        let mut cut = Vec::new();
        for _ in 0..7 {
            assert!(w.beat(g1.lease, None).unwrap() && w.beat(g2.lease, None).unwrap());
            cut.push(read(20.0, 2.0));
        }
        assert_eq!(cut, [1000, 1000, 1000, 1000, 1000, 500, 500]);
        assert!(!c.shared.lock().unwrap().nas_own.unwrap().alone, "past the knee: no job beside nothing a while");
        let why = c.nas_paced().unwrap();
        assert!(
            why.starts_with("NAS work paced to 50 % of the NAS, 100 % in use (the NAS answering m4 in 20 ms"),
            "{why}"
        );
        c.finish(g1.lease, &[]);
        assert!(w.ask(&a).unwrap().is_none(), "a half beside a half: past the cut window");
        let mut win = 0;
        for _ in 0..8 {
            assert!(w.beat(g2.lease, None).unwrap());
            assert!(w.ask(&a).unwrap().is_none());
            win = read(5.0, 1.0);
        }
        // (Cut to 500, the answers at their best again: a step a minute over the 80 s read, at
        // most, rounded up.)
        let most = 500 + (jobrt::budget::nas::STEP * 80).div_ceil(60);
        assert!((501..=most).contains(&win), "calm again: a step a minute at most: {win}");
    }

    /// Task #939: a job of several targets is weighed by what they move over their times together,
    /// as it runs them one after another, not by its heaviest: slope-deep's targets of a second
    /// (each a 200 MB copy, at twice the NAS's rate) between targets of two minutes at a tenth of it
    /// made every job of it weigh the whole NAS, and one ran at a time in the pool. A target joins a
    /// batch only while the job it makes fits.
    #[test]
    fn a_job_of_several_targets_is_weighed_by_its_moves_over_their_times() {
        let (_d, c, m1, _clock) = every((0, 0));
        let m2 = client::Client::at(m1.urls(), c.contact.token.clone(), "m2");
        c.set_nas(Some(jobrt::budget::nas::Limits {
            bytes_s: 100e6,
            creates_s: 40.0,
            downloads: None,
            ..Default::default()
        }));
        // (Measured on m1: the even targets 120 s reading 1.2 GB, 10 MB/s, 100 thousandths; the odd
        // ones a second reading 200 MB, 200 MB/s, the whole.)
        let ts: Vec<String> = (0..26).map(|i| format!("10/0/{i}")).collect();
        for (i, t) in ts.iter().enumerate() {
            let (secs, bytes) = if i % 2 == 0 { (120, 1_200_000_000) } else { (1, 200_000_000) };
            let sizes = [("threads".to_string(), 1), ("bytes".to_string(), bytes)].into();
            let cost =
                Cost { peak_mb: 2000, secs, worker: None, v: cost_version("slope-deep"), sizes, ..Default::default() };
            c.add_costs_by(&[(cost_key("slope-deep", t), cost)], "m1");
            c.add_disks(&[(cost_key("slope-deep", t), 100)]);
        }
        c.offer(
            "p",
            vec![Offer {
                step: "slope-deep".into(),
                targets: ts.iter().map(|t| (t.clone(), format!("k {t}"), 0)).collect(),
                job: None,
                args: Vec::new(),
            }],
        );
        let ask = |w: &str| every_ask(w, "slope-deep", 64_000, 100_000);
        // (Within a quarter of an hour: seven of 120 s and seven of 1 s, 847 s.)
        assert_eq!(granted(&m1, &ask("m1")), ts[..14]);
        // (9.8 GB over 847 s: 11.6 MB/s, 116 thousandths, where its heaviest weighs the whole.)
        assert_eq!(c.nas_step_weights().get("slope-deep"), Some(&116));
        // m2's job goes beside it (weighed by its heaviest, it waited for m1's to end): as many as
        // fit its quarter of an hour, m1's runs counted twice their time on another Mac.
        assert_eq!(granted(&m2, &ask("m2")), ts[14..20]);
    }

    /// Task #927: slope-deep's runs and their sources (terrain-deep's same tiles, each `src` s on the
    /// lead): `ran` (worker, tiles, s each), the tiles not run offered (`offer`), every source tile
    /// measured. The scheduler and a fresh offer of `offer` in plan order.
    fn sized_offer(
        src: &[(std::ops::Range<u32>, u64)],
        ran: &[(&str, std::ops::Range<u32>, u64)],
        offer: std::ops::Range<u32>,
    ) -> (tempfile::TempDir, Coordinator, Offer) {
        let (d, c, _w, _clock) = every((0, 0));
        let cost = |step: &str, secs: u64| Cost {
            peak_mb: 2000,
            secs,
            v: cost_version(step),
            sizes: [("threads".to_string(), 1)].into(),
            ..Default::default()
        };
        let t = |i: u32| format!("10/0/{i}");
        for (r, secs) in src {
            c.add_costs_by(
                &r.clone().map(|i| (cost_key("terrain-deep", &t(i)), cost("terrain-deep", *secs))).collect::<Vec<_>>(),
                "m4",
            );
        }
        for (w, r, secs) in ran {
            c.add_costs_by(
                &r.clone().map(|i| (cost_key("slope-deep", &t(i)), cost("slope-deep", *secs))).collect::<Vec<_>>(),
                w,
            );
        }
        let o = Offer {
            step: "slope-deep".into(),
            targets: offer.map(|i| (t(i), format!("k {i}"), 0)).collect(),
            job: None,
            args: Vec::new(),
        };
        c.offer("p", vec![o.clone()]);
        (d, c, o)
    }

    /// Task #927, #1416: a batch is sized by its Mac's speed: m1 at three times m2's time (their
    /// speeds, crate::paces) took 60 s a target of slope-deep where m2 took 20, on targets whose
    /// terrain-deep took alike, so a target neither ran is 60 s on m1 and 20 on m2: a quarter hour
    /// is 15 of them on m1, 45 on m2. Its jobs' start counts too.
    #[test]
    fn a_slow_mac_gets_smaller_batches() {
        let (_d, c, o) = sized_offer(&[(0..200, 100)], &[("m1", 0..20, 60), ("m2 #2", 20..40, 20)], 40..200);
        let paces =
            crate::paces::Paces { lead: "m2".into(), macs: [("m1".to_string(), 3.0)].into(), ..Default::default() };
        c.shared.lock().unwrap().sched.set_paces(paces);
        let n = |w: &str| {
            let s = c.shared.lock().unwrap();
            s.pick_every(&o, &every_ask(w, "slope-deep", 64_000, 1_000_000), s.now()).len()
        };
        assert_eq!((n("m1"), n("m2")), (15, 45));
        let s = c.shared.lock().unwrap();
        let ts: Vec<&str> = o.targets.iter().take(15).map(|t| t.0.as_str()).collect();
        assert_eq!(s.batch_secs("slope-deep", ts.iter().copied(), "m1", 0), Some((900, true)), "at m1's speed");
        drop(s);
        // (Its jobs taking 60 s past their targets' runs: a target fewer.)
        let mut s = c.shared.lock().unwrap();
        let mut p = s.paces.clone();
        p.starts.insert("m1".into(), [("slope-deep".to_string(), 60.0)].into());
        s.set_paces(p);
        let now = s.now();
        assert_eq!(s.pick_every(&o, &every_ask("m1", "slope-deep", 64_000, 1_000_000), now).len(), 14);
    }

    /// Task #927: a target expected to be full counts more than one expected empty: what its
    /// terrain-deep took says which (its source's size, crate::needs::SOURCE: the step's runs of
    /// about its size). m1 took 90 s on the targets whose terrain-deep took 100 s and 1 s on those
    /// whose took 1: of the ones it hasn't run, a quarter hour is 10 full ones, or every empty one
    /// offered.
    #[test]
    fn full_targets_count_more_than_empty_ones() {
        let (_d, c, o) = sized_offer(
            &[(0..20, 100), (20..40, 1), (40..60, 100), (60..100, 1)],
            &[("m1", 0..20, 90), ("m1", 20..40, 1)],
            40..100,
        );
        let s = c.shared.lock().unwrap();
        let now = s.now();
        let a = every_ask("m1", "slope-deep", 64_000, 1_000_000);
        let full = Offer { targets: o.targets[..20].to_vec(), ..o.clone() };
        let empty = Offer { targets: o.targets[20..].to_vec(), ..o.clone() };
        assert_eq!(s.pick_every(&full, &a, now).len(), 10);
        assert_eq!(s.pick_every(&empty, &a, now).len(), 40);
        // (A target of no source run, what it holds not known: by the mean of its step's runs a
        // target, 45.5 s, not their low percentile, an empty one's second: 19 in a quarter hour.)
        let none =
            Offer { targets: (200..240).map(|i| (format!("10/0/{i}"), String::new(), 0)).collect(), ..o.clone() };
        assert_eq!(s.pick_every(&none, &a, now).len(), 19);
    }

    /// Task #927: a Mac with no runs of the step is sized as before, and says so: a target's own
    /// run on another Mac counts twice its time, one not run its step's model at the Mac's pace.
    #[test]
    fn a_mac_with_no_runs_of_the_step_is_sized_as_before() {
        let (_d, c, o) = sized_offer(&[(0..100, 100)], &[("m1", 0..30, 60)], 0..100);
        let s = c.shared.lock().unwrap();
        let now = s.now();
        let a = every_ask("m3", "slope-deep", 64_000, 1_000_000);
        // (m1's runs, 60 s each, twice on m3: 7 in a quarter hour.)
        assert_eq!(s.pick_every(&o, &a, now).len(), 7);
        let ts: Vec<&str> = o.targets.iter().take(7).map(|t| t.0.as_str()).collect();
        assert_eq!(s.batch_secs("slope-deep", ts.iter().copied(), "m3", 0), Some((840, false)), "said: not its own");
        // (The ones not run: the step's mean, 60 s: 15.)
        let rest = Offer { targets: o.targets[30..].to_vec(), ..o.clone() };
        assert_eq!(s.pick_every(&rest, &a, now).len(), 15);
        // (m1 itself: by its runs, said so; the batch length as the pool sets it.)
        assert_eq!(s.batch_secs("slope-deep", ts.iter().copied(), "m1", 0), Some((420, true)));
        drop(s);
        c.shared.lock().unwrap().sched.batch_s = 1800;
        let s = c.shared.lock().unwrap();
        assert_eq!(s.pick_every(&o, &a, now).len(), 15, "half an hour");
    }

    /// Task #925: a member's job weighed at the whole NAS by its targets' runs (their reads fast
    /// where they ran) runs on a Mac that reads slowly. Until it has run the time its targets
    /// predict, it's weighed by them, and no job that reads the NAS goes beside it; past that time,
    /// by what its beats say it has moved since it was granted, and the pool's other jobs go beside
    /// it. A beat that says nothing it moved (an older agent's) leaves it weighed by its targets.
    #[test]
    fn a_job_past_its_predicted_time_is_weighed_by_what_it_moved() {
        let (_d, c, m1, clock) = every((0, 0));
        let m2 = client::Client::at(m1.urls(), c.contact.token.clone(), "m2");
        c.set_nas(Some(jobrt::budget::nas::Limits {
            bytes_s: 100e6,
            creates_s: 40.0,
            downloads: None,
            ..Default::default()
        }));
        // (Ten minutes each on m1: slope-hi's target 200 MB/s of a 100 MB/s NAS, the whole;
        // terrain-hi's 30 MB/s, 300 thousandths.)
        let cost = |step: &str, bytes: u64| Cost {
            peak_mb: 2000,
            secs: 600,
            worker: None,
            v: cost_version(step),
            sizes: [("threads".to_string(), 1), ("bytes".to_string(), bytes)].into(),
            ..Default::default()
        };
        for (step, t, bytes) in [("slope-hi", "6/1/1", 120_000_000_000), ("terrain-hi", "6/2/1", 18_000_000_000)] {
            c.add_costs_by(&[(cost_key(step, t), cost(step, bytes))], "m1");
            c.add_disks(&[(cost_key(step, t), 100)]);
        }
        let offer = |step: &str, t: &str| Offer {
            step: step.into(),
            targets: vec![(t.into(), format!("k {t}"), 0)],
            job: None,
            args: Vec::new(),
        };
        c.offer("p", vec![offer("slope-hi", "6/1/1"), offer("terrain-hi", "6/2/1")]);
        let heavy = every_ask("m1", "slope-hi", 64_000, 100_000);
        let g = m1.ask(&heavy).unwrap().unwrap();
        assert!(matches!(&g.work, Granted::Job { targets, .. } if targets[0].0 == "6/1/1"));
        let light = every_ask("m2", "terrain-hi", 64_000, 100_000);
        assert!(granted(&m2, &light).is_empty(), "beside a job weighing the whole: waits");
        // (m1's job reads at 1 MB/s, its beats say.)
        let moved = |secs: u64| crate::agent::jobs::Live {
            nas_read: Some(secs << 20),
            nas_wrote: Some(0),
            nas_creates: Some(0),
            nas_listed: Some(0),
            nas_stats: Some(0),
            nas_deletes: Some(0),
            ..Default::default()
        };
        for minute in 1..=11u64 {
            clock.advance(Duration::from_secs(60));
            // (The last beat says no live view: the one before it stands.)
            let said = (minute != 11).then(|| moved(minute * 60));
            assert!(m1.beat_told(g.lease, None, said, None).unwrap().0);
            let got = granted(&m2, &light);
            if minute * 60 <= 600 {
                assert!(got.is_empty(), "within its predicted time ({minute} min): weighed by its targets");
            } else {
                assert_eq!(got, ["6/2/1"], "past it: weighed by what it moved");
            }
        }
    }

    /// Task #991: a job's beats count what it moved since it began, and a lease may be far younger
    /// than its job: one taken up at a lead's restart, or held again at an agent's take-over. Its
    /// mean rate is what it moved since its lease's first beat over the time since, never all its
    /// job moved over the lease's time. The lead's records of 6 Nov 18:00: its own bld-fetch, 5h20m
    /// in at 5.4 MB/s (103 GB moved) when its agent was last restarted, the day's best probes for
    /// the NAS's rates. Before, 33 min after the take-over it weighed 667 of the NAS's 1000 and the
    /// lead's own terrain-hi (356) waited; now it weighs what it moves, 64, and terrain-hi goes.
    /// A busy NAS is still held: once the job moves 70 MB/s, its room is gone within two minutes.
    #[test]
    fn a_job_taken_over_is_weighed_by_what_it_moved_since_its_lease() {
        let (_d, c, _w, clock) = every((0, 0));
        c.set_nas(Some(jobrt::budget::nas::Limits {
            bytes_s: 84_473_317.0,
            creates_s: 47.9,
            listed_s: 79_844.7,
            stats_s: 289_083.5,
            deletes_s: 685.4,
            downloads: None,
            ..Default::default()
        }));
        // (terrain-hi's target: 30 MB/s for ten minutes, 356 thousandths.)
        let cost = Cost {
            peak_mb: 2000,
            secs: 600,
            worker: None,
            v: cost_version("terrain-hi"),
            sizes: [("threads".to_string(), 1), ("bytes".to_string(), 18_000_000_000)].into(),
            ..Default::default()
        };
        c.add_costs_by(&[(cost_key("terrain-hi", "6/2/1"), cost)], "m4");
        c.add_disks(&[(cost_key("terrain-hi", "6/2/1"), 100)]);
        // (bld-fetch run before, not measured the way it runs now: a cold job sized, its NAS rate
        // not known.)
        ran_before(&c, "bld-fetch");
        let fetch = c.hold("bld-fetch", &[("bld-fetch".into(), "k".into())]).expect("taken over");
        let offer = Offer {
            step: "terrain-hi".into(),
            targets: vec![("6/2/1".into(), "k 6/2/1".into(), 0)],
            job: None,
            args: Vec::new(),
        };
        c.offer("p", vec![offer]);
        let a = every_ask("m4", "terrain-hi", 64_000, 100_000);
        let moved = |b: u64| crate::agent::jobs::Live {
            nas_read: Some(0),
            nas_wrote: Some(b),
            nas_creates: Some(0),
            nas_listed: Some(0),
            nas_stats: Some(0),
            nas_deletes: Some(0),
            ..Default::default()
        };
        // (A beat every 20 s for 33 min, 5.4 MB/s on from 103 GB.)
        let mut b: u64 = 103_000_000_000;
        for _ in 0..99 {
            clock.advance(Duration::from_secs(20));
            b += 108_000_000;
            assert!(c.renew_live(fetch, None, Some(moved(b))));
        }
        let share = c.nas_shares()["m4"];
        assert!((60..=70).contains(&share), "weighed by what it moves: {share}");
        let g = c.ask_own(&a, &BTreeSet::new(), 0).expect("terrain-hi beside it");
        assert!(matches!(&g.work, Granted::Job { targets, .. } if targets[0].0 == "6/2/1"));
        c.finish(g.lease, &[]);
        // (It moves 70 MB/s: its last minute's rate weighs 829, and terrain-hi waits.)
        for _ in 0..6 {
            clock.advance(Duration::from_secs(20));
            b += 1_400_000_000;
            assert!(c.renew_live(fetch, None, Some(moved(b))));
        }
        assert!(c.nas_shares()["m4"] > 800, "{:?}", c.nas_shares());
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "the NAS busy: waits");
    }

    /// A job heavier than the whole (its weight capped at the whole) goes while the lead's own jobs
    /// alone hold weight, not only with nothing leased: the lead's jobs never starve it. One more
    /// waits; a target held back past half an hour is said (`nas_waits`), and let go once granted.
    #[test]
    fn a_job_past_the_whole_goes_beside_the_leads_own_and_a_long_wait_is_said() {
        let (_d, c, w, clock) = every((0, 0));
        // (Each target 200 MB/s of a 100 MB/s NAS: weighs the whole, capped.)
        packable(&c, "slope-hi", 4, Some(1));
        for i in 1..=4 {
            let sizes = [("threads".to_string(), 1), ("bytes".to_string(), 120_000_000_000)];
            let cost = Cost {
                peak_mb: 2000,
                secs: 600,
                worker: None,
                v: cost_version("slope-hi"),
                sizes: sizes.into(),
                ..Default::default()
            };
            c.add_costs_by(&[(cost_key("slope-hi", &format!("6/1/{i}")), cost)], "m1");
        }
        c.set_nas(Some(jobrt::budget::nas::Limits {
            bytes_s: 100e6,
            creates_s: 40.0,
            downloads: None,
            ..Default::default()
        }));
        let own = c.hold("slope-hi", &[("6/1/4".into(), "k 6/1/4".into())]).expect("the lead's own: the whole");
        let a = Ask { want: 3, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        assert_eq!(all_granted(&w, &a), [["6/1/1"]], "beside the lead's own alone");
        assert!(all_granted(&w, &a).is_empty(), "beside a member's: waits");
        assert!(c.nas_waits().is_empty(), "not yet half an hour");
        for _ in 0..31 {
            clock.advance(Duration::from_secs(60));
            // (Every lease kept alive.)
            assert!(c.renew(own, None), "the lead's own kept");
            let ids: Vec<u64> = {
                let g = c.shared.lock().unwrap();
                let now = g.now();
                g.leases.all(now).iter().filter(|l| l.worker == "m1").map(|l| l.id).collect()
            };
            assert_eq!(ids.len(), 1);
            for id in ids {
                assert!(w.beat(id, None).unwrap());
            }
            assert!(all_granted(&w, &a).is_empty(), "still waiting");
        }
        let waits = c.nas_waits();
        assert!(waits.iter().any(|(s, t, m)| s == "slope-hi" && t == "6/1/2" && *m >= 30), "{waits:?}");
    }

    /// Task #499: a cold job of the lead's own (bld-fetch, run before but not measured the way it
    /// runs now) goes beside the lead's jobs when its provisional need (its runs of its earlier way
    /// times 3/2) fits the room left; one that doesn't, or a step never measured (the catalogue), isn't
    /// starved: the lead's asks get nothing more until it can go. A member with more room, asking
    /// for the step it may never be granted, isn't its asker.
    #[test]
    fn a_cold_job_of_the_leads_own_goes_by_its_provisional_need() {
        let provisional = OLDER_MB * 3 / 2;
        for (step, room, beside) in
            [("bld-fetch", 64_000, true), ("bld-fetch", 2000 + provisional - 1, false), ("catalog", 64_000, false)]
        {
            let (_d, c, w, _clock) = every((0, 0));
            packable(&c, "slope-hi", 4, Some(1));
            ran_before(&c, "bld-fetch");
            let mut offers = c.shared.lock().unwrap().offers.clone();
            offers.insert(
                0,
                Offer {
                    step: step.into(),
                    targets: vec![(step.into(), "k".into(), 0)],
                    job: Some(format!("{step} {step}")),
                    args: Vec::new(),
                },
            );
            c.offer("p", offers);
            // (A member with far more room asking for it: never granted it.)
            assert!(w
                .ask(&Ask { can: vec![step.into()], ..every_ask("m1", step, 1 << 20, 1 << 30) })
                .unwrap()
                .is_none());
            let a = Ask {
                want: 4,
                can: vec!["slope-hi".into(), step.into()],
                ..every_ask("m4", "slope-hi", room, 100_000)
            };
            let held = c.hold("slope-hi", &[("6/1/1".into(), "k 6/1/1".into())]).unwrap();
            let why = |c: &Coordinator| c.refusals().into_values().collect::<Vec<_>>().join("; ");
            let g = c.ask_own(&a, &BTreeSet::new(), 0);
            let job = format!("{step} {step}");
            if beside {
                let g = g.expect("beside the slope job");
                assert_eq!(g.job.as_deref(), Some(job.as_str()));
                assert!(!g.more.is_empty(), "more beside the cold start");
                continue;
            }
            assert!(g.is_none(), "drained for {step}");
            assert!(why(&c).contains(&format!("a cold job of {step} waits")), "{}", why(&c));
            c.finish(held, &[]);
            let g = c.ask_own(&a, &BTreeSet::new(), 0).unwrap();
            assert_eq!(g.job.as_deref(), Some(job.as_str()));
        }
    }

    /// Task #965: a big job early in the plan (terrain-deep, 4.4 GB) isn't starved on a member by
    /// small ones after it (bldtiles, 1 GB) filling each slot as one of its jobs ends: the room it
    /// waits for is held (nothing later granted, the refusal saying so) until it fits, then it
    /// goes. One that can never fit the member (its whole room 4 GB) holds nothing: the small
    /// jobs go on.
    #[test]
    fn a_big_early_job_is_not_starved_by_small_later_ones() {
        let offer = |step: &str, ts: &[String]| Offer {
            step: step.into(),
            targets: ts.iter().map(|t| (t.clone(), format!("k {t}"), 0)).collect(),
            job: None,
            args: Vec::new(),
        };
        let grants = |w: &client::Client, a: &Ask| -> Vec<(u64, String)> {
            let Some(mut g) = w.ask(a).unwrap() else { return Vec::new() };
            let more = std::mem::take(&mut g.more);
            std::iter::once(g)
                .chain(more)
                .filter_map(|g| match g.work {
                    Granted::Job { step, .. } => Some((g.lease, step)),
                    Granted::Task { .. } => None,
                })
                .collect()
        };
        for whole in [6000, 4000] {
            let (_d, c, w, _clock) = every((0, 0));
            let big: Vec<String> = (1..=2).map(|i| format!("10/1/{i}")).collect();
            let small: Vec<String> = (1..=20).map(|i| format!("6/2/{i}")).collect();
            for (step, ts, mb) in [("terrain-deep", &big, 4400), ("bldtiles", &small, 1000)] {
                for t in ts {
                    let sizes = [("threads".to_string(), 1)].into();
                    let cost = Cost {
                        peak_mb: mb,
                        secs: 600,
                        worker: None,
                        v: cost_version(step),
                        sizes,
                        ..Default::default()
                    };
                    c.add_costs_by(&[(cost_key(step, t), cost)], "m1");
                    c.add_disks(&[(cost_key(step, t), 100)]);
                }
            }
            let a = |want: usize| Ask {
                want,
                can: vec!["terrain-deep".into(), "bldtiles".into()],
                ..every_ask("m1", "bldtiles", whole, 100_000)
            };
            // The member full of small jobs (3 GB of its room), then the big one offered first.
            c.offer("p", vec![offer("bldtiles", &small)]);
            let mut held: Vec<u64> = grants(&w, &a(3)).into_iter().map(|g| g.0).collect();
            assert_eq!(held.len(), 3);
            c.offer("p", vec![offer("terrain-deep", &big), offer("bldtiles", &small)]);
            let why = |c: &Coordinator| c.refusals().get("m1").cloned().unwrap_or_default();
            if whole == 4000 {
                // (Never fits here: each slot goes to a small job as before.)
                for _ in 0..3 {
                    w.give_back(held.remove(0), "the test").unwrap();
                    let g = grants(&w, &a(1));
                    assert_eq!(g.iter().map(|g| g.1.as_str()).collect::<Vec<_>>(), ["bldtiles"], "{}", why(&c));
                    held.push(g[0].0);
                }
                continue;
            }
            // One job ends: 4 GB left, short of its 4.4: nothing else goes.
            w.give_back(held.remove(0), "the test").unwrap();
            assert!(grants(&w, &a(1)).is_empty(), "the slot held for terrain-deep");
            assert!(why(&c).contains("room held for a job of terrain-deep"), "{}", why(&c));
            // Another: 5 GB left, it goes.
            w.give_back(held.remove(0), "the test").unwrap();
            let g = grants(&w, &a(2));
            assert_eq!(g.iter().map(|g| g.1.as_str()).collect::<Vec<_>>(), ["terrain-deep"], "{}", why(&c));
        }
    }

    /// Task #973: room held for a big job (terrain-deep, 6 GB) on a member of 8 GB running one
    /// long job (slope-hi, 4 GB, 10 hours by its run) doesn't idle the member while that job runs:
    /// small jobs after it in the plan (bldtiles, 1 GB, minutes) go, round after round, beside it
    /// (2 GB left beside it once slope-hi ends) and, ending before slope-hi is expected to, in the
    /// rest. Once slope-hi ends the big job waits only for the small ones running, none granted
    /// meanwhile, and starts as soon as they free its room. With slope-hi past its measured time,
    /// only those that fit beside the big job go, and it starts the moment slope-hi ends.
    #[test]
    fn small_jobs_backfill_beside_a_held_big_job_which_still_starts_once_its_room_frees() {
        let offer = |step: &str, ts: &[String]| Offer {
            step: step.into(),
            targets: ts.iter().map(|t| (t.clone(), format!("k {t}"), 0)).collect(),
            job: None,
            args: Vec::new(),
        };
        let grants = |w: &client::Client, a: &Ask| -> Vec<(u64, String)> {
            let Some(mut g) = w.ask(a).unwrap() else { return Vec::new() };
            let more = std::mem::take(&mut g.more);
            std::iter::once(g)
                .chain(more)
                .filter_map(|g| match g.work {
                    Granted::Job { step, .. } => Some((g.lease, step)),
                    Granted::Task { .. } => None,
                })
                .collect()
        };
        let steps = |g: &[(u64, String)]| g.iter().map(|g| g.1.clone()).collect::<Vec<_>>();
        for overdue in [false, true] {
            let (_d, c, w, clock) = every((0, 0));
            let long = vec!["6/3/1".to_string()];
            let big: Vec<String> = (1..=2).map(|i| format!("6/1/{i}")).collect();
            let small: Vec<String> = (1..=400).map(|i| format!("6/2/{i}")).collect();
            let long_s = if overdue { 300 } else { 36_000 };
            for (step, ts, mb, secs) in
                [("slope-hi", &long, 4000, long_s), ("terrain-deep", &big, 6000, 600), ("bldtiles", &small, 1000, 60)]
            {
                for t in ts {
                    let sizes = [("threads".to_string(), 1)].into();
                    let cost =
                        Cost { peak_mb: mb, secs, worker: None, v: cost_version(step), sizes, ..Default::default() };
                    c.add_costs_by(&[(cost_key(step, t), cost)], "m1");
                    c.add_disks(&[(cost_key(step, t), 100)]);
                }
            }
            let a = |want: usize| Ask {
                want,
                can: vec!["slope-hi".into(), "terrain-deep".into(), "bldtiles".into()],
                ..every_ask("m1", "bldtiles", 8000, 100_000)
            };
            let why = |c: &Coordinator| c.refusals().get("m1").cloned().unwrap_or_default();
            c.offer("p", vec![offer("slope-hi", &long)]);
            let l = grants(&w, &a(1));
            assert_eq!(steps(&l), ["slope-hi"]);
            if overdue {
                clock.advance(Duration::from_secs(400));
                w.beat(l[0].0, None).unwrap();
            }
            c.offer("p", vec![offer("terrain-deep", &big), offer("bldtiles", &small)]);
            // 4 GB left of 8, short of terrain-deep' 6.
            if overdue {
                // (Past its time: none goes to end before it, only beside the big job.)
                assert_eq!(steps(&grants(&w, &a(8))), ["bldtiles"; 2], "{}", why(&c));
                assert!(why(&c).contains("room held for a job of terrain-deep"), "{}", why(&c));
                assert!(why(&c).contains("the job it waits for running past its measured time"), "{}", why(&c));
                w.give_back(l[0].0, "the test").unwrap();
                assert_eq!(steps(&grants(&w, &a(8)))[0], "terrain-deep", "{}", why(&c));
                continue;
            }
            // (Round after round while slope-hi runs: each as many as fit the room left.)
            for round in 0..3 {
                let g = grants(&w, &a(8));
                assert_eq!(steps(&g), ["bldtiles"; 4], "round {round}: {}", why(&c));
                for (lease, _) in g {
                    w.give_back(lease, "the test").unwrap();
                }
            }
            let mut smalls: Vec<u64> = grants(&w, &a(8)).into_iter().map(|g| g.0).collect();
            assert_eq!(smalls.len(), 4);
            // slope-hi ends: 4 GB left with the small ones running; nothing more goes until two end.
            w.give_back(l[0].0, "the test").unwrap();
            assert!(grants(&w, &a(8)).is_empty(), "{}", why(&c));
            assert!(why(&c).contains("room held for a job of terrain-deep"), "{}", why(&c));
            // (Waiting for the two small ones that free its room soonest.)
            assert!(why(&c).contains("the 2 jobs it waits for expected to end in "), "{}", why(&c));
            w.give_back(smalls.remove(0), "the test").unwrap();
            assert!(grants(&w, &a(8)).is_empty(), "{}", why(&c));
            w.give_back(smalls.remove(0), "the test").unwrap();
            assert_eq!(steps(&grants(&w, &a(8)))[0], "terrain-deep", "{}", why(&c));
        }
    }

    /// Task #1505 (the mini, 19 Nov: room held for the catalogue for over two hours behind the
    /// regions inputs check, not measured, its status saying "about 159 min left" by its
    /// progress, 5 to 8 of its 12 cores idle): a job the room held for a big job (terrain-deep, 6
    /// GB, on a member of 4 GB more than slope-hi's) waits for (slope-hi, about 4 GB) with no
    /// measured time left is timed by the time left its beats say by its progress, discounted by
    /// how such estimates ended (task #1505 review: its step's, else the pool's, at the needs
    /// model's low percentile), so small jobs (bldtiles, 1 GB, a minute) go, round after round, to
    /// end before it, never one that would end after it, and the hold says which end it took.
    /// With no estimate ended yet its progress gives no end. Not measured, past its measured time,
    /// or past its step's slower runs too, with no end by its progress, only those fitting beside
    /// the big job go; past its measured time but within its step's slower runs (a target never
    /// run itself), by those. Once it ends, the big job starts as soon as the small ones free its
    /// room. A record of the scheduler carries the lease's time left and the discounts, for the
    /// forecast's (code 10).
    #[test]
    fn a_held_big_job_times_a_job_it_waits_for_by_its_progress_past_its_measured_time() {
        let offer = |step: &str, ts: &[String]| Offer {
            step: step.into(),
            targets: ts.iter().map(|t| (t.clone(), format!("k {t}"), 0)).collect(),
            job: None,
            args: Vec::new(),
        };
        let grants = |w: &client::Client, a: &Ask| -> Vec<(u64, String)> {
            let Some(mut g) = w.ask(a).unwrap() else { return Vec::new() };
            let more = std::mem::take(&mut g.more);
            std::iter::once(g)
                .chain(more)
                .filter_map(|g| match g.work {
                    Granted::Job { step, .. } => Some((g.lease, step)),
                    Granted::Task { .. } => None,
                })
                .collect()
        };
        let steps = |g: &[(u64, String)]| g.iter().map(|g| g.1.clone()).collect::<Vec<_>>();
        let cost = |mb: u64, secs: u64| {
            let sizes = [("threads".to_string(), 1)].into();
            Cost { peak_mb: mb, secs, worker: None, v: 0, sizes, ..Default::default() }
        };
        let long = vec!["6/3/1".to_string()];
        // (How slope-hi's job is measured: not at all (its memory by its floor alone), by its own
        // run (300 s), or by its step's other targets' runs alone (eight of 100 s, two of 30,000).)
        for kind in ["unmeasured", "own run", "step's runs"] {
            let (_d, c, w, clock) = every((0, 0));
            let big: Vec<String> = (1..=2).map(|i| format!("6/1/{i}")).collect();
            let small: Vec<String> = (1..=400).map(|i| format!("6/2/{i}")).collect();
            for (step, ts, mb, secs) in [("terrain-deep", &big, 6000, 600), ("bldtiles", &small, 1000, 60)] {
                for t in ts {
                    c.add_costs_by(&[(cost_key(step, t), Cost { v: cost_version(step), ..cost(mb, secs) })], "m1");
                    c.add_disks(&[(cost_key(step, t), 100)]);
                }
            }
            let v = cost_version("slope-hi");
            match kind {
                "unmeasured" => {
                    c.add_floors(&[(cost_key("slope-hi", &long[0]), Floor { mb: 4000, alone: false, v })]);
                }
                "own run" => c.add_costs_by(&[(cost_key("slope-hi", &long[0]), Cost { v, ..cost(4000, 300) })], "m1"),
                _ => {
                    for i in 0..10 {
                        let k = cost_key("slope-hi", &format!("6/9/{i}"));
                        c.add_costs_by(&[(k, Cost { v, ..cost(4000, if i < 8 { 100 } else { 30_000 }) })], "m1");
                    }
                }
            }
            c.add_disks(&[(cost_key("slope-hi", &long[0]), 100)]);
            // (Its Mac's memory 4 GB past slope-hi's as measured: its step's model's has a margin.)
            let mem = 4000 + c.shared.lock().unwrap().sched.pack_need("slope-hi", &long).m.mem_mb;
            let a = |want: usize| Ask {
                want,
                can: vec!["slope-hi".into(), "terrain-deep".into(), "bldtiles".into()],
                ..every_ask("m1", "bldtiles", mem, 100_000)
            };
            let why = |c: &Coordinator| c.refusals().get("m1").cloned().unwrap_or_default();
            c.offer("p", vec![offer("slope-hi", &long)]);
            let l = grants(&w, &a(1));
            assert_eq!(steps(&l), ["slope-hi"], "{kind}");
            let lease = l[0].0;
            let (secs, slow) = {
                let s = &c.shared.lock().unwrap().sched;
                let ts = long.iter().map(String::as_str);
                (s.batch_secs("slope-hi", ts.clone(), "m1", 0).map(|s| s.0), s.batch_p90("slope-hi", ts, "m1"))
            };
            // (Past its measured time: within its step's slower runs where they're longer.)
            let past = match kind {
                "unmeasured" => {
                    assert_eq!(secs, None, "its time not measured");
                    0
                }
                "own run" => {
                    assert_eq!((secs, slow), (Some(300), Some(300)), "its own run's time, its slower runs' too");
                    400
                }
                _ => {
                    let (m, p) = (secs.unwrap(), slow.unwrap());
                    assert!(p > m + 3000, "its step's slower runs well past its measured time: {m} s, {p} s");
                    m + 1
                }
            };
            // (Beaten as the time passes, within its lease's time.)
            let mut ran = 0;
            while ran < past {
                let step = (past - ran).min(300);
                clock.advance(Duration::from_secs(step));
                ran += step;
                assert!(w.beat(lease, None).unwrap());
            }
            c.offer("p", vec![offer("terrain-deep", &big), offer("bldtiles", &small)]);
            let fill = |c: &Coordinator, w: &client::Client, n: usize, said: &str| {
                let g = grants(w, &a(8));
                assert_eq!(steps(&g), vec!["bldtiles"; n], "{kind}: {}", why(c));
                assert!(why(c).contains("room held for a job of terrain-deep"), "{kind}: {}", why(c));
                assert!(why(c).contains(said), "{kind}: {}", why(c));
                for (l, _) in g {
                    w.give_back(l, "the test").unwrap();
                }
            };
            // No progress said: 4 GB left, short of terrain-deep's 6; only the 2 beside it
            // once slope-hi ends go, but within its step's slower runs: ending before them, 4.
            match kind {
                "unmeasured" => {
                    fill(&c, &w, 2, "the job it waits for running with no measured time and no end by its progress")
                }
                "own run" => fill(
                    &c,
                    &w,
                    2,
                    "the job it waits for running past its measured time and its step's slower runs, and no end by its progress",
                ),
                _ => fill(&c, &w, 4, "past its measured time, by its step's slower runs"),
            }
            // Its progress says 10 hours left, but no estimate has ended yet to hold it to: as with
            // none said.
            let said = |left: u64| crate::agent::jobs::Live { left_s: Some(left), targets: 1, ..Default::default() };
            assert!(w.beat_told(lease, Some("1/10 tiles"), Some(said(36_000)), None).unwrap().0);
            let n = if kind == "step's runs" { 4 } else { 2 };
            let g = grants(&w, &a(8));
            assert_eq!(steps(&g), vec!["bldtiles"; n], "{kind}: {}", why(&c));
            for (l, _) in g {
                w.give_back(l, "the test").unwrap();
            }
            // Twenty estimates ended (its own step's, or another's, the pool's), the earliest at half
            // what was said: at the 5th percentile (the needs model's high one 95), 5 hours of the
            // 10 said. 4 go, round after round, to end before then.
            let (of, whose) =
                if kind == "unmeasured" { ("slope-hi", "its step's") } else { ("terrain-lo", "the pool's") };
            let mut left = vec![[1000, 500]];
            left.extend(std::iter::repeat_n([1000, 1000], 19));
            c.note(history::Event { step: Some(of.into()), ok: Some(true), left, ..history::Event::new("done") });
            for _ in 0..2 {
                let said = format!("expected to end in 300 min, the last of them by its progress, as {whose} estimates ended at their 5th percentile");
                fill(&c, &w, 4, &said);
            }
            // (A record of it as the forecast takes it: the time left and the discounts, kept
            // through a scheduler made from it.)
            {
                let s = c.shared.lock().unwrap();
                let clock = sched::Clock { now: s.now(), unix: s.wall_s() };
                let st = s.sched.state(clock);
                let again = sched::Sched::from_state(s.the_plan, &st, clock, TTL).state(clock);
                for st in [&st, &again] {
                    let l = st.leases.iter().find(|l| l.step == "slope-hi").unwrap();
                    assert_eq!(l.left_s, Some(36_000), "{kind}");
                    assert_eq!(st.lefts.get(""), Some(&0.5), "{kind}: the pool's");
                    assert_eq!(st.lefts.get(of), Some(&0.5), "{kind}: its step's");
                }
            }
            // Two minutes left by it, one by its discount: none that would end after it, only the 2
            // beside.
            assert!(w.beat_told(lease, Some("9/10 tiles"), Some(said(120)), None).unwrap().0);
            fill(&c, &w, 2, "expected to end in 1 min, by its progress");
            // Its time said passed, nothing said since: as with none said.
            clock.advance(Duration::from_secs(150));
            assert!(w.beat(lease, None).unwrap());
            let g = grants(&w, &a(8));
            assert_eq!(steps(&g), vec!["bldtiles"; n], "{kind}: {}", why(&c));
            // slope-hi ends: beside 2 small ones 6 GB is left and terrain-deep goes at once; beside
            // 4, nothing goes until two end.
            w.give_back(lease, "the test").unwrap();
            for (l, _) in &g[2..] {
                assert!(grants(&w, &a(8)).is_empty(), "{kind}: {}", why(&c));
                w.give_back(*l, "the test").unwrap();
            }
            assert_eq!(steps(&grants(&w, &a(8)))[0], "terrain-deep", "{kind}: {}", why(&c));
        }
    }

    /// Task #1505 review: a batch past its measured time is timed by one target running long, its
    /// slowest target's excess at its step's high percentile over its measured time, the rest as
    /// measured: not every target's high percentile summed (what a job admitted beside a hold is
    /// held to, `batch_p90`); for one target the two are the same.
    #[test]
    fn a_batch_past_its_time_is_timed_by_one_target_running_long() {
        let (_d, c, _w, _clock) = every((0, 0));
        let v = cost_version("slope-hi");
        for i in 0..10 {
            let cost =
                Cost { peak_mb: 1000, secs: if i < 8 { 100 } else { 30_000 }, worker: None, v, ..Default::default() };
            c.add_costs_by(&[(cost_key("slope-hi", &format!("6/9/{i}")), cost)], "m1");
        }
        let s = &c.shared.lock().unwrap().sched;
        let ts = ["6/3/1", "6/3/2", "6/3/3"];
        let measured = s.batch_secs("slope-hi", ts, "m1", 0).unwrap().0;
        let one = s.batch_secs("slope-hi", ["6/3/1"], "m1", 0).unwrap().0;
        let p90 = s.batch_p90("slope-hi", ["6/3/1"], "m1").unwrap();
        assert!(p90 > one, "a target's high percentile past its time: {one} s, {p90} s");
        assert_eq!(s.batch_slow("slope-hi", ["6/3/1"], "m1"), Some(p90), "one target: its high percentile");
        let excess =
            |t: &str| s.batch_p90("slope-hi", [t], "m1").unwrap() - s.batch_secs("slope-hi", [t], "m1", 0).unwrap().0;
        let most = ts.iter().map(|t| excess(t)).max().unwrap();
        assert_eq!(s.batch_slow("slope-hi", ts, "m1"), Some(measured + most));
        assert!(s.batch_slow("slope-hi", ts, "m1").unwrap() < s.batch_p90("slope-hi", ts, "m1").unwrap());
    }

    /// Task #973 review: the room held for a big job (terrain-deep, 5 GB) waits for the jobs that
    /// free it soonest, not the oldest: on a member of 8 GB running a long job (slope-hi, 3 GB, 10
    /// hours) and a short one since (bldtiles, 3 GB, 5 minutes), it waits for the short one alone,
    /// so small jobs of 50 minutes don't go to end before slope-hi in the room the short one frees,
    /// and the big job starts as soon as the short one ends.
    #[test]
    fn a_held_big_job_waits_for_the_jobs_ending_soonest_not_the_oldest() {
        let offer = |step: &str, ts: &[String]| Offer {
            step: step.into(),
            targets: ts.iter().map(|t| (t.clone(), format!("k {t}"), 0)).collect(),
            job: None,
            args: Vec::new(),
        };
        let grants = |w: &client::Client, a: &Ask| -> Vec<(u64, String)> {
            let Some(mut g) = w.ask(a).unwrap() else { return Vec::new() };
            let more = std::mem::take(&mut g.more);
            std::iter::once(g)
                .chain(more)
                .filter_map(|g| match g.work {
                    Granted::Job { step, .. } => Some((g.lease, step)),
                    Granted::Task { .. } => None,
                })
                .collect()
        };
        let steps = |g: &[(u64, String)]| g.iter().map(|g| g.1.clone()).collect::<Vec<_>>();
        let (_d, c, w, _clock) = every((0, 0));
        let long = vec!["6/3/1".to_string()];
        let short = vec!["6/4/1".to_string()];
        let big: Vec<String> = (1..=2).map(|i| format!("10/1/{i}")).collect();
        let small: Vec<String> = (1..=40).map(|i| format!("6/2/{i}")).collect();
        for (step, ts, mb, secs) in [
            ("slope-hi", &long, 3000, 36_000),
            ("bldtiles", &short, 3000, 300),
            ("terrain-deep", &big, 5000, 600),
            ("bldtiles", &small, 1000, 3000),
        ] {
            for t in ts {
                let sizes = [("threads".to_string(), 1)].into();
                let cost = Cost { peak_mb: mb, secs, worker: None, v: cost_version(step), sizes, ..Default::default() };
                c.add_costs_by(&[(cost_key(step, t), cost)], "m1");
                c.add_disks(&[(cost_key(step, t), 100)]);
            }
        }
        let a = |want: usize| Ask {
            want,
            can: vec!["slope-hi".into(), "terrain-deep".into(), "bldtiles".into()],
            ..every_ask("m1", "bldtiles", 8000, 100_000)
        };
        let why = |c: &Coordinator| c.refusals().get("m1").cloned().unwrap_or_default();
        c.offer("p", vec![offer("slope-hi", &long)]);
        assert_eq!(steps(&grants(&w, &a(1))), ["slope-hi"]);
        c.offer("p", vec![offer("bldtiles", &short)]);
        let s = grants(&w, &a(1));
        assert_eq!(steps(&s), ["bldtiles"]);
        c.offer("p", vec![offer("terrain-deep", &big), offer("bldtiles", &small)]);
        // 2 GB left of 8, short of terrain-deep's 5: the short job's 3 free it.
        assert!(grants(&w, &a(8)).is_empty(), "{}", why(&c));
        assert!(why(&c).contains("room held for a job of terrain-deep"), "{}", why(&c));
        assert!(why(&c).contains("the job it waits for expected to end in 5 min"), "{}", why(&c));
        w.give_back(s[0].0, "the test").unwrap();
        assert_eq!(steps(&grants(&w, &a(8)))[0], "terrain-deep", "{}", why(&c));
    }

    /// The jobs an ask is granted: lease, step and targets.
    fn job_grants(w: &client::Client, a: &Ask) -> Vec<(u64, String, Vec<String>)> {
        let Some(mut g) = w.ask(a).unwrap() else { return Vec::new() };
        let more = std::mem::take(&mut g.more);
        std::iter::once(g)
            .chain(more)
            .filter_map(|g| match g.work {
                Granted::Job { step, targets, .. } => Some((g.lease, step, targets.into_iter().map(|t| t.0).collect())),
                Granted::Task { .. } => None,
            })
            .collect()
    }

    /// Measured costs on m1 (a serial step's runs), by (step, target, peak MB, s), each with a disk.
    fn costs_on_m1(c: &Coordinator, cs: &[(&str, &str, u64, u64)]) {
        for &(step, t, mb, secs) in cs {
            let sizes = [("threads".to_string(), 1)].into();
            let cost = Cost { peak_mb: mb, secs, worker: None, v: cost_version(step), sizes, ..Default::default() };
            c.add_costs_by(&[(cost_key(step, t), cost)], "m1");
            c.add_disks(&[(cost_key(step, t), 100)]);
        }
    }

    /// An offer of `step`'s `targets`, each keyed "k <target>".
    fn offer_of(step: &str, targets: &[&str]) -> Offer {
        Offer {
            step: step.into(),
            targets: targets.iter().map(|t| (t.to_string(), format!("k {t}"), 0)).collect(),
            job: None,
            args: Vec::new(),
        }
    }

    /// Task #1479: placement on, the room held for a step is for the target its pick starts with in
    /// the Mac's whole room, the longest drawn to it, not its first in plan order (which placement
    /// takes last). A member of 8 GB running slope-hi (7 GB): none of terrain-deep's targets fits
    /// the 1 GB left; room is held for its 5 GB long pole, not for its first target (2 GB, a
    /// minute), and the long pole is what starts once slope-hi ends.
    #[test]
    fn the_room_held_for_a_step_is_for_the_target_its_pick_starts_with() {
        let (_d, c, w, _clock) = every((0, 0));
        c.set_placement(Some(placement(&[])));
        costs_on_m1(
            &c,
            &[
                ("slope-hi", "6/3/1", 7000, 36_000),
                ("terrain-deep", "10/1/1", 2000, 60),
                ("terrain-deep", "10/1/2", 5000, 3000),
                ("terrain-deep", "10/1/3", 2000, 600),
            ],
        );
        let a = |want: usize| Ask {
            want,
            can: vec!["slope-hi".into(), "terrain-deep".into()],
            ..every_ask("m1", "terrain-deep", 8000, 100_000)
        };
        let why = |c: &Coordinator| c.refusals().get("m1").cloned().unwrap_or_default();
        c.offer("p", vec![offer_of("slope-hi", &["6/3/1"])]);
        let s = job_grants(&w, &a(1));
        assert_eq!(s.len(), 1);
        c.offer("p", vec![offer_of("terrain-deep", &["10/1/1", "10/1/2", "10/1/3"])]);
        assert!(job_grants(&w, &a(8)).is_empty(), "{}", why(&c));
        assert!(why(&c).starts_with("room held for a job of terrain-deep 10/1/2 (4.9 GB of memory"), "{}", why(&c));
        w.give_back(s[0].0, "the test").unwrap();
        assert_eq!(job_grants(&w, &a(1))[0].2, ["10/1/2"], "{}", why(&c));
    }

    /// Task #1479: room held for a waiting job isn't let go when an offer before it in plan order
    /// takes the room the jobs it waited for freed: it waits for that job too, the later offers
    /// still held back, and starts once that ends. Room held for terrain-deep (7 GB) on a member of
    /// 8 GB waits for slope-hi (4 GB), holding back bldtiles (2 GB, too long to end first, too large
    /// to fit beside it); slope-hi ends as pack (4 GB) is offered before it: pack goes, bldtiles
    /// still waits; pack ends: terrain-deep goes.
    #[test]
    fn a_held_job_whose_room_an_earlier_offer_takes_still_starts() {
        let (_d, c, w, clock) = every((0, 0));
        costs_on_m1(
            &c,
            &[
                ("slope-hi", "6/3/1", 4000, 600),
                ("terrain-deep", "10/1/1", 7000, 600),
                ("bldtiles", "6/2/1", 2000, 3000),
                ("bldtiles", "6/2/2", 2000, 3000),
                ("pack", "6/1/1", 4000, 600),
            ],
        );
        let a = |want: usize| Ask {
            want,
            can: vec!["slope-hi".into(), "terrain-deep".into(), "bldtiles".into(), "pack".into()],
            ..every_ask("m1", "bldtiles", 8000, 100_000)
        };
        let why = |c: &Coordinator| c.refusals().get("m1").cloned().unwrap_or_default();
        let steps = |g: &[(u64, String, Vec<String>)]| g.iter().map(|g| g.1.clone()).collect::<Vec<_>>();
        let rest = || vec![offer_of("terrain-deep", &["10/1/1"]), offer_of("bldtiles", &["6/2/1", "6/2/2"])];
        c.offer("p", vec![offer_of("slope-hi", &["6/3/1"])]);
        let b = job_grants(&w, &a(1));
        assert_eq!(steps(&b), ["slope-hi"]);
        c.offer("p", rest());
        assert!(job_grants(&w, &a(8)).is_empty(), "{}", why(&c));
        assert!(why(&c).contains("room held for a job of terrain-deep 10/1/1"), "{}", why(&c));
        clock.advance(Duration::from_secs(600));
        w.give_back(b[0].0, "the test").unwrap();
        c.offer("p", [vec![offer_of("pack", &["6/1/1"])], rest()].concat());
        let p = job_grants(&w, &a(8));
        assert_eq!(steps(&p), ["pack"], "{}", why(&c));
        assert!(why(&c).contains("room held for a job of terrain-deep 10/1/1"), "{}", why(&c));
        // (pack done: offered no more.)
        w.give_back(p[0].0, "the test").unwrap();
        c.offer("p", rest());
        assert_eq!(steps(&job_grants(&w, &a(1))), ["terrain-deep"], "{}", why(&c));
    }

    /// Task #965: the lead's own measured job first in the plan (terrain-water, its floor 9 GB:
    /// every terrain-deep target waits on it) holds the lead's room against the offers after it
    /// (slope-hi): nothing more while its room is short, then it.
    #[test]
    fn a_measured_job_of_the_leads_own_holds_its_room() {
        let (_d, c, _w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 4, Some(1));
        c.add_floors(&[(
            cost_key("terrain-water", "terrain-water"),
            Floor { mb: 9000, alone: true, v: cost_version("terrain-water") },
        )]);
        let mut offers = c.shared.lock().unwrap().offers.clone();
        offers.insert(
            0,
            Offer {
                step: "terrain-water".into(),
                targets: vec![("terrain-water".into(), "k".into(), 0)],
                job: Some("terrain-water terrain-water".into()),
                args: Vec::new(),
            },
        );
        c.offer("p", offers);
        let a = Ask {
            want: 2,
            can: vec!["slope-hi".into(), "terrain-water".into()],
            ..every_ask("m4", "slope-hi", 12_000, 100_000)
        };
        let h1 = c.hold("slope-hi", &[("6/1/1".into(), "k 6/1/1".into())]).unwrap();
        let _h2 = c.hold("slope-hi", &[("6/1/2".into(), "k 6/1/2".into())]).unwrap();
        // 8 GB left of 12: short of its 9, and slope-hi's 2 GB jobs would fit.
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "the room held for terrain-water");
        let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
        assert!(why.contains("room held for a job of terrain-water"), "{why}");
        c.finish(h1, &[]);
        let g = c.ask_own(&a, &BTreeSet::new(), 0).expect("10 GB left: it goes");
        assert_eq!(g.job.as_deref(), Some("terrain-water terrain-water"));
    }

    /// Task #1477 (the mini, 18 Nov: 56 GB free, its 50 GB target and 6 GB of reservations
    /// leaving 0 GB for jobs, a job of 7.1 GB waiting while its caches held 485 GB, none freed for
    /// it): the lead's own ask refused for a job's disk alone says the disk that job needs
    /// (`Held::disk_mb`), which its agent frees its caches toward, kept through an answer that
    /// doesn't weigh the disk (its memory held back); past what its caches can free, past the
    /// whole memory of its Mac (freeing the disk wouldn't start it), or granted, none.
    #[test]
    fn a_job_held_for_its_disk_alone_says_the_disk_it_needs() {
        let (_d, c, _w, _clock) = every((0, 0));
        measured_offer(&c, "slope-hi", &[("6/1/1", Some((4000, 7_000, 60)))]);
        let cap = Capacity {
            at: unix_now(),
            cores: 8,
            cores_free: 8,
            free_mb: 56 << 10,
            target_mb: 50 << 10,
            reserved_mb: 6 << 10,
            ..Default::default()
        };
        let ask =
            |mem_mb: u64, disk_mb: u64| Ask { cap: Some(cap.clone()), ..every_ask("m4", "slope-hi", mem_mb, disk_mb) };
        assert!(c.ask_own(&ask(30_000, 0), &BTreeSet::new(), 0).is_none());
        let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
        assert!(why.contains("disk short by"), "{why}");
        let need = c.own_held_disk_mb().expect("held for its disk alone");
        assert!(need >= 7_000, "its measured disk at least: {need} MB");
        // Its memory held back (task #1477 third review: the mini under pressure): no answer that
        // weighs the disk, so the hold stands; one that weighs it decides again.
        let pressed = Capacity { mem_held_back: Some("memory pressure at warning".into()), ..cap.clone() };
        assert!(c.ask_own(&Ask { cap: Some(pressed.clone()), ..ask(0, 0) }, &BTreeSet::new(), 0).is_none());
        let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
        assert!(why.contains("memory"), "{why}");
        assert_eq!(c.own_held_disk_mb(), Some(need));
        // Kept only while that job waits: offered no more (or done, or leased), the next such
        // answer drops it (task #1477 fourth review).
        measured_offer(&c, "slope-hi", &[("6/1/2", Some((4000, 1_000, 60)))]);
        assert!(c.ask_own(&Ask { cap: Some(pressed.clone()), ..ask(0, 0) }, &BTreeSet::new(), 0).is_none());
        assert_eq!(c.own_held_disk_mb(), None);
        measured_offer(&c, "slope-hi", &[("6/1/1", Some((4000, 7_000, 60)))]);
        assert!(c.ask_own(&ask(30_000, 0), &BTreeSet::new(), 0).is_none());
        assert_eq!(c.own_held_disk_mb(), Some(need));
        // Within what its caches can free past its disk: named; past it, none freed for it, and
        // said.
        let counted = |mb: u64| Ask { cap: Some(Capacity { freeable_mb: Some(mb), ..cap.clone() }), ..ask(30_000, 0) };
        assert!(c.ask_own(&counted(need), &BTreeSet::new(), 0).is_none());
        assert_eq!(c.own_held_disk_mb(), Some(need));
        assert!(c.ask_own(&counted(need - 1), &BTreeSet::new(), 0).is_none());
        assert_eq!(c.own_held_disk_mb(), None);
        let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
        assert!(why.contains("none are freed for it"), "{why}");
        // Past the whole memory of its Mac too: it never fits there, none.
        assert!(c.ask_own(&ask(1_000, 0), &BTreeSet::new(), 0).is_none());
        assert_eq!(c.own_held_disk_mb(), None);
        // The disk it needs there: granted, none held.
        assert!(c.ask_own(&ask(30_000, need), &BTreeSet::new(), 0).is_some());
        assert_eq!(c.own_held_disk_mb(), None);
    }

    /// Task #1477 reviews: a member's ask answered with nothing, a job held back for its disk
    /// alone, names the disk it needs (a 202, `HELD_DISK`), and with a grant beside it (the 200's
    /// `HELD_DISK`); an older member's `ask` takes the 202 for nothing granted, as the 204 that
    /// holds none.
    #[test]
    fn a_members_answer_names_the_disk_a_job_held_for_it_needs() {
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "slope-hi", &[("6/1/1", Some((2000, 30_000, 60)))]);
        let (g, held) = w.ask_held(&every_ask("m1", "slope-hi", 64_000, 20_000)).unwrap();
        assert!(g.is_none() && held.disk_mb.is_some_and(|mb| mb >= 30_000), "{held:?}");
        assert!(w.ask(&every_ask("m1", "slope-hi", 64_000, 20_000)).unwrap().is_none());
        // Past the whole memory of its Mac too: nothing named.
        assert!(
            matches!(w.ask_held(&every_ask("m1", "slope-hi", 1_000, 20_000)).unwrap(), (None, h) if h == client::Held::default())
        );
        // Granted a job, another held back for its disk: the 200 names it too (task #1477 third
        // review: the member's hold ended at each grant, the lead's didn't).
        measured_offer(&c, "slope-hi", &[("6/2/1", Some((2000, 1_000, 60))), ("6/2/2", Some((2000, 30_000, 60)))]);
        let (g, held) = w.ask_held(&Ask { want: 2, ..every_ask("m1", "slope-hi", 64_000, 20_000) }).unwrap();
        assert!(g.is_some() && held.disk_mb.is_some_and(|mb| mb >= 30_000), "{g:?} {held:?}");
    }

    /// Task #1472: a member's ask offered no work at all is told so (a 202's `NOTHING_HERE`):
    /// nothing waits for its cores, and its agent may grow a job whose next thread pays. One whose
    /// work is held back (for its disk here) is not, nor one granted work.
    #[test]
    fn a_members_answer_says_when_no_work_is_offered_it() {
        let (_d, c, w, _clock) = every((0, 0));
        let (g, held) = w.ask_held(&every_ask("m1", "slope-hi", 64_000, 20_000)).unwrap();
        assert!(g.is_none() && held.nothing_here, "nothing offered: {held:?} ({:?})", c.refusals());
        measured_offer(&c, "slope-hi", &[("6/1/1", Some((2000, 30_000, 60)))]);
        let (g, held) = w.ask_held(&every_ask("m1", "slope-hi", 64_000, 20_000)).unwrap();
        assert!(g.is_none() && !held.nothing_here && held.disk_mb.is_some(), "work held back for its disk: {held:?}");
        measured_offer(&c, "slope-hi", &[("6/2/1", Some((2000, 1_000, 60)))]);
        let (g, held) = w.ask_held(&every_ask("m1", "slope-hi", 64_000, 20_000)).unwrap();
        assert!(g.is_some() && !held.nothing_here, "granted: {held:?}");
    }

    /// Task #1472 review: the lead's own ask offered no work at all says so (`own_offered_none`);
    /// one whose work is held back (for its disk here) doesn't.
    #[test]
    fn the_leads_own_ask_says_when_no_work_is_offered_it() {
        let (_d, c, _w, _clock) = every((0, 0));
        let cap = Capacity {
            at: unix_now(),
            cores: 8,
            cores_free: 8,
            free_mb: 56 << 10,
            target_mb: 50 << 10,
            reserved_mb: 6 << 10,
            ..Default::default()
        };
        let ask = Ask { cap: Some(cap), ..every_ask("m4", "slope-hi", 30_000, 0) };
        assert!(c.ask_own(&ask, &BTreeSet::new(), 0).is_none());
        assert!(c.own_offered_none(), "nothing offered: {:?}", c.refusals());
        measured_offer(&c, "slope-hi", &[("6/1/1", Some((4000, 7_000, 60)))]);
        assert!(c.ask_own(&ask, &BTreeSet::new(), 0).is_none());
        assert!(!c.own_offered_none(), "held for its disk: {:?}", c.refusals());
    }

    /// Task #1478: the hold a member's last answer named for its disk stands through an answer held
    /// back before the disk is weighed (its Mac below its memory floor: `Rule::decides_disk`), but
    /// not once its target is in backoff against that member, which nothing grants it meanwhile.
    #[test]
    fn a_kept_hold_ends_once_its_target_is_in_backoff_for_the_member() {
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "slope-hi", &[("6/1/1", Some((2000, 30_000, 60)))]);
        let (g, held) = w.ask_held(&every_ask("m1", "slope-hi", 64_000, 20_000)).unwrap();
        assert!(g.is_none() && held.disk_mb.is_some_and(|mb| mb >= 30_000), "{g:?} {held:?}");
        let pressed = Ask {
            cap: Some(Capacity {
                at: unix_now(),
                cores: 8,
                cores_free: 8,
                mem_held_back: Some("below its floor".into()),
                ..Default::default()
            }),
            ..every_ask("m1", "slope-hi", 64_000, 20_000)
        };
        let why = || c.refusals().into_values().collect::<Vec<_>>().join("; ");
        assert_eq!(w.ask_held(&pressed).unwrap().1, held, "kept through the memory's hold-back: {}", why());
        {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            s.failed.insert(("m1".into(), cost_key("slope-hi", "6/1/1")), (now, 1));
        }
        let (g, kept) = w.ask_held(&pressed).unwrap();
        assert!(g.is_none() && kept.disk_mb.is_none(), "in backoff here: {kept:?}");
        assert!(why().contains("memory"), "the memory's hold-back still: {}", why());
    }

    /// A job of the lead's own whose targets' floors the memory guard measured (an input check,
    /// which noted no cost, so says no cores: packed as the share) goes beside the lead's running
    /// jobs when it fits the room left; a floor past the room keeps it off.
    #[test]
    fn a_job_measured_by_its_floors_goes_beside() {
        let own = |unit: &str| Offer {
            step: "inputs".into(),
            targets: vec![(format!("inputs/{unit}"), "k".into(), 0)],
            job: Some(format!("inputs inputs/{unit}")),
            args: Vec::new(),
        };
        let v = cost_version("inputs");
        for (mb, alone, beside) in [(340, true, true), (90_000, true, false), (340, false, true)] {
            let (_d, c, _w, _clock) = every((0, 0));
            packable(&c, "slope-hi", 4, Some(1));
            c.add_floors(&[(cost_key("inputs", "inputs/sources"), Floor { mb, alone, v })]);
            let mut offers = c.shared.lock().unwrap().offers.clone();
            offers.insert(0, own("sources"));
            c.offer("p", offers);
            let a = Ask {
                want: 4,
                can: vec!["slope-hi".into(), "inputs".into()],
                ..every_ask("m4", "slope-hi", 64_000, 100_000)
            };
            let _held = c.hold("slope-hi", &[("6/1/1".into(), "k 6/1/1".into())]).unwrap();
            let g = c.ask_own(&a, &BTreeSet::new(), 0);
            let jobs: Vec<String> = g
                .iter()
                .flat_map(|g| std::iter::once(g.job.clone()).chain(g.more.iter().map(|m| m.job.clone())))
                .flatten()
                .collect();
            let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
            assert_eq!(jobs.iter().any(|j| j == "inputs inputs/sources"), beside, "{mb} MB {alone}: {jobs:?} {why}");
        }
    }

    /// Task #1582: a job of a step keeping to its granted threads (an input check, paced), short of
    /// memory on the threads it would start on, starts on fewer, its memory read there. The lead's
    /// regions check of 19 Nov: 4,590 MB on 1 thread, 0.7 cores busy, so the cost book starts it on
    /// 2 and books the second at its whole peak, 9,180 MB, past the 4.6 GB the lead had for a new
    /// job for hours. Granted on its 1 thread at its peak, each thread grown past it reserved at
    /// that peak; where the room fits 2, on 2.
    #[test]
    fn a_job_short_of_memory_on_its_start_threads_starts_on_fewer() {
        let ask = |mem_mb: u64| {
            let (_d, c, _w, _clock) = every((0, 0));
            regions_check(&c);
            assert_eq!(
                c.shared.lock().unwrap().sched.start_threads("inputs", ["inputs/regions"]),
                2,
                "its busy 0.7 and a thread more"
            );
            let a = Ask { can: vec!["inputs".into()], ..every_ask("m4", "inputs", mem_mb, 100_000) };
            let g = c.ask_own(&a, &BTreeSet::new(), 0);
            let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
            g.map(|g| (g.threads, g.peak_mb, g.thread_mb, g.thread_covers)).ok_or(why)
        };
        assert_eq!(ask(4_700), Ok((1, 4_590, 4_590, 1)), "on its 1 thread, at its measured peak");
        assert_eq!(ask(10_000), Ok((2, 9_180, 4_590, 2)), "room for 2: on 2");
        let why = ask(4_000).expect_err("past its room even on 1 thread");
        assert!(why.contains("needs 4.5 GB of memory"), "its least, on 1 thread: {why}");
    }

    /// The regions check of 19 Nov (`a_job_short_of_memory_on_its_start_threads_starts_on_fewer`):
    /// 4,590 MB on 1 thread, 0.7 cores busy; on the 2 it starts on, 1.7 cores counted. Offered as
    /// the lead's own job.
    fn regions_check(c: &Coordinator) {
        let sizes = [("threads".to_string(), 1), ("cpu_ms".to_string(), 4_389_031)].into();
        let v = cost_version("inputs");
        let cost = Cost { peak_mb: 4_590, secs: 6_199, worker: None, v, sizes, ..Default::default() };
        c.add_costs(&[(cost_key("inputs", "inputs/regions"), cost)]);
        let own = Offer {
            step: "inputs".into(),
            targets: vec![("inputs/regions".into(), "k".into(), 0)],
            job: Some("inputs inputs/regions".into()),
            args: Vec::new(),
        };
        c.offer("p", vec![own]);
    }

    /// Task #1584 (#1582's review, L2): a job of a step keeping to its threads, granted fewer than
    /// it starts on, is counted held on the threads it was granted (`Sched::lease_need`), and a
    /// grow past them at its memory a thread (`Sched::grown_mb`): the regions check granted 1
    /// thread is held at 4,590 MB, not at 9,180 on the 2 the cost book starts it on; grown to 2,
    /// one thread more counted, not none.
    #[test]
    fn a_job_granted_fewer_threads_is_held_and_grown_on_those_it_was_granted() {
        let (_d, c, _w, _clock) = every((0, 0));
        regions_check(&c);
        let a = Ask { can: vec!["inputs".into()], ..every_ask("m4", "inputs", 4_700, 100_000) };
        let g = c.ask_own(&a, &BTreeSet::new(), 0).expect("granted on 1 thread");
        assert_eq!((g.threads, g.peak_mb), (1, 4_590));
        let mut s = c.shared.lock().unwrap();
        let l = s.leases.of(g.lease).unwrap().clone();
        assert_eq!(s.sched.lease_mem(&l), 4_590, "held on its 1 thread");
        s.leases.running_on(g.lease, 2, 2);
        let l = s.leases.of(g.lease).unwrap().clone();
        let Work::Job { step, targets } = &l.work else { panic!("a job") };
        assert_eq!(s.sched.grown_mb(&l, step, targets.iter().map(|t| t.0.as_str()), 4_590), 4_590, "a thread past it");
    }

    /// Task #1584 (#1582's review, L1): the room held for a job of a step keeping to its threads
    /// counts its cores on the threads its memory fits the Mac's room on (`Sched::pack_need_in`),
    /// not those it starts on: the regions check, whose 4,590 MB fit a 5,000 MB Mac on 1 thread,
    /// held beside a 1,000 MB job of slope-hi (0.4 cores) on a Mac of 2 cores, waits for its memory
    /// alone: its 1 core fits the 1.6 left, where the 1.7 it counts for on 2 threads didn't.
    #[test]
    fn room_held_for_a_job_on_fewer_threads_counts_its_cores_there() {
        let (_d, c, _w, _clock) = every((0, 0));
        let sizes = [("threads".to_string(), 1), ("cpu_ms".to_string(), 24_000)].into();
        let v = cost_version("slope-hi");
        let cost = Cost { peak_mb: 1_000, secs: 60, worker: None, v, sizes, ..Default::default() };
        c.add_costs(&[(cost_key("slope-hi", "6/1/1"), cost)]);
        let _h = c.hold("slope-hi", &[("6/1/1".into(), "k 6/1/1".into())]).unwrap();
        regions_check(&c);
        let a = Ask {
            can: vec!["inputs".into()],
            cores: 2,
            cap: Some(Capacity { at: unix_now(), cores: 2, cores_free: 2, ..Default::default() }),
            ..every_ask("m4", "inputs", 5_000, 100_000)
        };
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "3.9 GB left of 5");
        let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
        assert!(
            why.starts_with("room held for a job of inputs inputs/regions (4.5 GB of memory, 3.9 GB left"),
            "{why}"
        );
        assert!(!why.contains(" cores, "), "its 1 core fits the 1.6 left: {why}");
    }

    /// Task #1584 (#1582's review, L1): placement counts another member as taking a target of a
    /// step keeping to its threads where that member's room fits it on fewer threads than it
    /// starts on, as that member's own ask reads it (`Sched::measured_in`). slope-hi's 6/1/1,
    /// measured on m2 on 1 thread at 4,590 MB, 0.7 cores busy: 9,180 MB on the 2 it starts on.
    /// m2, its 5,000 MB fitting it on 1 thread and finishing it sooner (its own run's Mac; m1, no
    /// speeds measured, twice its time), takes it, so m1's pick passes it; m2 short of even 1
    /// thread (4,000 MB), m1 takes it.
    #[test]
    fn placement_counts_a_member_whose_room_fits_a_target_on_fewer_threads() {
        let picks_m1 = |m2_mb: u64| {
            let (_d, c, w1, _clock) = every((0, 0));
            let w2 = client::Client::at(w1.urls(), c.contact.token.clone(), "m2");
            let sizes = [("threads".to_string(), 1), ("cpu_ms".to_string(), 4_389_031)].into();
            let v = cost_version("slope-hi");
            let cost = Cost { peak_mb: 4_590, secs: 6_199, worker: None, v, sizes, ..Default::default() };
            c.add_costs_by(&[(cost_key("slope-hi", "6/1/1"), cost)], "m2");
            assert!(w2.ask(&every_ask("m2", "slope-hi", m2_mb, 100_000)).unwrap().is_none());
            c.set_placement(Some(placement(&[])));
            let s = c.shared.lock().unwrap();
            assert_eq!(s.sched.start_threads("slope-hi", ["6/1/1"]), 2);
            assert_eq!(s.sched.measured("slope-hi", "6/1/1").map(|m| m.mem_mb), Some(9_180));
            let one = Offer {
                step: "slope-hi".into(),
                targets: vec![("6/1/1".into(), "k".into(), 0)],
                job: None,
                args: Vec::new(),
            };
            !s.pick_every(&one, &every_ask("m1", "slope-hi", 30_000, 100_000), s.now()).is_empty()
        };
        assert!(!picks_m1(5_000), "m2's: sooner there, its room fitting it on 1 thread");
        assert!(picks_m1(4_000), "m2 short of it even on 1 thread: m1's");
    }

    /// A failed job of the lead's own (`finish_failed`) is kept from it as a member's failed work is:
    /// not granted again on its next ask.
    #[test]
    fn a_failed_job_of_the_leads_own_is_not_granted_again_at_once() {
        let (_d, c, _w, _clock) = every((0, 0));
        packable(&c, "rail", 1, Some(1));
        let own = Offer {
            step: "rail".into(),
            targets: vec![("6/1/1".into(), "k 6/1/1".into(), 0)],
            job: Some("rail 6/1/1".into()),
            args: Vec::new(),
        };
        c.offer("p", vec![own]);
        let a = Ask { can: vec!["rail".into()], ..every_ask("m4", "rail", 64_000, 100_000) };
        let g = c.ask_own(&a, &BTreeSet::new(), 0).unwrap();
        c.finish_failed(g.lease, &[], &[], "");
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "kept from it an hour");
    }

    /// Task #923: the lead's own planned jobs are granted only against the plan whose jobs its agent
    /// holds (one id, a redo's, names each plan's job of it: the last plan's work would run
    /// under the new one's lease, its done record not the lease's, granted again at once); a
    /// finished one (its done record its targets, one keyless: a record dropped) isn't granted
    /// again while its plan's offers stand, in the pool or out.
    #[test]
    fn a_finished_job_of_the_leads_own_is_not_granted_again() {
        for term in [0, 1] {
            let (_d, c, _w, _clock) = every((0, 0));
            c.set_epoch(term);
            c.set_plan(2);
            let targets = vec![
                ("bld-fetch bld-fetch 00000000000000aa".to_string(), "00000000000000bb".to_string()),
                ("terrain-hi 6/0/17 00000000000000cc".to_string(), String::new()),
            ];
            let own = Offer {
                step: "redo".into(),
                targets: targets.iter().map(|(t, k)| (t.clone(), k.clone(), 0)).collect(),
                job: Some("redo a-test".into()),
                args: Vec::new(),
            };
            c.offer("p", vec![own.clone()]);
            let a = Ask { want: 4, can: vec!["redo".into()], ..every_ask("m4", "redo", 64_000, 100_000) };
            assert!(c.ask_own(&a, &BTreeSet::new(), 1).is_none(), "term {term}: the agent holds plan 1's jobs");
            let g = c.ask_own(&a, &BTreeSet::new(), 2).unwrap();
            assert!(g.more.is_empty(), "term {term}: one grant of it");
            assert_eq!((g.job.as_deref(), g.plan), (Some("redo a-test"), 2));
            c.finish(g.lease, &targets);
            assert!(c.ask_own(&a, &BTreeSet::new(), 2).is_none(), "term {term}: granted again");
            c.offer("p", vec![own.clone()]);
            assert!(c.ask_own(&a, &BTreeSet::new(), 2).is_none(), "term {term}: the same plan's offers again");
        }
    }

    /// The NAS budget holds the lead's own jobs whatever its switch says (`nas_own`, probed
    /// always), the members' only while it's on; switched `off`, the lead's own by their own
    /// weights alone.
    #[test]
    fn the_nas_budget_always_holds_the_leads_own() {
        let (_d, c, w, _clock) = every((0, 0));
        heavy_slope(&c);
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (None, Some(limits));
        }
        // A member's two halves of the NAS, the switch `off`: granted past the whole.
        let m = Ask { want: 3, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        assert_eq!(all_granted(&w, &m).len(), 3, "the members unbudgeted");
        assert_eq!(c.nas_shares().get("m1"), Some(&1500), "its share shown past the whole");
        assert_eq!(c.nas_step_weights().get("slope-hi"), Some(&500), "one slope job's weight");
        // The lead's own: held within the whole by its own jobs alone (task #440: the members'
        // unheld jobs no longer keep it idle).
        let a = Ask { want: 3, ..every_ask("m4", "slope-hi", 64_000, 100_000) };
        assert_eq!(all_granted_own(&c, &a).len(), 2, "two halves of its own, no more");
    }

    fn all_granted_own(c: &Coordinator, a: &Ask) -> Vec<Vec<String>> {
        let Some(mut g) = c.ask_own(a, &BTreeSet::new(), 0) else { return Vec::new() };
        let more = std::mem::take(&mut g.more);
        std::iter::once(g)
            .chain(more)
            .map(|g| match g.work {
                Granted::Job { targets, .. } => targets.into_iter().map(|t| t.0).collect(),
                Granted::Task { .. } => Vec::new(),
            })
            .collect()
    }

    /// Task #440 (b44): the switch missing, the members' jobs are held to the NAS budget (a member
    /// no longer reaches 248 % of it while the lead waits), and the lead's own then share it.
    #[test]
    fn a_missing_switch_holds_the_members_too() {
        let settings = crate::coord::asks::Settings::default();
        assert_eq!(settings.nas_budget(), Some(Default::default()), "not set: on");
        assert_eq!(jobrt::budget::nas::parse("off\n"), None, "`off`: off");
        let (_d, c, w, _clock) = every((0, 0));
        heavy_slope(&c);
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
        }
        let m = Ask { want: 6, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        assert_eq!(all_granted(&w, &m).len(), 2, "the member within the whole");
        assert!(c.nas_shares().get("m1").is_some_and(|&s| s <= 1000));
        let a = Ask { want: 3, ..every_ask("m4", "slope-hi", 64_000, 100_000) };
        assert!(all_granted_own(&c, &a).is_empty(), "the NAS full: the lead waits its turn");
    }

    /// Task #440 (b44: the M1's load ~280 from agents' builds outside the pool): a Mac whose load
    /// average keeps its cores busy is granted jobs in half its cores only, and the cores busy
    /// outside the pool are said; one idle is packed as before.
    #[test]
    fn a_mac_busy_outside_the_pool_gets_fewer_jobs() {
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(2));
        let ask = |free: u32| Ask {
            want: 4,
            cap: Some(Capacity { at: unix_now(), cores: 8, cores_free: free, ..Default::default() }),
            ..every_ask("m1", "slope-hi", 64_000, 100_000)
        };
        // (Swamped, half its cores at most kept for the load outside the pool (task #684): its
        // first job's two threads and one more job's.)
        assert_eq!(all_granted(&w, &ask(0)).len(), 2, "swamped: the half left only");
        let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
        assert!(why.contains("busy outside the pool"), "{why}");
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(2));
        assert_eq!(all_granted(&w, &ask(8)).len(), 4, "idle: by its cores");
    }

    /// Task #396 follow-up (b38's stall): a pack job whose target took 0 s weighs its job's real
    /// read rate (`nas_read` over `nas_secs`), not its reads over one second, so a member's slope
    /// still goes beside it; and the lead's own planned job weighing the whole goes while a member
    /// runs small jobs (none of them the whole), where before it waited for the pool to hold nothing.
    #[test]
    fn a_halo_job_weighs_its_real_rate_and_the_leads_whole_job_goes() {
        let (_d, c, w, _clock) = every((0, 0));
        heavy_slope(&c);
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
        }
        let pack = |c: &Coordinator, sizes: &[(&str, u64)]| {
            let sizes = sizes.iter().map(|(k, v)| (k.to_string(), *v)).collect();
            let cost =
                Cost { peak_mb: 500, secs: 0, worker: None, v: cost_version("pack"), sizes, ..Default::default() };
            c.add_costs_by(&[(cost_key("pack", "6/2/2"), cost)], "m1");
            c.add_disks(&[(cost_key("pack", "6/2/2"), 100)]);
        };
        // (5.75 GB read in 120 s: 48 MB/s, about half the NAS.)
        pack(&c, &[("threads", 1), ("bytes", 6 << 30), ("nas_read", 5_750_000_000), ("nas_secs", 120)]);
        let mut offers = c.shared.lock().unwrap().offers.clone();
        offers.push(Offer {
            step: "pack".into(),
            targets: vec![("6/2/2".into(), "k 6/2/2".into(), 0)],
            job: None,
            args: Vec::new(),
        });
        c.offer("p", offers);
        let m = Ask { want: 1, can: vec!["pack".into()], ..every_ask("m1", "pack", 64_000, 100_000) };
        assert_eq!(all_granted(&w, &m), [["6/2/2"]]);
        let m = Ask { want: 3, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        assert_eq!(all_granted(&w, &m).len(), 1, "a slope (half the NAS) beside it, not two");
        // The lead's own planned job weighing the whole, beside a member's small job.
        let (_d, c, w, _clock) = every((0, 0));
        {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
        }
        packable(&c, "slope-hi", 1, Some(1));
        let small = [("threads".to_string(), 1), ("bytes".to_string(), 600_000_000)];
        let cost = |sizes: [(String, u64); 2]| Cost {
            peak_mb: 500,
            secs: 600,
            worker: None,
            v: cost_version("slope-hi"),
            sizes: sizes.into(),
            ..Default::default()
        };
        c.add_costs_by(&[(cost_key("slope-hi", "6/1/1"), cost(small))], "m1");
        assert_eq!(all_granted(&w, &Ask { want: 1, ..every_ask("m1", "slope-hi", 64_000, 100_000) }).len(), 1);
        packable(&c, "rail", 1, Some(1));
        let whole = [("threads".to_string(), 1), ("bytes".to_string(), 600_000_000_000)];
        c.add_costs_by(&[(cost_key("rail", "6/1/1"), Cost { v: cost_version("rail"), ..cost(whole) })], "m4");
        c.offer(
            "p",
            vec![Offer {
                step: "rail".into(),
                targets: vec![("6/1/1".into(), "k 6/1/1".into(), 0)],
                job: Some("rail 6/1/1".into()),
                args: Vec::new(),
            }],
        );
        let a = Ask { can: vec!["rail".into()], ..every_ask("m4", "rail", 64_000, 100_000) };
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_some(), "the whole one goes beside the member's small job");
    }

    /// The lead's own planned jobs aging past the NAS budget (task #396 follow-up): two of 800 of
    /// 1000 each, held back beside a member's small job, are noted waiting; once they've waited
    /// `OWN_AGE` one goes, its wait forgotten as it's granted, the other still held (the lead's own
    /// leave it no room: aged ones don't pile up); once the first ends, the second goes.
    #[test]
    fn the_leads_aged_own_jobs_go_one_at_a_time() {
        let (_d, c, w, clock) = every((0, 0));
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
        }
        let cost = |bytes: u64| Cost {
            peak_mb: 500,
            secs: 600,
            worker: None,
            v: cost_version("slope-hi"),
            sizes: [("threads".to_string(), 1), ("bytes".to_string(), bytes)].into(),
            ..Default::default()
        };
        packable(&c, "slope-hi", 1, Some(1));
        // (30 MB/s: 300 of the NAS, short of the whole.)
        c.add_costs_by(&[(cost_key("slope-hi", "6/1/1"), cost(18_000_000_000))], "m1");
        assert_eq!(all_granted(&w, &Ask { want: 1, ..every_ask("m1", "slope-hi", 64_000, 100_000) }).len(), 1);
        packable(&c, "rail", 2, Some(1));
        for t in ["6/1/1", "6/1/2"] {
            // (80 MB/s: 800 of the NAS.)
            c.add_costs_by(&[(cost_key("rail", t), Cost { v: cost_version("rail"), ..cost(48_000_000_000) })], "m4");
        }
        let own = |t: &str| Offer {
            step: "rail".into(),
            targets: vec![(t.into(), format!("k {t}"), 0)],
            job: Some(format!("rail {t}")),
            args: Vec::new(),
        };
        c.offer("p", vec![own("6/1/1"), own("6/1/2")]);
        let a = Ask { want: 2, can: vec!["rail".into()], ..every_ask("m4", "rail", 64_000, 100_000) };
        let waits = |c: &Coordinator| -> Vec<String> {
            let s = c.shared.lock().unwrap();
            let g = s.nas_waits.lock().unwrap();
            g.keys().map(|k| k.1.clone()).collect()
        };
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "beside the member's job, past the whole");
        assert_eq!(waits(&c), ["6/1/1", "6/1/2"], "both noted waiting");
        clock.advance(jobrt::budget::nas::OWN_AGE);
        let g = c.ask_own(&a, &BTreeSet::new(), 0).expect("aged: one goes");
        assert!(g.more.is_empty(), "one at a time: {g:?}");
        assert_eq!(waits(&c), ["6/1/2"], "the granted one's wait forgotten");
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "the other, aged too, held: no pile-up");
        c.finish(g.lease, &[]);
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_some(), "the first ended: the second goes");
    }

    /// Task #1413: placement times a target on each Mac by its needs over that Mac's supply
    /// (`Sched::finish_s`): its run on the lead at each Mac's time against the lead's (crate::paces;
    /// a Mac not measured, twice it: no reading says how they compare), over `CACHE_PREFER` where
    /// the Mac holds the step's shared cache whole by its ask (its fill measured); short of it, or a
    /// step reading none, no less.
    #[test]
    fn placement_times_a_target_by_its_needs_on_each_mac_and_the_cache_held() {
        use crate::agent::placement::CACHE_PREFER;
        let cache = buildstore::localread::CACHE;
        let mut s = sched::Sched::from_state(
            crate::agent::seam::for_tests(),
            &sched::State::default(),
            sched::Clock { now: Instant::now(), unix: 0 },
            Duration::from_secs(60),
        );
        s.fills.insert(cache.to_string(), 20_000);
        s.set_paces(crate::paces::Paces {
            lead: "m4".into(),
            macs: [("m4".to_string(), 1.0), ("m1".to_string(), 2.0), ("mini".to_string(), 0.25)].into(),
            ..Default::default()
        });
        for step in ["depth", "slope-hi"] {
            let c = Cost {
                peak_mb: 500,
                secs: 600,
                worker: Some("m4".into()),
                v: cost_version(step),
                ..Default::default()
            };
            s.costs.insert(cost_key(step, "6/1/1"), c);
        }
        let holding = |mb: u64| Ask {
            cap: Some(Capacity {
                caches: [(cache.to_string(), CacheHere { have_mb: mb, ..Default::default() })].into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let at = |s: &sched::Sched, step: &str, n: &str, x: &Ask| {
            s.finish_s(step, "6/1/1", n, x).map(|(secs, cache)| secs / cache.unwrap_or(1.0))
        };
        assert_eq!(at(&s, "depth", "mini #2", &holding(0)), Some(150.0), "its Mac's, its slots' alike");
        assert_eq!(at(&s, "slope-hi", "mini", &holding(0)), Some(150.0), "at every step");
        assert_eq!(at(&s, "depth", "m4 #3", &holding(0)), Some(600.0), "the lead's");
        assert_eq!(at(&s, "depth", "ipad", &holding(0)), Some(1200.0), "not measured: twice the lead's");
        assert_eq!(at(&s, "depth", "m1", &holding(20_000)), Some(1200.0 / CACHE_PREFER), "holds it whole");
        assert_eq!(at(&s, "depth", "m1", &holding(19_000)), Some(1200.0), "short of it");
        assert_eq!(at(&s, "slope-hi", "m1", &holding(20_000)), Some(1200.0), "a step reading none");
        assert_eq!(s.finish_s("depth", "6/9/9", "m1", &holding(0)).is_some(), true, "its step's model");
        assert_eq!(s.finish_s("pack", "6/1/1", "m1", &holding(0)), None, "its step never measured");
        s.fills.clear();
        assert_eq!(at(&s, "depth", "m1", &holding(20_000)), Some(1200.0), "no fill measured");
    }

    /// Task #1413: a target finishing sooner on another member asking goes to it only as far as
    /// that member has slots free (its ask's, less the jobs granted it since): the first of an offer
    /// is spoken for by the sooner one, the next are the asker's, so none sits untaken. One whose
    /// slots are full takes nothing more: the other takes every target, the z6 tiles of one z3 tile
    /// among them.
    #[test]
    fn placement_counts_the_sooner_members_free_slots() {
        let (_d, c, w1, _clock) = every((0, 0));
        let w2 = client::Client::at(w1.urls(), c.contact.token.clone(), "m2");
        // (Clustered: 64 z6 tiles, one z3 tile, each run on m1: on m2, with no speeds measured,
        // twice its time.)
        let ts: Vec<String> = (0..64).map(|i| format!("6/{}/{}", i % 8, i / 8)).collect();
        let cost = Cost { peak_mb: 500, secs: 900, worker: None, v: cost_version("pack"), ..Default::default() };
        c.add_costs_by(&ts.iter().map(|t| (cost_key("pack", t), cost.clone())).collect::<Vec<_>>(), "m1");
        c.add_disks(&ts.iter().map(|t| (cost_key("pack", t), 10)).collect::<Vec<_>>());
        let (a1, a2) = (every_ask("m1", "pack", 4096, 10_000), every_ask("m2", "pack", 4096, 10_000));
        assert!(w1.ask(&a1).unwrap().is_none() && w2.ask(&a2).unwrap().is_none());
        c.set_placement(Some(placement(&[])));
        let all = Offer {
            step: "pack".into(),
            targets: ts.iter().map(|t| (t.clone(), "k".into(), 0)).collect(),
            job: None,
            args: Vec::new(),
        };
        let one = |t: &str| Offer {
            step: "pack".into(),
            targets: vec![(t.to_string(), "k".into(), 0)],
            job: None,
            args: Vec::new(),
        };
        let each = |c: &Coordinator, a: &Ask| {
            let s = c.shared.lock().unwrap();
            let now = s.now();
            ts.iter().filter(|t| !s.pick_every(&one(t), a, now).is_empty()).count()
        };
        // Both free: each target alone sooner on m1, so m1's; m2's run of the whole offer starts past
        // the one m1's slot takes.
        assert_eq!((each(&c, &a1), each(&c, &a2)), (ts.len(), 0));
        {
            let s = c.shared.lock().unwrap();
            let run = s.pick_every(&all, &a2, s.now());
            assert_eq!(run.first().map(|t| t.0.as_str()), Some(ts[1].as_str()), "the first spoken for by m1");
        }
        // m1 granted the one job its ask wanted: full, m2 takes every one.
        c.offer("p", vec![all.clone()]);
        assert!(w1.ask(&a1).unwrap().is_some());
        assert_eq!(each(&c, &a2), ts.len() - 1, "all but the one m1 holds");
    }

    /// Task #560: a member's room is its ask's free memory less the jobs granted it since (a
    /// second slot's job can't fit where the first's took the room), and a member passed over
    /// (`ASKING` since its ask) is drawn again once it asks (`Sched::asking`, the forecast's).
    #[test]
    fn placement_counts_the_memory_granted_since_the_ask_and_asking_again_draws() {
        let (_d, c, w1, clock) = every((0, 0));
        let w2 = client::Client::at(w1.urls(), c.contact.token.clone(), "m2");
        let cost = Cost { peak_mb: 600, secs: 900, worker: None, v: cost_version("pack"), ..Default::default() };
        c.add_costs_by(&[(cost_key("pack", "6/1/1"), cost.clone()), (cost_key("pack", "6/1/2"), cost)], "m1");
        let mut a2 = every_ask("m2", "pack", 4096, 10_000);
        a2.want = 2;
        a2.cap = Some(Capacity { limit_mb: 8000, mem_mb: 1000, ..a2.cap.clone().unwrap() });
        assert!(w2.ask(&a2).unwrap().is_none());
        let mut s = c.shared.lock().unwrap();
        let (now, asked) = (s.now(), s.workers["m2"].asked.unwrap());
        let m = s.measured("pack", "6/1/2").unwrap();
        assert!(s.would_take_now("m2", asked, &a2, &m, now), "1000 MB free, 600 needed");
        s.leases.grant_at(
            "m2",
            Work::Job { step: "pack".into(), targets: vec![("6/1/1".into(), "k".into())] },
            now,
            unix_now(),
        );
        assert!(!s.would_take_now("m2", asked, &a2, &m, now), "a slot left, but 400 MB");
        // Not asking for ASKING: out of the draws; asking again: back in.
        clock.advance(ASKING);
        let now = s.now();
        assert!(now.duration_since(s.workers["m2"].asked.unwrap()) >= ASKING);
        // A member with no slot free doesn't ask: it keeps its old ask and stays aged out.
        s.asking([("m2", 0, 1000)], now);
        assert!(now.duration_since(s.workers["m2"].asked.unwrap()) >= ASKING);
        s.asking([("m2", 2, 1000)], now);
        // (Asking again: the job granted before, 600 MB, is running: 400 free of the 1000.)
        let x = s.workers["m2"].ask.clone().unwrap();
        assert_eq!((x.want, x.cap.as_ref().unwrap().mem_mb), (2, 400));
        let asked = s.workers["m2"].asked.unwrap();
        assert!(!s.would_take_now("m2", asked, &x, &Measured { mem_mb: 500, ..m }, now), "500 > 400");
        assert!(s.would_take_now("m2", asked, &x, &Measured { mem_mb: 300, ..m }, now), "300 fits");
        // A job of a target never measured counts its estimate (the step's table or prior), not 0.
        let id = s.leases.grant_at(
            "m2",
            Work::Job { step: "pack".into(), targets: vec![("6/9/9".into(), "k".into())] },
            now,
            unix_now(),
        );
        let l = s.leases.of(id).unwrap().clone();
        assert_eq!(s.lease_mem(&l), s.book().mem("pack", "6/9/9", 0, 0).0);
        assert!(now.duration_since(s.workers["m2"].asked.unwrap()) < ASKING);
    }

    /// Task #552 (22 Oct, the lead: 52 units aged an hour, every other step "waiting for room in
    /// the NAS budget", the lead idle while two members ran units back to back): a step granted
    /// target by target doesn't keep the aged reservation for itself, each grant handing it to its
    /// next target. Its other waits restart with each of its grants, so the next oldest, the lead's
    /// own job, is held room for: a member's next unit waits, and the lead's job goes.
    #[test]
    fn a_step_granted_one_by_one_doesnt_keep_the_reservation() {
        let (_d, c, w, clock) = every((0, 0));
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
        }
        let cost = |step: &str, bytes: u64| Cost {
            peak_mb: 500,
            secs: 600,
            worker: None,
            v: cost_version(step),
            sizes: [("threads".to_string(), 1), ("bytes".to_string(), bytes)].into(),
            ..Default::default()
        };
        packable(&c, "slope-hi", 6, Some(1));
        for i in 1..=6 {
            // (40 MB/s: 400 of the NAS each.)
            c.add_costs_by(&[(cost_key("slope-hi", &format!("6/1/{i}")), cost("slope-hi", 24_000_000_000))], "m1");
        }
        let mut offers = c.shared.lock().unwrap().offers.clone();
        packable(&c, "rail", 1, Some(1));
        // (30 MB/s: 300.)
        c.add_costs_by(&[(cost_key("rail", "6/1/1"), cost("rail", 18_000_000_000))], "m4");
        offers.push(Offer {
            step: "rail".into(),
            targets: vec![("6/1/1".into(), "k 6/1/1".into(), 0)],
            job: Some("rail 6/1/1".into()),
            args: Vec::new(),
        });
        c.offer("p", offers);
        let w2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        let by = |n: &str| if n == "m1" { &w } else { &w2 };
        let m = |n: &str| Ask { want: 1, ..every_ask(n, "slope-hi", 64_000, 100_000) };
        let one = |n: &str| all_granted(by(n), &m(n)).into_iter().flatten().collect::<Vec<_>>();
        let lease_of = |n: &str| {
            let s = c.shared.lock().unwrap();
            s.leases.all(s.now()).iter().filter(|l| l.worker == n).map(|l| l.id).max().unwrap()
        };
        assert_eq!(one("m1"), ["6/1/1"]);
        assert_eq!(one("m2"), ["6/1/2"]);
        // (800 leased: the slope's next held back, then the lead's rail.)
        assert!(one("m1").is_empty());
        clock.advance(Duration::from_secs(1));
        let lead = Ask { want: 1, can: vec!["rail".into()], ..every_ask("m4", "rail", 64_000, 100_000) };
        assert!(c.ask_own(&lead, &BTreeSet::new(), 0).is_none(), "800 + 300: past the whole");
        // (Aged, the leases kept alive, the waits passed over again lately.)
        for _ in 0..20 {
            clock.advance(jobrt::budget::nas::OWN_AGE / 20);
            for n in ["m1", "m2"] {
                assert!(by(n).beat(lease_of(n), None).unwrap());
            }
        }
        assert!(one("m1").is_empty());
        assert!(c.ask_own(&lead, &BTreeSet::new(), 0).is_none());
        // m1's ends: the slope's oldest wait goes (400 + 400).
        w.give_back(lease_of("m1"), "done").unwrap();
        assert_eq!(one("m1").len(), 1, "the oldest wait goes");
        // m2's ends: the slope just took room, so the rail's wait is the oldest now: room held for
        // it, m2's next slope waits (400 + 400 + 300 past the whole), and the lead's rail goes.
        w2.give_back(lease_of("m2"), "done").unwrap();
        assert!(one("m2").is_empty(), "room held for the lead's aged rail");
        assert!(c.ask_own(&lead, &BTreeSet::new(), 0).is_some(), "the lead's aged rail goes");
    }

    /// Task #603 (23 Oct, the lead: pack 6/20/23 weighing 946 aged beside the M4's terrain of 103,
    /// 6,427 light targets held back 41-62 min, the pack never granted): the aged heavy target holds
    /// room and is granted beside the member's light job (one aged job past the whole), to the
    /// lead's ask and a member's alike; the light ones wait while it's past the whole. (A unit
    /// target stands in for the pack: a halo step weighs by what it wrote.)
    #[test]
    fn an_aged_heavy_target_beside_a_light_job_goes() {
        for asker in ["m1", "m4"] {
            let (_d, c, w, clock) = every((0, 0));
            let limits =
                jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
            {
                let mut s = c.shared.lock().unwrap();
                (s.nas, s.nas_own) = (Some(limits), Some(limits));
            }
            let cost = |step: &str, bytes: u64| Cost {
                peak_mb: 500,
                secs: 600,
                worker: None,
                v: cost_version(step),
                sizes: [("threads".to_string(), 1), ("bytes".to_string(), bytes)].into(),
                ..Default::default()
            };
            packable(&c, "terrain-hi", 1, Some(1));
            // (10.28 MB/s: 103 of the NAS.)
            c.add_costs_by(&[(cost_key("terrain-hi", "6/1/1"), cost("terrain-hi", 6_170_000_000))], "m1");
            let mut offers = c.shared.lock().unwrap().offers.clone();
            packable(&c, "unit", 1, Some(1));
            // (94.55 MB/s: 946.)
            c.add_costs_by(&[(cost_key("unit", "6/1/1"), cost("unit", 56_730_000_000))], "m1");
            offers.extend(c.shared.lock().unwrap().offers.clone());
            packable(&c, "slope-hi", 40, Some(1));
            for i in 1..=40 {
                // (5 MB/s: 50 each.)
                c.add_costs_by(&[(cost_key("slope-hi", &format!("6/1/{i}")), cost("slope-hi", 3_000_000_000))], "m1");
            }
            offers.extend(c.shared.lock().unwrap().offers.clone());
            c.offer("p", offers);
            let w2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
            let by = client::Client::at(w.urls(), c.contact.token.clone(), asker);
            let ask = |n: &str, step: &str| Ask { want: 1, ..every_ask(n, step, 64_000, 100_000) };
            assert_eq!(granted(&w2, &ask("m2", "terrain-hi")), ["6/1/1"]);
            let terrain = {
                let s = c.shared.lock().unwrap();
                s.leases.all(s.now()).iter().map(|l| l.id).max().unwrap()
            };
            assert!(granted(&by, &ask(asker, "unit")).is_empty(), "{asker}: 103 + 946, past the whole");
            for _ in 0..19 {
                clock.advance(jobrt::budget::nas::OWN_AGE / 20);
                assert!(w2.beat(terrain, None).unwrap());
                assert!(granted(&by, &ask(asker, "unit")).is_empty(), "{asker}: not aged yet");
            }
            clock.advance(jobrt::budget::nas::OWN_AGE / 20);
            assert!(granted(&w2, &ask("m2", "slope-hi")).is_empty(), "{asker}: room held for the aged unit");
            assert_eq!(granted(&by, &ask(asker, "unit")), ["6/1/1"], "{asker}: the aged unit goes beside the terrain");
            assert!(granted(&w2, &ask("m2", "slope-hi")).is_empty(), "{asker}: 1049 leased, past the whole");
        }
    }

    /// Task #451 (20 Oct: GC beside two depth-lo jobs, the NAS at 34 % IO wait, all three stalled):
    /// the clean-up weighs its metadata work (folder entries listed, files statted and deleted over
    /// the NAS's probed rates for them), starts only on a quiet NAS (measured, within the whole,
    /// never aged past it, its wait never noted; unmeasured, weighing the whole as the lead's own
    /// unmeasured NAS steps do until its first run measures it, task #1000), and yields to a job
    /// held back `OWN_AGE` that it alone keeps out.
    #[test]
    fn the_clean_up_waits_for_a_quiet_nas_and_yields_to_a_held_job() {
        let (_d, c, w, clock) = every((0, 0));
        let limits = jobrt::budget::nas::Limits {
            bytes_s: 100e6,
            creates_s: 40.0,
            listed_s: 1000.0,
            stats_s: 500.0,
            deletes_s: 40.0,
            downloads: None,
            ..Default::default()
        };
        {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
        }
        let cost = |step: &str, sizes: &[(&str, u64)]| Cost {
            peak_mb: 500,
            secs: 600,
            worker: None,
            v: cost_version(step),
            sizes: sizes.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            ..Default::default()
        };
        packable(&c, "slope-hi", 3, Some(1));
        // (6/1/1: 30 MB/s, 300 of the NAS; 6/1/2: 50 MB/s, 500.)
        let slope = |b: u64| cost("slope-hi", &[("threads", 1), ("bytes", b)]);
        c.add_costs_by(&[(cost_key("slope-hi", "6/1/1"), slope(18_000_000_000))], "m1");
        c.add_costs_by(&[(cost_key("slope-hi", "6/1/2"), slope(30_000_000_000))], "m1");
        let mut offers = c.shared.lock().unwrap().offers.clone();
        offers.push(Offer {
            step: "gc".into(),
            targets: vec![("gc".into(), String::new(), 0)],
            job: Some("gc".into()),
            args: Vec::new(),
        });
        c.offer("p", offers);
        let m = Ask { want: 1, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        let g1 = w.ask(&m).unwrap().expect("the member's 300");
        // (Time passes, the jobs' leases kept alive: the member's, and the clean-up's once held.)
        let own: std::cell::Cell<Option<u64>> = Default::default();
        let members = std::cell::RefCell::new(vec![g1.lease]);
        let age = |by: Duration| {
            for _ in 0..20 {
                clock.advance(by / 20);
                for &l in members.borrow().iter() {
                    assert!(w.beat(l, None).unwrap());
                }
                if let Some(n) = own.get() {
                    assert!(c.renew(n, None));
                }
            }
        };
        let a = Ask { want: 1, can: vec!["gc".into()], ..every_ask("m4", "gc", 64_000, 100_000) };
        // Unmeasured the way it runs now (task #1000: a run of another way, the whole share read
        // and listed, counts for nothing): it weighs the whole, as the lead's
        // own unmeasured NAS steps do, and goes beside the member's job, none weighing the whole,
        // so its first run measures it, nothing else weighing anything granted beside it meanwhile;
        // never past a window cut under the whole.
        let daily = [("threads", 1), ("bytes", 119_607_616_284), ("listed", 295_768), ("stats", 288_071)];
        let other = cost_version("gc").wrapping_add(1);
        c.add_costs_by(&[(cost_key("gc", "gc"), Cost { v: other, ..cost("gc", &daily) })], "m4");
        let held = jobrt::budget::nas::Limits { window: 300, ..limits };
        c.shared.lock().unwrap().nas_own = Some(held);
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "the window cut to the use: held");
        c.shared.lock().unwrap().nas_own = Some(limits);
        let g0 = c.ask_own(&a, &BTreeSet::new(), 0).expect("unmeasured: goes beside the member's job");
        assert_eq!(c.nas_shares().get("m4"), Some(&1000), "weighs the whole until measured");
        let m3 = Ask { want: 1, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        assert!(all_granted(&w, &m3).is_empty(), "nothing else weighing anything beside it");
        c.finish(g0.lease, &[]);
        // Measured: 200 entries listed and 8 files deleted a second (200 + 200 of the NAS), its
        // bytes next to nothing: 400 beside the member's 300.
        let gc = cost("gc", &[("threads", 1), ("bytes", 0), ("listed", 120_000), ("deletes", 4_800)]);
        c.add_costs_by(&[(cost_key("gc", "gc"), gc)], "m4");
        c.add_disks(&[(cost_key("gc", "gc"), 0)]);
        let g = c.ask_own(&a, &BTreeSet::new(), 0).expect("within the whole beside the member's job");
        own.set(Some(g.lease));
        assert_eq!(c.nas_shares().get("m4"), Some(&400), "its metadata work weighed");
        assert_eq!(c.nas_yield("gc", &["gc".into()]), None, "nothing held back for it");
        // A member's 500 doesn't fit beside it (300 + 400); once held back `OWN_AGE`, the clean-up
        // yields (without it, 300 + 500 fit).
        let m2 = Ask { want: 1, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        assert!(all_granted(&w, &m2).is_empty(), "the member's 500 held back");
        assert_eq!(c.nas_yield("gc", &["gc".into()]), None, "not held long yet");
        age(jobrt::budget::nas::OWN_AGE);
        assert!(all_granted(&w, &m2).is_empty());
        let why = c.nas_yield("gc", &["gc".into()]).expect("yields to the held job");
        assert!(why.contains("slope-hi 6/1/2"), "{why}");
        c.finish(g.lease, &[]);
        own.set(None);
        let g2 = w.ask(&m2).unwrap().expect("the clean-up gone: it goes");
        assert!(matches!(&g2.work, Granted::Job { targets, .. } if targets[0].0 == "6/1/2"));
        members.borrow_mut().push(g2.lease);
        // Beside 800 it waits, however long, holding no room; but held back all the same for the
        // pacing (task #1417 review): a window under what it needs grows for it.
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none());
        {
            let s = c.shared.lock().unwrap();
            let now = s.now();
            assert_eq!(s.quiet_waits.lock().unwrap().get("gc").map(|q| q.1), Some(400));
            let (nw, ..) = s.nas_room(now, true).unwrap();
            assert!(s.nas_wants(now).is_some_and(|w| w <= 400), "its wait counted");
            assert!(s.nas_reserved(&nw, now).is_none_or(|r| r.0 != "gc"), "never holding room");
        }
        assert!(c.nas_waits().is_empty(), "not said before NAS_WAIT_SAY_S");
        age(jobrt::budget::nas::OWN_AGE * 3);
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "never urgent");
        // (Held that long for a quiet NAS, the status says so, by its step, task #1136.)
        assert_eq!(c.nas_waits(), [("gc".to_string(), String::new(), NAS_WAIT_SAY_S / 60)]);
        // (Not passed over in the last two minutes: no longer said.)
        age(Duration::from_secs(119));
        assert_eq!(c.nas_waits().len(), 1, "passed over 119 s ago");
        age(Duration::from_secs(1));
        assert!(c.nas_waits().is_empty(), "passed over 120 s ago: no longer said");
    }

    /// Task #451 review: one held back `QUIET_AGE` by a pool that stays busy goes as an aged job.
    /// Task #1000: an unmeasured one goes beside a cold job (weight 0, its NAS load unknown),
    /// weighing the whole: its first run is what measures it, and held for a NAS a busy pool never
    /// has quiet, it never ran.
    #[test]
    fn an_unmeasured_clean_up_goes_and_a_held_one_ages_in_after_a_day() {
        let (_d, c, w, clock) = every((0, 0));
        let limits = jobrt::budget::nas::Limits {
            bytes_s: 100e6,
            creates_s: 40.0,
            listed_s: 1000.0,
            stats_s: 500.0,
            deletes_s: 40.0,
            downloads: None,
            ..Default::default()
        };
        {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
        }
        // (A slope job measured for memory but not its NAS: cold for the budget, weight 0.)
        packable(&c, "slope-hi", 1, Some(1));
        let mut offers = c.shared.lock().unwrap().offers.clone();
        offers.push(Offer {
            step: "gc".into(),
            targets: vec![("gc".into(), String::new(), 0)],
            job: Some("gc".into()),
            args: Vec::new(),
        });
        c.offer("p", offers);
        let g1 = w.ask(&Ask { want: 1, ..every_ask("m1", "slope-hi", 64_000, 100_000) }).unwrap().expect("slope-hi");
        assert_eq!(c.nas_shares().get("m1"), Some(&0));
        let a = Ask { want: 1, can: vec!["gc".into()], ..every_ask("m4", "gc", 64_000, 100_000) };
        let g0 = c.ask_own(&a, &BTreeSet::new(), 0).expect("unmeasured beside a cold job: goes");
        assert_eq!(c.nas_shares().get("m4"), Some(&1000), "weighing the whole");
        c.finish(g0.lease, &[]);
        w.give_back(g1.lease, "test").unwrap();

        // Measured at 400, beside a member's 700 that never ends: held, until a day has passed.
        let (_d, c, w, clock2) = every((0, 0));
        drop(clock);
        {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
        }
        packable(&c, "slope-hi", 1, Some(1));
        let cost = |sizes: &[(&str, u64)]| Cost {
            peak_mb: 500,
            secs: 600,
            worker: None,
            v: 0,
            sizes: sizes.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            ..Default::default()
        };
        let slope = Cost { v: cost_version("slope-hi"), ..cost(&[("threads", 1), ("bytes", 42_000_000_000)]) };
        c.add_costs_by(&[(cost_key("slope-hi", "6/1/1"), slope)], "m1");
        let gc = Cost {
            v: cost_version("gc"),
            ..cost(&[("threads", 1), ("bytes", 0), ("listed", 120_000), ("deletes", 4_800)])
        };
        c.add_costs_by(&[(cost_key("gc", "gc"), gc)], "m4");
        c.add_disks(&[(cost_key("gc", "gc"), 0)]);
        let mut offers = c.shared.lock().unwrap().offers.clone();
        offers.push(Offer {
            step: "gc".into(),
            targets: vec![("gc".into(), String::new(), 0)],
            job: Some("gc".into()),
            args: Vec::new(),
        });
        c.offer("p", offers);
        let g1 = w.ask(&Ask { want: 1, ..every_ask("m1", "slope-hi", 64_000, 100_000) }).unwrap().expect("slope-hi");
        assert_eq!(c.nas_shares().get("m1"), Some(&700));
        let age = |by: Duration| {
            for _ in 0..200 {
                clock2.advance(by / 200);
                assert!(w.beat(g1.lease, None).unwrap());
            }
        };
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "700 + 400: held");
        age(jobrt::budget::nas::QUIET_AGE / 2);
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "half a day: still held");
        age(jobrt::budget::nas::QUIET_AGE / 2);
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_some(), "a day held back: it goes as an aged job");
    }

    /// A whole-weight job of the lead's own goes beside a running job of the lead's own (and a
    /// member's small one), not held back until the lead holds nothing: the room the lead's own
    /// leave is asked of aged jobs alone.
    #[test]
    fn the_leads_whole_job_goes_beside_its_own_running_job() {
        let (_d, c, w, _clock) = every((0, 0));
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
        }
        let cost = |bytes: u64| Cost {
            peak_mb: 500,
            secs: 600,
            worker: None,
            v: cost_version("slope-hi"),
            sizes: [("threads".to_string(), 1), ("bytes".to_string(), bytes)].into(),
            ..Default::default()
        };
        packable(&c, "slope-hi", 1, Some(1));
        c.add_costs_by(&[(cost_key("slope-hi", "6/1/1"), cost(6_000_000_000))], "m1");
        assert_eq!(all_granted(&w, &Ask { want: 1, ..every_ask("m1", "slope-hi", 64_000, 100_000) }).len(), 1);
        // (A rail job of 30 MB/s: 300 of the NAS; a peaks job the whole.)
        for (step, b) in [("rail", 18_000_000_000), ("peaks", 600_000_000_000)] {
            packable(&c, step, 1, Some(1));
            c.add_costs_by(&[(cost_key(step, "6/1/1"), Cost { v: cost_version(step), ..cost(b) })], "m4");
        }
        let own = |step: &str| Offer {
            step: step.into(),
            targets: vec![("6/1/1".into(), "k 6/1/1".into(), 0)],
            job: Some(format!("{step} 6/1/1")),
            args: Vec::new(),
        };
        let a = |step: &str| Ask { want: 1, can: vec![step.into()], ..every_ask("m4", step, 64_000, 100_000) };
        c.offer("p", vec![own("rail")]);
        assert!(c.ask_own(&a("rail"), &BTreeSet::new(), 0).is_some(), "the lead's 300 beside the member's 100");
        c.offer("p", vec![own("rail"), own("peaks")]);
        let g = c.ask_own(&a("peaks"), &BTreeSet::new(), 0).expect("the whole one beside the lead's own running");
        assert!(matches!(&g.work, Granted::Job { step, .. } if step == "peaks"), "{g:?}");
    }

    /// Six slope targets each taking half a 100 MB/s NAS (50 MB/s), a thread each.
    fn heavy_slope(c: &Coordinator) {
        packable(c, "slope-hi", 6, Some(1));
        for i in 1..=6 {
            let sizes = [
                ("threads".to_string(), 1),
                ("bytes".to_string(), 18_000_000_000),
                ("wrote".to_string(), 6_000_000_000),
                ("read_back".to_string(), 6_000_000_000),
            ];
            let cost = Cost {
                peak_mb: 2000,
                secs: 600,
                worker: None,
                v: cost_version("slope-hi"),
                sizes: sizes.into(),
                ..Default::default()
            };
            c.add_costs_by(&[(cost_key("slope-hi", &format!("6/1/{i}")), cost)], "m1");
        }
    }

    /// The lead's own planned job (`pick_own`) is held by a cancel's hold as a member's work is:
    /// none granted while its target waits for a newer app.
    #[test]
    fn a_cancels_hold_keeps_the_leads_own_job_back() {
        let (_d, c, _w, _clock) = every((0, 0));
        packable(&c, "rail", 1, Some(1));
        let own = Offer {
            step: "rail".into(),
            targets: vec![("6/1/1".into(), "k 6/1/1".into(), 0)],
            job: Some("rail 6/1/1".into()),
            args: Vec::new(),
        };
        c.offer("p", vec![own]);
        let a = Ask { can: vec!["rail".into()], ..every_ask("m4", "rail", 64_000, 100_000) };
        c.shared.lock().unwrap().leases.app = "20261005-1508-84142d3".into();
        c.shared.lock().unwrap().leases.hold_for_update("rail", "6/1/1", "scenic job cancel on m4", 1);
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "held for a newer app");
        // The lead on a newer app: released.
        c.shared.lock().unwrap().leases.app = "20261005-1613-d05125b".into();
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_some());
    }

    /// Packing (docs/pool.md §7.2): an ask gets as many jobs as it wants that fit its room together
    /// (memory, disk, cores), each its own lease, in plan order; its next ask what fits the room
    /// left; one wanted (or an older agent's ask, none), one.
    #[test]
    fn packing_grants_as_many_jobs_as_fit_the_asks_room() {
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(2));
        let a = Ask { want: 5, ..every_ask("m1", "slope-hi", 7000, 100_000) };
        assert_eq!(all_granted(&w, &a), [["6/1/1"], ["6/1/2"], ["6/1/3"]], "three fit its memory");
        assert!(all_granted(&w, &a).is_empty(), "its room taken");
        // By cores: 2 of 8 each, four at once whatever the memory.
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(2));
        let a = Ask { want: 6, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        assert_eq!(all_granted(&w, &a).len(), 4);
        // One wanted, or none said: one.
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(2));
        assert_eq!(all_granted(&w, &Ask { want: 1, ..a.clone() }).len(), 1);
        assert_eq!(all_granted(&w, &Ask { want: 0, ..a.clone() }).len(), 1);
        // Cores not said (no run said its threads): a thread each (task #896), all six.
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, None);
        assert_eq!(all_granted(&w, &a).len(), 6);
    }

    /// An ask without a capacity packs as one with (no pool-wide hold); the most any Mac's jobs
    /// could hold is its capacity's limit, as its asks say it.
    #[test]
    fn an_ask_without_a_capacity_packs_and_the_largest_limit_is_a_capacitys() {
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 8, Some(2));
        let bare = Ask { cap: None, want: 3, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        assert_eq!(all_granted(&w, &bare).len(), 3);
        assert_eq!(c.largest_limit(), None, "no capacity said");
        let own = Ask { want: 2, ..every_ask("m4", "slope-hi", 64_000, 100_000) };
        assert_eq!(c.ask_own(&own, &BTreeSet::new(), 0).map_or(0, |g| 1 + g.more.len()), 2, "the lead's own packs too");
        let capped = Ask {
            cap: Some(Capacity { at: unix_now(), cores: 8, cores_free: 8, limit_mb: 20 << 10, ..Default::default() }),
            ..bare
        };
        let _ = all_granted(&w, &capped);
        assert_eq!(c.largest_limit(), Some(20 << 10));
    }

    /// Threads granted (task #241): each job its measured cores, a serial one 1, one its threads
    /// held the cores free; a NAS-reading step its measured threads too (task #896: no share floors
    /// or caps a job). The cores an ask's jobs have together leave out the in-use share's while its
    /// owner uses its Mac.
    #[test]
    fn grants_carry_their_threads() {
        let threads = |w: &client::Client, a: &Ask| -> Vec<u32> {
            let Some(mut g) = w.ask(a).unwrap() else { return Vec::new() };
            let more = std::mem::take(&mut g.more);
            std::iter::once(g).chain(more).map(|g| g.threads).collect()
        };
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(2));
        let a = every_ask("m1", "slope-hi", 64_000, 100_000);
        assert_eq!(threads(&w, &a), [2], "its measured 2");
        let cap = Capacity { cores: 8, in_use: true, kept_cores: 2, ..Default::default() };
        let used = Ask { cap: Some(cap), ..a.clone() };
        assert_eq!(ask_cores(&used), 6, "the owner at it");
        // A serial step's 1 each.
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(1));
        let a = Ask { want: 6, ..every_ask("m1", "slope-hi", 64_000, 100_000) };
        assert_eq!(threads(&w, &a), [1; 6]);
        // (Task #888, #896) a busy one (2.9 of its 3 threads: 3 to the nearest whole, its threads
        // held it) climbs a thread.
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 1, Some(3));
        let busy = [("threads".to_string(), 3), ("cpu_ms".to_string(), 1_740_000)];
        let cost = Cost {
            peak_mb: 2000,
            secs: 600,
            worker: None,
            v: cost_version("slope-hi"),
            sizes: busy.into(),
            ..Default::default()
        };
        c.add_costs_by(&[(cost_key("slope-hi", "6/1/1"), cost)], "m1");
        let one = every_ask("m1", "slope-hi", 64_000, 100_000);
        assert_eq!(threads(&w, &one), [4], "its measured demand, not a share");
        // A step reading the NAS (30 MB/s), measured at 1: its 1, no share floors it.
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(1));
        for i in 1..=6 {
            let sizes = [("threads".to_string(), 1), ("bytes".to_string(), 18_000_000_000)];
            let cost = Cost {
                peak_mb: 2000,
                secs: 600,
                worker: None,
                v: cost_version("slope-hi"),
                sizes: sizes.into(),
                ..Default::default()
            };
            c.add_costs_by(&[(cost_key("slope-hi", &format!("6/1/{i}")), cost)], "m1");
        }
        assert_eq!(threads(&w, &a), [1; 6], "its measured 1 each");
    }

    /// slope-hi measured on 13 threads, 12.4 of them busy, offered; m1's capacity as its beat
    /// carries it (14 cores, the in-use share keeping 11 while `in_use`), with the threads its job
    /// runs on and those its agent has told it when `on` says them.
    fn controllable(c: &Coordinator) {
        packable(c, "slope-hi", 2, None);
        for t in ["6/1/1", "6/1/2"] {
            let sizes = [("threads".to_string(), 13), ("cpu_ms".to_string(), 7_440_000)].into();
            let cost = Cost {
                peak_mb: 2000,
                secs: 600,
                worker: None,
                v: cost_version("slope-hi"),
                sizes,
                ..Default::default()
            };
            c.add_costs_by(&[(cost_key("slope-hi", t), cost)], "m1");
        }
    }

    /// (`on`: its lease, the threads it runs on, those its agent has told it.)
    fn m1_cap(cores: u32, in_use: bool, on: Option<(u64, u32, u32)>) -> Capacity {
        Capacity {
            at: unix_now(),
            cores,
            cores_free: cores,
            in_use,
            kept_cores: 11,
            mem_mb: 30_000,
            leases: on.map(|o| o.0).into_iter().collect(),
            threads: on
                .map(|(lease, threads, granted)| JobThreads {
                    lease,
                    threads,
                    granted,
                    most: cores,
                    ..Default::default()
                })
                .into_iter()
                .collect(),
            ..Default::default()
        }
    }

    fn m1_beat(c: &Coordinator, cap: Option<Capacity>) {
        let mut s = c.shared.lock().unwrap();
        held::beat(&mut s, &held::Beat { member: "m1".into(), cap, ..Default::default() });
    }

    fn counted(c: &Coordinator, lease: u64) -> u32 {
        c.shared.lock().unwrap().leases.of(lease).unwrap().threads
    }

    /// Task #1420: a running job's threads are its agent's (crate::agent::threads); the lead counts
    /// each at what its Mac's beat says: the more of the threads it runs on and those its file says
    /// (a grow at once; a cut once a target takes it up), its start's kept for its memory.
    #[test]
    fn the_lead_counts_a_running_job_at_the_threads_its_agent_says() {
        let (_d, c, w, _clock) = every((0, 0));
        controllable(&c);
        let a = Ask { cores: 14, cap: Some(m1_cap(14, true, None)), ..every_ask("m1", "slope-hi", 30_000, 100_000) };
        let g = w.ask(&a).unwrap().unwrap();
        assert_eq!(g.threads, 3, "3 of 14 while the owner uses it");
        let l = g.lease;
        m1_beat(&c, Some(m1_cap(14, false, Some((l, 3, 6)))));
        assert_eq!(counted(&c, l), 6, "grown: counted at once");
        m1_beat(&c, Some(m1_cap(14, false, Some((l, 6, 6)))));
        assert_eq!(counted(&c, l), 6);
        m1_beat(&c, Some(m1_cap(14, true, Some((l, 6, 3)))));
        assert_eq!(counted(&c, l), 6, "cut: its target under way still on 6");
        m1_beat(&c, Some(m1_cap(14, true, Some((l, 3, 3)))));
        assert_eq!(counted(&c, l), 3);
        assert_eq!(c.shared.lock().unwrap().leases.of(l).unwrap().start_threads, 3);
        // (A lease not m1's isn't counted by m1's beat.)
        m1_beat(&c, Some(m1_cap(14, false, Some((l + 100, 9, 9)))));
        assert_eq!(counted(&c, l), 3);
    }

    /// Task #1420, #1415: a grant says the memory each thread past those its memory covers adds,
    /// as the lead counts a grow (`Sched::grown_mb`): its step's memory per thread by the needs
    /// model (two runs on 13 threads at 2 GB, too few to fit: their peak over their threads), its
    /// memory read on the 13 threads it starts on. The lead's packing counts what its agent grew it
    /// by.
    #[test]
    fn a_grant_says_its_memory_a_thread_and_a_grow_is_counted_by_it() {
        let (_d, c, w, _clock) = every((0, 0));
        controllable(&c);
        let a = Ask { cores: 14, cap: Some(m1_cap(14, true, None)), ..every_ask("m1", "slope-hi", 30_000, 100_000) };
        let g = w.ask(&a).unwrap().unwrap();
        assert_eq!((g.peak_mb, g.thread_mb, g.thread_covers), (2000, 2000u64.div_ceil(13), 13));
        // Begun on 13 and cut to 4 under way: its peak may have come on 4, so on the 13 it starts
        // on, 9 threads more, each at least its own peak over the 4 (500 MB).
        let ts: Vec<String> = vec!["6/1/1".into(), "6/1/2".into()];
        let set = |k: &str, n: u64| {
            let mut book = c.shared.lock().unwrap();
            for t in &ts {
                book.sched.costs.get_mut(&cost_key("slope-hi", t)).unwrap().sizes.insert(k.into(), n);
            }
            book.sched.needs_rev += 1;
        };
        set("threads_least", 4);
        let s = c.shared.lock().unwrap();
        let mem = s.sched.job_need("slope-hi", &ts).unwrap().mem_mb;
        // (Each thread at least its own peak over the 4 it may have come on.)
        assert_eq!(mem, 2000 + 9 * 500);
        assert_eq!(s.sched.thread_mb("slope-hi", ts.iter().map(String::as_str), mem, 13), (500, 13));
        drop(s);
        // Measured at 1 thread instead: each thread past it its whole peak; grown from its 3 to 4,
        // past the 2 its memory covers (its start, a thread past its busy core), one more.
        set("threads", 1);
        m1_beat(&c, Some(m1_cap(14, false, Some((g.lease, 4, 4)))));
        let s = c.shared.lock().unwrap();
        let lease = s.leases.of(g.lease).unwrap().clone();
        assert_eq!(s.sched.start_threads("slope-hi", ts.iter().map(String::as_str)), 2);
        assert_eq!(s.sched.grown_mb(&lease, "slope-hi", ts.iter().map(String::as_str), 4000), 2000);
    }

    /// slope-hi measured on 1 thread, a tenth of a core busy, 2 GB, its six targets offered.
    fn thin(c: &Coordinator) {
        packable(c, "slope-hi", 6, Some(1));
        for i in 1..=6 {
            let sizes = [("threads".to_string(), 1), ("cpu_ms".to_string(), 60_000)];
            let cost = Cost {
                peak_mb: 2000,
                secs: 600,
                worker: None,
                v: cost_version("slope-hi"),
                sizes: sizes.into(),
                ..Default::default()
            };
            c.add_costs_by(&[(cost_key("slope-hi", &format!("6/1/{i}")), cost)], "m1");
        }
    }

    /// Task #1420: a job held counts for the threads its lease counts, its agent's, not its
    /// measure's grant: slope-hi's measure grants 1 thread; held on 6 (grown), it counts on 6; on 0
    /// (not said), its grant's.
    #[test]
    fn a_held_job_counts_on_its_threads_grown_past_its_measure() {
        let (_d, c, _w, _clock) = every((0, 0));
        thin(&c);
        let s = c.shared.lock().unwrap();
        let ts = vec!["6/1/1".to_string()];
        let (measured, _) = s.sched.held_cores("slope-hi", &ts, 0, 14);
        assert!(measured < 6, "{measured}");
        assert_eq!(s.sched.held_cores("slope-hi", &ts, 6, 14).0, 6);
        assert_eq!(s.sched.held_cores("slope-hi", &ts, 6, 14).1, 1, "its busy tenth all the same");
    }

    /// Task #1420: a grow its agent decided is counted by the next ask's packing, before any beat:
    /// a member's ask and the lead's own (`ask_own`) say their jobs' threads, noted before they're
    /// packed (`Shared::note_threads`), so a grant beside a grown job never takes the memory its
    /// grow holds (`Sched::grown_mb`). slope-hi measured on 1 thread (2 GB, a tenth of a core
    /// busy), so its grant covers its own threads alone and each thread grown past them is 2 GB: a
    /// job's second ask beside it is granted one more while it's on its grant, and refused for
    /// memory once it says it grew by 16 (32 GB of the Mac's 30).
    #[test]
    fn a_grow_is_counted_by_the_next_ask_before_any_beat() {
        // (The second ask after a grow by `by` threads, by m1 or by the lead itself: granted, or
        // the refusal's words.)
        let second = |by: u32, lead: bool| -> Result<Grant, String> {
            let (_d, c, w, _clock) = every((0, 0));
            thin(&c);
            let me = if lead { c.me.clone() } else { "m1".to_string() };
            let ask = |cap: Capacity| Ask {
                cores: 14,
                want: 1,
                cap: Some(cap),
                ..every_ask(&me, "slope-hi", 30_000, 100_000)
            };
            let asked = |a: &Ask| if lead { c.ask_own(a, &BTreeSet::new(), 0) } else { w.ask(a).unwrap() };
            let g = asked(&ask(m1_cap(14, false, None))).expect("the first job");
            assert!(g.more.is_empty());
            assert_eq!((g.thread_covers, g.thread_mb), (g.threads, 2000), "covering its own threads alone");
            let on = g.threads + by;
            let next = asked(&ask(m1_cap(14, false, Some((g.lease, on, on)))));
            assert_eq!(counted(&c, g.lease), on);
            let s = c.shared.lock().unwrap();
            next.ok_or_else(|| s.refused.get(&me).map(|r| r.1.words.clone()).unwrap_or_default())
        };
        for lead in [false, true] {
            assert!(second(0, lead).is_ok(), "on its grant: one more beside it (lead {lead})");
            let why = second(16, lead).expect_err("grown by 16: none");
            assert!(why.contains("memory"), "lead {lead}: {why}");
        }
    }

    /// slope-hi's runs for memory admission (task #1415): `n` targets far from those offered (no
    /// memory by place), on 2 threads at 2,000 MB but the last on 4 at 3,000 (500 MB a thread),
    /// each keeping its threads busy for an hour (a job a target); its four targets 6/1/1–4
    /// offered, none run.
    fn by_threads(c: &Coordinator, n: u64) {
        for i in 1..=n {
            let th = if i == n { 4 } else { 2 };
            let sizes = [("threads".to_string(), th), ("cpu_ms".to_string(), th * 3_600_000)].into();
            let cost = Cost {
                peak_mb: 1000 + 500 * th,
                secs: 3600,
                worker: None,
                v: cost_version("slope-hi"),
                sizes,
                ..Default::default()
            };
            c.add_costs_by(&[(cost_key("slope-hi", &format!("6/40/{i}")), cost)], "m1");
        }
        let ts: Vec<String> = (1..=4).map(|i| format!("6/1/{i}")).collect();
        c.offer(
            "p",
            vec![Offer {
                step: "slope-hi".into(),
                targets: ts.iter().map(|t| (t.clone(), format!("k {t}"), 0)).collect(),
                job: None,
                args: Vec::new(),
            }],
        );
    }

    /// Task #1415: memory admission by the needs model where it could admit more than fits. Its
    /// runs (12: 11 on 2 threads at 2 GB, one on 4 at 3 GB) start a job on 4 threads; its memory
    /// is read on them, 3 GB (each 2-thread run grown by 500 MB a thread), not their peaks as they
    /// ran (under 2.9 GB). Several jobs together: three in 11 GB, never four (12 GB on their 4
    /// threads). A job grown from 4 threads to 8 counts 500 MB for
    /// each (2 GB), so the next ask beside it is refused where on its grant it's granted. A step of
    /// few runs (3: two on 2 threads at 2 GB, one on 4 at 3 GB): no memory per thread is fitted,
    /// each run grown as its own threads (a job on 4 at 4 GB, 1 GB a thread).
    #[test]
    fn memory_admission_reads_each_job_on_its_threads() {
        let (_d, c, w, _clock) = every((0, 0));
        by_threads(&c, 12);
        let ask = |mem: u64, want: usize, on: Option<(u64, u32, u32)>| Ask {
            cores: 14,
            want,
            cap: Some(m1_cap(14, false, on)),
            ..every_ask("m1", "slope-hi", mem, 100_000)
        };
        let g = w.ask(&ask(11_000, 1, None)).unwrap().unwrap();
        assert_eq!((g.threads, g.peak_mb, g.thread_mb, g.thread_covers), (4, 3000, 500, 4));
        w.give_back(g.lease, "done").unwrap();
        // (Several together: three of the four in 11 GB.)
        assert_eq!(all_granted(&w, &ask(11_000, 4, None)).len(), 3);
        // (Grown: one held on its grant leaves room for one more in 7 GB; grown to 8 threads, 2 GB
        // more, none.)
        let second = |grown: u32| -> Result<Grant, String> {
            let (_d, c, w, _clock) = every((0, 0));
            by_threads(&c, 12);
            let g = w.ask(&ask(11_000, 1, None)).unwrap().unwrap();
            let next = w.ask(&ask(7_000, 1, Some((g.lease, grown, grown)))).unwrap();
            let s = c.shared.lock().unwrap();
            next.ok_or_else(|| s.refused.get("m1").map(|r| r.1.words.clone()).unwrap_or_default())
        };
        assert!(second(4).is_ok(), "on its grant: one more beside it");
        let why = second(8).expect_err("grown to 8: none");
        assert!(why.contains("memory"), "{why}");
        // (Few runs.)
        let (_d, c, w, _clock) = every((0, 0));
        by_threads(&c, 3);
        let s = c.shared.lock().unwrap();
        let ts = vec!["6/1/1".to_string()];
        assert_eq!(s.sched.start_threads("slope-hi", ["6/1/1"]), 4);
        assert_eq!(s.sched.job_need("slope-hi", &ts).unwrap().mem_mb, 4000);
        drop(s);
        let g = w.ask(&ask(11_000, 1, None)).unwrap().unwrap();
        assert_eq!((g.peak_mb, g.thread_mb), (4000, 1000));
    }

    /// Task #1415: a job's targets are admitted together, on the threads the most of them starts
    /// on, not each alone on its own. slope-hi's 6/1/1 ran on 2 threads at 6 GB (it starts on 3,
    /// 9 GB) and 6/1/2 on 8 at 1 GB (it starts on 9, about 4 GB): each alone fits 11 GB, but one
    /// job of the two runs on 9 threads, 6/1/1 on them past 25 GB. Granted 6/1/1 alone, within the
    /// room; the two together are read on the 9.
    #[test]
    fn a_batch_is_admitted_at_its_targets_together_on_its_threads() {
        let (_d, c, w, _clock) = every((0, 0));
        for (t, th, mb) in [("6/1/1", 2u64, 6000u64), ("6/1/2", 8, 1000)] {
            let sizes = [("threads".to_string(), th), ("cpu_ms".to_string(), th * 600_000)].into();
            let cost =
                Cost { peak_mb: mb, secs: 600, worker: None, v: cost_version("slope-hi"), sizes, ..Default::default() };
            c.add_costs_by(&[(cost_key("slope-hi", t), cost)], "m1");
        }
        let ts: Vec<String> = vec!["6/1/1".into(), "6/1/2".into()];
        c.offer(
            "p",
            vec![Offer {
                step: "slope-hi".into(),
                targets: ts.iter().map(|t| (t.clone(), format!("k {t}"), 0)).collect(),
                job: None,
                args: Vec::new(),
            }],
        );
        {
            let s = c.shared.lock().unwrap();
            let alone = |t: &str| s.sched.job_need("slope-hi", &[t.to_string()]).unwrap().mem_mb;
            assert!(alone("6/1/1") <= 11_000 && alone("6/1/2") <= 11_000, "{} {}", alone("6/1/1"), alone("6/1/2"));
            assert_eq!(s.sched.start_threads("slope-hi", ts.iter().map(String::as_str)), 9);
            let both = s.sched.job_need("slope-hi", &ts).unwrap().mem_mb;
            assert!(both >= 6000 + 7 * 3000, "{both}");
        }
        let a = Ask {
            cores: 14,
            want: 1,
            cap: Some(m1_cap(14, false, None)),
            ..every_ask("m1", "slope-hi", 11_000, 100_000)
        };
        let g = w.ask(&a).unwrap().unwrap();
        let Granted::Job { targets, .. } = &g.work else { panic!("a job") };
        assert_eq!(targets.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["6/1/1"]);
        assert!(g.peak_mb <= 11_000, "{}", g.peak_mb);
    }

    /// Task #1415: a resumed job, granted the whole Mac's threads (crate::agent::resume), is
    /// admitted at its memory on them, and the lead counts it held at that same figure
    /// (`Sched::lease_need`, `lease_mem`), not at the cost book's start: its lease's start is the
    /// whole Mac, so no grow past it is counted on top.
    #[test]
    fn a_resumed_job_is_counted_at_its_grants_memory() {
        let (_d, c, w, _clock) = every((0, 0));
        by_threads(&c, 12);
        c.offer_resume(Some((
            "m1".into(),
            Offer {
                step: "slope-hi".into(),
                targets: vec![("6/1/1".into(), "k 6/1/1".into(), 0)],
                job: None,
                args: Vec::new(),
            },
        )));
        let a = Ask {
            cores: 14,
            want: 1,
            cap: Some(m1_cap(14, false, None)),
            ..every_ask("m1", "slope-hi", 30_000, 100_000)
        };
        let g = w.ask(&a).unwrap().unwrap();
        // (On 14 threads: 3 GB on the 4 it starts on by the book and 500 MB each of 10 more.)
        assert_eq!((g.threads, g.peak_mb, g.thread_mb, g.thread_covers), (14, 3000 + 10 * 500, 500, 14));
        let s = c.shared.lock().unwrap();
        let l = s.leases.of(g.lease).unwrap().clone();
        assert_eq!(s.sched.lease_mem(&l), g.peak_mb);
        let Work::Job { step, targets } = &l.work else { panic!("a job") };
        assert_eq!(s.sched.grown_mb(&l, step, targets.iter().map(|t| t.0.as_str()), g.peak_mb), 0);
    }

    /// Task #1420, mixed versions: a member before live control beats without a capacity, or its
    /// capacity says no job's threads (an older agent's ask): its job is counted at its grant. A
    /// job's threads said without every field parse; a lead before it reads a beat with a capacity
    /// by the fields it knows.
    #[test]
    fn an_older_member_or_lead_leaves_a_jobs_count_as_it_is() {
        let (_d, c, w, _clock) = every((0, 0));
        controllable(&c);
        let a = Ask { cap: Some(m1_cap(8, false, None)), ..every_ask("m1", "slope-hi", 30_000, 100_000) };
        let l = w.ask(&a).unwrap().unwrap().lease;
        m1_beat(&c, None);
        m1_beat(&c, Some(m1_cap(8, false, None)));
        assert_eq!(counted(&c, l), 8);
        let t: JobThreads = serde_json::from_value(serde_json::json!({"lease": l, "threads": 2})).unwrap();
        assert_eq!((t.threads, t.granted), (2, 0));
        #[derive(serde::Deserialize)]
        struct OldBeat {
            member: String,
            #[serde(default)]
            held: std::collections::BTreeSet<u64>,
        }
        let new = held::Beat {
            member: "m1".into(),
            held: [l].into(),
            cap: Some(m1_cap(8, false, Some((l, 8, 8)))),
            ..Default::default()
        };
        let read: OldBeat = serde_json::from_value(serde_json::to_value(&new).unwrap()).unwrap();
        assert_eq!((read.member.as_str(), read.held.len()), ("m1", 1));
    }

    /// A member holding jobs asks again as the agent does (the same share of its Mac each time, one
    /// job at a time): the jobs it holds are taken off it, so together they never
    /// pass its memory, nor its disk.
    #[test]
    fn packing_counts_the_jobs_a_member_holds_against_its_ask() {
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(1));
        let a = every_ask("m1", "slope-hi", 5000, 100_000);
        assert_eq!(all_granted(&w, &a).len(), 1);
        assert_eq!(all_granted(&w, &a).len(), 1);
        assert!(all_granted(&w, &a).is_empty(), "a third would pass its memory");
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(1));
        let a = every_ask("m1", "slope-hi", 64_000, 250);
        assert_eq!(all_granted(&w, &a).len(), 1);
        assert_eq!(all_granted(&w, &a).len(), 1);
        assert!(all_granted(&w, &a).is_empty(), "a third would pass its disk");
    }

    /// A member's job only waiting on a worker (task #462, `Capacity::waiting`): packed at the
    /// memory it holds now (never above its measure) and none of its cores, so a job goes beside
    /// it in its slot's room; only its own Mac's lease counts so (another member naming it frees
    /// nothing); its lease lapsed, it counts for nothing as ever. Two members, a virtual clock.
    #[test]
    fn a_members_job_waiting_on_a_worker_gives_its_room() {
        let (_d, c, w, clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(1));
        let ask = |who: &str, mem: u64, want: usize, leases: Vec<u64>, waiting: Vec<WaitingJob>| Ask {
            want,
            cap: Some(Capacity {
                at: unix_now(),
                cores: 8,
                cores_free: 8,
                disk_mb: 64_000,
                leases,
                waiting,
                ..Default::default()
            }),
            ..every_ask(who, "slope-hi", mem, 64_000)
        };
        let wait = |lease: u64, held_mb: u64| vec![WaitingJob { lease, held_mb }];
        // Memory: m1 spares 3000 MB, its job measured 2000: nothing beside it.
        let g1 = w.ask(&ask("m1", 3000, 1, vec![], vec![])).unwrap().unwrap();
        assert!(w.ask(&ask("m1", 3000, 1, vec![g1.lease], vec![])).unwrap().is_none());
        // Waiting, holding 300 MB: a second goes beside it.
        let g2 = w.ask(&ask("m1", 3000, 1, vec![g1.lease], wait(g1.lease, 300))).unwrap().unwrap();
        // Holding past its measure: counted at its measure (2000 + 2000 of 5000), no third.
        assert!(w.ask(&ask("m1", 5000, 1, vec![g1.lease, g2.lease], wait(g1.lease, 9000))).unwrap().is_none());
        // Another member naming m1's lease gains nothing by it: m2's 1500 MB fits no job.
        assert!(w.ask(&ask("m2", 1500, 1, vec![g1.lease], wait(g1.lease, 0))).unwrap().is_none());
        // m1 gone while it waited, its leases lapsed: its room whole again when it's back.
        clock.advance(TTL + Duration::from_secs(1));
        assert_eq!(all_granted(&w, &ask("m1", 4000, 2, vec![], vec![])).len(), 2);
        // Cores: 8, measured 2 each: four jobs; one of them waiting, a fifth.
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(2));
        let gs = w.ask(&ask("m1", 64_000, 8, vec![], vec![])).unwrap().unwrap();
        let mut leases = vec![gs.lease];
        leases.extend(gs.more.iter().map(|g| g.lease));
        assert_eq!(leases.len(), 4);
        assert!(w.ask(&ask("m1", 64_000, 1, leases.clone(), vec![])).unwrap().is_none(), "no core left");
        assert!(w.ask(&ask("m1", 64_000, 1, leases.clone(), wait(leases[0], 300))).unwrap().is_some());
    }

    /// A member's job leaving its cores idle (task #665, `Capacity::idle`: a job waiting on the
    /// network): none of its cores counted, so a job goes beside it; its memory still counts at its
    /// measure (unlike a job waiting on a worker).
    #[test]
    fn a_members_job_leaving_its_cores_idle_gives_its_cores_alone() {
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(2));
        let ask = |who: &str, mem: u64, leases: Vec<u64>, idle: Vec<u64>| Ask {
            want: 8,
            cap: Some(Capacity {
                at: unix_now(),
                cores: 8,
                cores_free: 8,
                disk_mb: 64_000,
                leases,
                idle,
                ..Default::default()
            }),
            ..every_ask(who, "slope-hi", mem, 64_000)
        };
        // Cores: 8, measured 2 each: four jobs, then no core left.
        let gs = w.ask(&ask("m1", 64_000, vec![], vec![])).unwrap().unwrap();
        let mut leases = vec![gs.lease];
        leases.extend(gs.more.iter().map(|g| g.lease));
        assert_eq!(leases.len(), 4);
        assert!(w.ask(&ask("m1", 64_000, leases.clone(), vec![])).unwrap().is_none(), "no core left");
        // Two of m1's idle: their cores go to two more.
        assert_eq!(all_granted(&w, &ask("m1", 64_000, leases.clone(), leases[..2].to_vec())).len(), 2);
        // Memory still counts at the measure (2000 MB a job): idle, but no room for a fifth in 9000.
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(2));
        let gs = w.ask(&ask("m1", 64_000, vec![], vec![])).unwrap().unwrap();
        let mut leases = vec![gs.lease];
        leases.extend(gs.more.iter().map(|g| g.lease));
        assert!(w.ask(&ask("m1", 9000, leases.clone(), leases.clone())).unwrap().is_none(), "its memory counts");
    }

    /// Task #688: a job counts for the cores it kept busy, not its threads, so jobs waiting on their
    /// reads go together until memory is full; a busy one counts for its threads as ever. The
    /// measures are terrain-hi's on 26 Oct (3 threads, 1.16 cores busy, 600 s).
    #[test]
    fn a_job_counts_for_the_cores_it_kept_busy() {
        let ask = |mem: u64, leases: Vec<u64>| Ask {
            want: 12,
            cap: Some(Capacity {
                at: unix_now(),
                cores: 14,
                cores_free: 14,
                disk_mb: 64_000,
                leases,
                ..Default::default()
            }),
            ..every_ask("m1", "slope-hi", mem, 64_000)
        };
        let packed = |cpu_ms: u64| {
            let (d, c, w, clock) = every((0, 0));
            let ts: Vec<String> = (1..=12).map(|i| format!("6/1/{i}")).collect();
            for t in &ts {
                let sizes = [("threads".to_string(), 3), ("cpu_ms".to_string(), cpu_ms)].into();
                let cost = Cost {
                    peak_mb: 3700,
                    secs: 600,
                    worker: None,
                    v: cost_version("slope-hi"),
                    sizes,
                    ..Default::default()
                };
                c.add_costs_by(&[(cost_key("slope-hi", t), cost)], "m1");
                c.add_disks(&[(cost_key("slope-hi", t), 100)]);
            }
            c.offer(
                "p",
                vec![Offer {
                    step: "slope-hi".into(),
                    targets: ts.iter().map(|t| (t.clone(), format!("k {t}"), 0)).collect(),
                    job: None,
                    args: Vec::new(),
                }],
            );
            (d, c, w, clock)
        };
        // Not held by its threads (1.16 busy of 3): granted 2 (task #896: the cores it kept busy,
        // to the nearest whole, and one more), counted for 1.2; the build's memory, 39 GB, holds ten
        // of 3.7 GB, where by threads 14 cores held seven.
        // (Task #688 review: past the seven their threads allow, one a minute, as the load shows
        // each.)
        let (_d, _c, w, clock) = packed(696_000);
        let gs = w.ask(&ask(39_000, vec![])).unwrap().unwrap();
        let mut leases = vec![gs.lease];
        leases.extend(gs.more.iter().map(|g| g.lease));
        assert_eq!(leases.len(), 8, "seven by their threads, one past them");
        assert!(std::iter::once(&gs).chain(&gs.more).all(|g| g.threads == 2), "each keeps its threads");
        assert!(w.ask(&ask(39_000, leases.clone())).unwrap().is_none(), "none before the load shows the last");
        // (Load past their busy cores, 8 × 1.2 = 10 (task #697: summed in tenths), by more than
        // one: the climb stops.)
        clock.advance(sched::SETTLE);
        let mut swamped = ask(39_000, leases.clone());
        swamped.cap.as_mut().unwrap().cores_free = 14 - 10 - 2;
        assert!(w.ask(&swamped).unwrap().is_none(), "busier than measured: no more");
        while leases.len() < 10 {
            let gs = w.ask(&ask(39_000, leases.clone())).unwrap().expect("one more each minute");
            assert!(gs.more.is_empty(), "one at a time");
            leases.push(gs.lease);
            clock.advance(sched::SETTLE);
        }
        assert!(w.ask(&ask(39_000, leases.clone())).unwrap().is_none(), "memory decides");
        // Busy on its threads (3 of 3): each climbs a thread (task #896), counted for its busy 3
        // and the one it climbs by, unmeasured (task #888 review: no overcommit): three of 4 in 14
        // cores, the fourth short of them.
        let (_d, _c, w, _clock) = packed(1_800_000);
        let gs = w.ask(&ask(64_000, vec![])).unwrap().unwrap();
        let threads: Vec<u32> = std::iter::once(&gs).chain(&gs.more).map(|g| g.threads).collect();
        assert_eq!(threads, [4, 4, 4], "cores decide");
    }

    /// Task #1091: a running job counts for the cores it keeps busy now, once its run says it. On
    /// 10 Nov the M4's three terrain-deep jobs counted 3.8 cores each (their step's runs at 5 threads
    /// two days before) of the 12 it had, so a fourth was refused ("0.6 of 12 left"), while over
    /// their runs they kept about 2.5 busy each. Reading their first target (0.2 busy), they count
    /// for their measure and nothing more goes; past it, for what they keep busy, and a fourth goes.
    #[test]
    fn a_running_job_counts_for_the_cores_it_keeps_busy_now() {
        let g =
            three_terrain_deep_then_a_fourth(true).0.expect("past their first target: 7.5 of 12 busy, a fourth goes");
        assert!(g.more.is_empty(), "one past their threads at a time");
    }

    /// Task #1094: the forecast counts a held job as the lead does. The lead's state as recorded
    /// (`sched_state`, as written with its forecast) says the cores each job keeps busy now
    /// (`Leased::busy_tenths`): a scheduler made from it (`Sched::from_state`, the forecast's) grants
    /// the fourth job the lead grants, and `State::cores_left` takes the load outside the pool off
    /// as the lead does (10 busy, the jobs' 7.5: two outside). A record without them (an older
    /// app's) counts the jobs at their measure: no fourth, and no load outside seen. An older app
    /// reading the new record passes the field over.
    #[test]
    fn the_forecast_counts_held_jobs_at_the_cores_they_keep_busy() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct OlderLeased {
            worker: String,
            step: String,
            targets: Vec<(String, String)>,
            threads: u32,
            #[serde(default)]
            granted_at: u64,
        }
        let (real, st, clock, ask) = three_terrain_deep_then_a_fourth(true);
        let real = real.expect("the lead grants a fourth");
        let json = serde_json::to_value(&st).unwrap();
        let st: sched::State = serde_json::from_value(json.clone()).unwrap();
        assert!(st.leases.iter().all(|l| l.busy_tenths == Some(25)), "{:?}", st.leases);
        let older: Vec<OlderLeased> = serde_json::from_value(json["leases"].clone()).unwrap();
        assert_eq!(older.len(), 3, "an older app reads the leases");
        let mut was = json.clone();
        for l in was["leases"].as_array_mut().unwrap() {
            l.as_object_mut().unwrap().remove("busy_tenths");
        }
        let was: sched::State = serde_json::from_value(was).unwrap();
        assert!(was.leases.iter().all(|l| l.busy_tenths.is_none()));
        let grants = |st: &sched::State| {
            let mut s = sched::Sched::from_state(crate::agent::seam::for_tests(), st, clock, Duration::from_secs(3600));
            s.set_offers(st.offers.clone());
            s.pack(&ask, &st.offers, false, clock).0.len()
        };
        assert_eq!(grants(&st), 1 + real.more.len(), "the forecast grants what the lead grants");
        assert_eq!(grants(&was), 0, "a record without: their measure");
        let the_plan = crate::agent::seam::for_tests();
        let mut loaded = ask.clone();
        loaded.cap.as_mut().unwrap().cores_free = 2;
        assert_eq!(st.cores_left(the_plan, &loaded), 10, "two busy outside the pool");
        assert_eq!(was.cores_left(the_plan, &loaded), 12, "their measure, 11.4, hides them");
    }

    /// Task #1091: a member on an older app, its beats saying no CPU time, has its jobs counted for
    /// their measure past their first target too, never for none: no fourth.
    #[test]
    fn a_job_whose_beats_say_no_cpu_time_counts_for_its_measure() {
        assert!(three_terrain_deep_then_a_fourth(false).0.is_none());
    }

    /// Three slope-hi jobs of a measure of 3.8 cores granted a Mac of 12, their beats (saying their
    /// CPU time if `says_cpu`) 0.2 busy each while on their first target, then 2.5 past it: the
    /// grants a fourth ask has then, the lead's state just before it (`sched_state`) and its clock,
    /// and the ask. Reading their first target, it has none.
    fn three_terrain_deep_then_a_fourth(says_cpu: bool) -> (Option<Grant>, sched::State, sched::Clock, Ask) {
        let (_d, c, w, clock) = every((0, 0));
        let ts: Vec<String> = (1..=12).map(|i| format!("6/1/{i}")).collect();
        for t in &ts {
            let sizes = [("threads".to_string(), 5), ("cpu_ms".to_string(), 2_250_000)].into();
            let cost = Cost {
                peak_mb: 3000,
                secs: 600,
                worker: None,
                v: cost_version("slope-hi"),
                sizes,
                ..Default::default()
            };
            c.add_costs_by(&[(cost_key("slope-hi", t), cost)], "m1");
            c.add_disks(&[(cost_key("slope-hi", t), 100)]);
        }
        c.offer(
            "p",
            vec![Offer {
                step: "slope-hi".into(),
                targets: ts.iter().map(|t| (t.clone(), format!("k {t}"), 0)).collect(),
                job: None,
                args: Vec::new(),
            }],
        );
        let ask = |busy: u32, leases: Vec<u64>| Ask {
            want: 12,
            cap: Some(Capacity {
                at: unix_now(),
                cores: 12,
                cores_free: 12 - busy,
                disk_mb: 64_000,
                leases,
                ..Default::default()
            }),
            ..every_ask("m1", "slope-hi", 64_000, 64_000)
        };
        let gs = w.ask(&ask(0, vec![])).unwrap().unwrap();
        let mut leases = vec![gs.lease];
        leases.extend(gs.more.iter().map(|g| g.lease));
        assert_eq!(leases.len(), 3);
        // (A beat every 20 s, each job's CPU time `cores` busy since the last, its targets ended.)
        let mut cpu = 0u64;
        let mut beat = |cores: f64, done: usize| {
            clock.advance(Duration::from_secs(20));
            cpu += (cores * 20_000.0) as u64;
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            for &l in &leases {
                let v = crate::agent::jobs::Live {
                    cpu_ms: says_cpu.then_some(cpu),
                    targets: 2,
                    targets_done: done,
                    ..Default::default()
                };
                assert!(s.leases.renew_live(l, "m1", None, Some(v), now));
            }
        };
        for _ in 0..6 {
            beat(0.2, 0);
        }
        let refused = w.ask(&ask(1, leases.clone())).unwrap();
        assert!(refused.is_none(), "reading their first target: counted for their measure");
        let why = c.shared.lock().unwrap().refused.get("m1").map(|r| r.1.words.clone()).unwrap_or_default();
        assert!(why.contains("a job of slope-hi takes 3.8"), "{why}");
        for _ in 0..30 {
            beat(2.5, 0);
        }
        beat(2.5, 1);
        let now = c.shared.lock().unwrap().now();
        let st = c.sched_state();
        let a = ask(8, leases.clone());
        (w.ask(&a).unwrap(), st, sched::Clock { now, unix: unix_of(now) }, a)
    }

    /// Disk reservations (task #242): a grant carries its job's measured disk, which its agent
    /// reserves; the jobs its capacity names are taken off its disk by the agent already (not twice
    /// here), so it's granted what fits the disk its reservations leave, and nothing past it.
    #[test]
    fn grants_carry_their_disk_and_a_members_reservations_count_once() {
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(1));
        let ask = |disk: u64, leases: Vec<u64>| Ask {
            cap: Some(Capacity { cores: 8, cores_free: 8, disk_mb: disk, leases, ..Default::default() }),
            ..every_ask("m1", "slope-hi", 64_000, disk)
        };
        let g1 = w.ask(&ask(250, vec![])).unwrap().unwrap();
        assert_eq!(g1.disk_mb, 100);
        // 250 free past the target, 100 of it reserved by its job: 150 said, one more fits.
        let g2 = w.ask(&ask(150, vec![g1.lease])).unwrap().unwrap();
        assert_eq!(g2.disk_mb, 100);
        // Both reserved: 50 said, nothing fits.
        assert!(w.ask(&ask(50, vec![g1.lease, g2.lease])).unwrap().is_none());
        // A lease its agent doesn't name yet (granted since it asked) is taken off here.
        assert!(w.ask(&ask(150, vec![g1.lease])).unwrap().is_none());
    }

    /// Task #970: a grant carries the memory its job was packed at (`Grant::peak_mb`: its targets'
    /// measured peak, 2000 MB), the one figure its agent counts the job at as it runs.
    #[test]
    fn grants_carry_the_memory_their_job_was_packed_at() {
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(1));
        let a = Ask {
            cap: Some(Capacity { cores: 8, cores_free: 8, disk_mb: 250, ..Default::default() }),
            ..every_ask("m1", "slope-hi", 64_000, 250)
        };
        let g = w.ask(&a).unwrap().unwrap();
        assert_eq!(g.peak_mb, 2000);
    }

    /// The disk in words (task #391): the free space, what's left of it for jobs, and what keeps
    /// the rest (the owner's room target, the jobs' reservations), on the refusal too. No fixed
    /// reserve (task #421).
    #[test]
    fn the_disk_is_said_plainly() {
        let c = Capacity { free_mb: 39_014, target_mb: 20 << 10, ..Default::default() };
        assert_eq!(disk_words(&c, 18 << 10), "38 GB free · 18 GB for jobs (20 GB room target)");
        let c = Capacity { free_mb: 100 << 10, reserved_mb: 5 << 10, ..Default::default() };
        assert_eq!(disk_words(&c, 95 << 10), "100 GB free · 95 GB for jobs (5 GB reserved by its jobs)");
        let c = Capacity { free_mb: 100 << 10, ..Default::default() };
        assert_eq!(disk_words(&c, 100 << 10), "100 GB free · 100 GB for jobs");
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 6, Some(1));
        let cap = Capacity { cores: 8, free_mb: 21 << 10, target_mb: 20 << 10, ..Default::default() };
        let a = Ask { cap: Some(cap), ..every_ask("m1", "slope-hi", 6144, 0) };
        assert!(w.ask(&a).unwrap().is_none());
        let why = c.refusals().get("m1").cloned().unwrap_or_default();
        assert!(
            why.contains("of disk: disk short by 0.1 GB (21 GB free · 0 GB for jobs (20 GB room target))"),
            "{why}"
        );
    }

    /// A shared cache reserved once per Mac (task #392, crate::needs::CACHES): `depth`'s z6 tiles
    /// read one copy of the local copies (buildstore::localread), so of three jobs of them granted together only the first carries the cache (the fill
    /// measured) beside its own output; the others their output alone. A Mac whose disk can't hold
    /// the cache is granted none of them.
    #[test]
    fn a_shared_cache_is_reserved_once_per_mac() {
        let one = |i: usize| Offer {
            step: "depth".into(),
            targets: vec![(format!("6/1/{i}"), format!("k 6/1/{i}"), 0)],
            job: None,
            args: Vec::new(),
        };
        let filled = |c: &Coordinator| {
            packable(c, "depth", 6, Some(1));
            c.add_job_run("depth", &["6/1/1".to_string()], 10_100);
            c.offer("p", (1..=3).map(one).collect());
        };
        let (_d, c, w, _clock) = every((0, 0));
        filled(&c);
        let ask = |disk: u64| Ask {
            want: 3,
            can: vec!["depth".into()],
            cap: Some(Capacity { cores: 8, cores_free: 8, disk_mb: disk, ..Default::default() }),
            ..every_ask("m1", "depth", 64_000, disk)
        };
        let mut g = w.ask(&ask(20_000)).unwrap().unwrap();
        let all: Vec<Grant> = std::iter::once(g.clone()).chain(std::mem::take(&mut g.more)).collect();
        let disks: Vec<u64> = all.iter().map(|g| g.disk_mb).collect();
        assert_eq!(disks.len(), 3, "{disks:?}");
        assert_eq!(disks[0], 10_100, "the first the cache and its output: {disks:?}");
        assert!(disks[1..].iter().all(|&d| d == 100), "the others their output: {disks:?}");
        let (_d, c, w, _clock) = every((0, 0));
        filled(&c);
        assert!(w.ask(&ask(10_050)).unwrap().is_none(), "no room for the cache");
        // What its Mac holds of the cache (task #392 review: `Capacity::caches`, read off its disk):
        // whole, nothing past its output; part of it, the rest; none, or not said, the whole fill.
        let here = |have: Option<u64>| Ask {
            cap: Some(Capacity {
                cores: 8,
                cores_free: 8,
                disk_mb: 20_000,
                caches: have
                    .map(|h| (buildstore::localread::CACHE.to_string(), CacheHere { have_mb: h, ..Default::default() }))
                    .into_iter()
                    .collect(),
                ..Default::default()
            }),
            want: 1,
            ..ask(20_000)
        };
        for (have, want) in [(Some(10_000), 100), (Some(6_000), 4_100), (Some(0), 10_100), (None, 10_100)] {
            let (_d, c, w, _clock) = every((0, 0));
            filled(&c);
            let g = w.ask(&here(have)).unwrap().unwrap();
            assert_eq!(g.disk_mb, want, "{have:?}");
        }
    }

    /// Task #551 review: the whole copies (crate::needs::CACHES) are reserved only on a Mac with
    /// room for them past its target; one short of it (a laptop) reads the NAS in place, so it's
    /// granted the job with its output alone, not held off.
    #[test]
    fn a_room_only_cache_is_reserved_only_where_there_is_room() {
        let one = |i: usize| Offer {
            step: "depth".into(),
            targets: vec![(format!("6/1/{i}"), format!("k 6/1/{i}"), 0)],
            job: None,
            args: Vec::new(),
        };
        for (disk, want) in [(40_000, 30_100), (10_050, 100)] {
            let (_d, c, w, _clock) = every((0, 0));
            packable(&c, "depth", 6, Some(1));
            c.add_job_run("depth", &["6/1/1".to_string()], 30_100);
            c.offer("p", (1..=3).map(one).collect());
            assert_eq!(c.fill_mb(buildstore::localread::CACHE), 30_000);
            let a = Ask {
                want: 1,
                can: vec!["depth".into()],
                cap: Some(Capacity { cores: 8, cores_free: 8, disk_mb: disk, ..Default::default() }),
                ..every_ask("m1", "depth", 64_000, disk)
            };
            let g = w.ask(&a).unwrap().expect("granted");
            assert_eq!(g.disk_mb, want, "{disk} MB of room");
        }
    }

    /// A member with a room target of 30 GB, 46 GB free (16 GB for jobs), holding `copies` MB of
    /// the whole copies, asking for `want` jobs of `can` with `mem_mb` of memory (task #1170: the
    /// M4 on 12 Nov, 28 GB of them, the depth steps done).
    fn copies_ask(can: &[&str], mem_mb: u64, copies: u64, target_mb: u64, want: usize) -> Ask {
        let caches =
            [(buildstore::localread::CACHE.to_string(), CacheHere { have_mb: copies, ..Default::default() })].into();
        let disk = (46 << 10) - target_mb.min(46 << 10);
        Ask {
            want,
            can: can.iter().map(|s| s.to_string()).collect(),
            cap: Some(Capacity {
                at: unix_now(),
                cores: 8,
                cores_free: 8,
                disk_mb: disk,
                free_mb: 46 << 10,
                target_mb,
                caches,
                ..Default::default()
            }),
            ..every_ask("m1", can[0], mem_mb, disk)
        }
    }

    /// Task #1170: the whole copies a member holds of a shared cache no job of its reads are freed
    /// by its room-making for a job reading none of them, so a target that fits only once they go
    /// (35.2 GB, 16 GB for jobs, 28 GB of copies) is granted, reserving its own disk; a second
    /// beside it isn't counted what the first spent of them; a job reading them isn't counted them
    /// (they're its cache, held by their own rule); a Mac with no room target counts none. Short
    /// of room, the refusal names the target, what it needs and what the Mac is short of.
    #[test]
    fn a_target_fits_once_the_whole_copies_go() {
        let lo = Some((4000, 36_045, 2000));
        let offered = |c: &Coordinator| measured_offer(c, "pack", &[("6/1/1", lo), ("6/1/2", lo)]);
        let (_d, c, w, _clock) = every((0, 0));
        offered(&c);
        let why = |c: &Coordinator| c.refusals().get("m1").cloned().unwrap_or_default();
        // Without the copies: refused, the disk short by 19.2 GB; the other target past it too (task
        // #1607).
        assert!(w.ask(&copies_ask(&["pack"], 30_000, 0, 30 << 10, 1)).unwrap().is_none());
        assert!(
            why(&c).starts_with("pack 6/1/1 needs ")
                && why(&c).contains(
                    "of memory and 35.2 GB of disk: disk short by 19.2 GB (46 GB free · 16 GB for jobs (30 GB room target)); also refused for their room: pack 6/1/2 ("
                )
                && why(&c).ends_with("of memory and 35.2 GB of disk: past the disk left)"),
            "{}",
            why(&c)
        );
        // Short of memory too (the M1): both said, each by how much.
        assert!(w.ask(&copies_ask(&["pack"], 1000, 0, 30 << 10, 1)).unwrap().is_none());
        assert!(why(&c).contains(": memory short by ") && why(&c).contains("; disk short by 19.2 GB"), "{}", why(&c));
        // With them: granted, its own disk reserved; the second not beside it (8.8 GB of them left).
        let g = all_granted(&w, &copies_ask(&["pack"], 30_000, 28 << 10, 30 << 10, 2));
        assert_eq!(g, [vec!["6/1/1".to_string()]], "{}", why(&c));
        assert!(
            why(&c).starts_with("pack 6/1/2 needs ")
                && why(&c).ends_with(
                    "disk short by 26.4 GB (46 GB free · 9 GB for jobs (30 GB room target), 8.8 GB of it whole copies room-making frees); of the other targets offered, 1 held by jobs"
                ),
            "{}",
            why(&c)
        );
        // (Task #1173: those in use, held by a process there the pool doesn't know of, aren't
        // counted: with 10 GB of the 28 in use, 18 GB freeable, short of the 19.2.)
        let (_d, c, w, _clock) = every((0, 0));
        offered(&c);
        let mut held = copies_ask(&["pack"], 30_000, 28 << 10, 30 << 10, 1);
        held.cap.as_mut().unwrap().caches.get_mut(buildstore::localread::CACHE).unwrap().in_use_mb = 10 << 10;
        assert!(w.ask(&held).unwrap().is_none(), "{}", why(&c));
        assert!(why(&c).contains("disk short by 1.2 GB"), "{}", why(&c));
        // No room target: none counted.
        let (_d, c, w, _clock) = every((0, 0));
        offered(&c);
        assert!(w.ask(&copies_ask(&["pack"], 30_000, 28 << 10, 0, 1)).unwrap().is_some_and(|g| g.disk_mb == 36_045));
        let (_d, c, w, _clock) = every((0, 0));
        offered(&c);
        let mut no_target = copies_ask(&["pack"], 30_000, 28 << 10, 0, 1);
        no_target.disk_mb = Some(16 << 10);
        assert!(w.ask(&no_target).unwrap().is_none(), "{}", why(&c));
        // A job reading them: its cache, its fill less what's held reserved, the copies not counted
        // for its own output (20 GB, 16 GB for jobs).
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "depth", &[("6/1/1", Some((500, 20_000, 2000)))]);
        c.add_job_run("depth", &["6/1/1".to_string()], 50_000);
        assert_eq!(c.fill_mb(buildstore::localread::CACHE), 30_000);
        assert!(w.ask(&copies_ask(&["depth"], 30_000, 28 << 10, 30 << 10, 1)).unwrap().is_none(), "{}", why(&c));
        assert!(
            why(&c).starts_with("depth 6/1/1 needs ")
                && why(&c).contains("of memory and 20.8 GB of disk: disk short by 4.8 GB"),
            "{}",
            why(&c)
        );
    }

    /// Task #1170 review: the whole copies counted for a job granted are counted spent in the
    /// answers after it too, while its agent reserves its disk and they're still there: its next
    /// ask (0 for jobs, the target and the reservation 19.2 GB past its free space) counts 8.8 GB
    /// of the 28 GB free, not all of them again.
    #[test]
    fn whole_copies_granted_away_arent_counted_again() {
        let lo = Some((4000, 36_045, 2000));
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "pack", &[("6/1/1", lo)]);
        let g = w.ask(&copies_ask(&["pack"], 30_000, 28 << 10, 30 << 10, 1)).unwrap().expect("granted on the copies");
        let next = || {
            let mut a = copies_ask(&["pack"], 30_000, 28 << 10, 30 << 10, 1);
            let cap = a.cap.as_mut().unwrap();
            (cap.leases, cap.reserved_mb, cap.disk_mb) = (vec![g.lease], 36_045, 0);
            a.disk_mb = Some(0);
            a
        };
        let why = |c: &Coordinator| c.refusals().get("m1").cloned().unwrap_or_default();
        // 20 GB: past the 8.8 GB of them left.
        measured_offer(&c, "pack", &[("6/1/3", Some((4000, 20 << 10, 2000)))]);
        assert!(w.ask(&next()).unwrap().is_none(), "{}", why(&c));
        assert!(why(&c).contains("disk short by 11.2 GB"), "{}", why(&c));
        // 5 GB: within them.
        measured_offer(&c, "pack", &[("6/1/4", Some((4000, 5 << 10, 2000)))]);
        assert_eq!(all_granted(&w, &next()), [vec!["6/1/4".to_string()]], "{}", why(&c));
    }

    /// Task #1607 (30 Nov, live): the refusal names every step refused for its room, not the first
    /// alone: names-todo's planned job past the room left, then unit's two z6 tiles past it too, both
    /// said (the status had named names-todo alone, so nothing said why unit waited).
    #[test]
    fn a_refusal_names_every_step_refused_for_its_room() {
        let (_d, c, w, _clock) = every((0, 0));
        let cost = |step: &str, peak_mb: u64| Cost {
            peak_mb,
            secs: 900,
            v: cost_version(step),
            sizes: [("threads".to_string(), 1)].into(),
            ..Default::default()
        };
        let units = ["6/18/23", "6/18/24"];
        let mut costs = vec![(cost_key("names-todo", "names-todo"), cost("names-todo", 9_300))];
        costs.extend(units.iter().map(|t| (cost_key("unit", t), cost("unit", 12_000))));
        c.add_costs_by(&costs, "m4");
        let key = "k names-todo";
        c.offer(
            "p",
            vec![
                Offer {
                    step: "names-todo".into(),
                    targets: vec![("names-todo".into(), key.into(), 0)],
                    job: Some(format!("names-todo {key}")),
                    args: Vec::new(),
                },
                Offer {
                    step: "unit".into(),
                    targets: units.iter().map(|t| (t.to_string(), format!("k {t}"), 2058 << 20)).collect(),
                    job: None,
                    args: Vec::new(),
                },
            ],
        );
        let a = Ask { can: vec!["names-todo".into(), "unit".into()], ..every_ask("m1", "unit", 5_000, 100_000) };
        assert!(granted(&w, &a).is_empty());
        let why = c.refusals().get("m1").cloned().unwrap_or_default();
        assert!(why.starts_with("names-todo names-todo needs 9.1 GB of memory"), "{why}");
        assert!(why.contains("; also refused for their room: unit 6/18/23, 6/18/24 (up to "), "{why}");
        assert!(why.contains("of memory and 0.0 GB of disk: past the memory left)"), "{why}");
    }

    /// Task #1170 review: a target free to take but refused for no measure of its past the room (a
    /// cold start its provisional need keeps off) is counted apart, so the refusal never says
    /// nothing was free to take.
    #[test]
    fn a_refusal_counts_the_free_targets_held_back_otherwise() {
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "pack", &[("6/1/1", None), ("6/1/2", None)]);
        assert_eq!(granted(&w, &every_ask("m1", "pack", 9000, 100_000)), ["6/1/1"]);
        // (The scheduler's own answer: the coordinator offers m2 no cold target while its step's
        // first job is under way.)
        let mut s = c.shared.lock().unwrap();
        let (offers, now, unix) = (s.offers.clone(), s.now(), s.wall_s());
        let (picks, why) =
            s.sched.pack(&every_ask("m2", "pack", 9000, 100_000), &offers, false, sched::Clock { now, unix });
        assert!(picks.is_empty());
        assert_eq!(
            why.map(|h| h.words).unwrap_or_default(),
            "nothing offered is taken: 1 held by jobs, 1 free but held back otherwise (no measure yet, the NAS budget or placement)"
        );
    }

    /// Task #1416 review: an offered target past every Mac that runs its step is said (`too_big`,
    /// flagged too-big) with its measure and the largest Mac's room; one that fits some Mac isn't,
    /// nor one of a step no Mac runs.
    #[test]
    fn a_target_past_every_mac_is_flagged() {
        let (_d, c, w, _clock) = every((0, 0));
        assert!(w.ask(&every_ask("m1", "pack", 12_000, 100_000)).unwrap().is_none());
        measured_offer(&c, "pack", &[("6/1/1", Some((20_000, 100, 2000))), ("6/1/2", Some((10_000, 100, 2000)))]);
        let big = c.too_big();
        assert_eq!(big.len(), 1, "{big:?}");
        let b = &big[0];
        assert_eq!((b.step.as_str(), b.targets, b.target.as_str(), b.mem_mb), ("pack", 1, "6/1/1", 20_000));
        assert_eq!((b.mac.as_str(), b.mac_mem_mb), ("m1", 12_000));
        let st = crate::agent::Status { too_big: big, ..Default::default() };
        let f = crate::agent::flags::too_big(&st);
        assert_eq!(f.len(), 1);
        assert!(f[0].line().starts_with("too-big: pack: target past every Mac that runs it"), "{}", f[0].line());
        assert!(
            f[0].said.contains("6/1/1 needs 19.5 GB of memory") && f[0].said.contains("m1, has 11.7 GB"),
            "{}",
            f[0].said
        );
        // (A step no Mac runs: nothing to weigh it against.)
        measured_offer(&c, "lo", &[("3/1/1", Some((90_000, 100, 2000)))]);
        assert!(c.too_big().iter().all(|b| b.step != "lo"));
    }

    /// Task #1586 review: ten pack targets of 15 GB that reran at twice that (a spread of 2), and
    /// 6/1/1 measured at 20 GB, offered alone.
    fn spread_of_two(c: &Coordinator) {
        let rerun: Vec<(&str, Option<(u64, u64, u64)>)> =
            ["6/2/0", "6/2/1", "6/2/2", "6/2/3", "6/2/4", "6/2/5", "6/2/6", "6/2/7", "6/2/8", "6/2/9"]
                .iter()
                .map(|t| (*t, Some((15_000, 100, 2000))))
                .collect();
        measured_offer(c, "pack", &rerun);
        let twice: Vec<(&str, Option<(u64, u64, u64)>)> =
            rerun.iter().map(|r| (r.0, Some((30_000, 100, 2000)))).collect();
        measured_offer(c, "pack", &twice);
        measured_offer(c, "pack", &[("6/1/1", Some((20_000, 100, 2000)))]);
    }

    /// `worker`'s ask for pack with `mem_mb` free now and `limit_mb` at its best.
    fn limited_ask(worker: &str, mem_mb: u64, limit_mb: u64) -> Ask {
        let cap = Capacity { limit_mb, ..every_ask(worker, "pack", 0, 0).cap.unwrap() };
        Ask { cap: Some(cap), want: 1, ..every_ask(worker, "pack", mem_mb, 10_000) }
    }

    /// Task #1586 review: a measured target is booked at its peak times its step's rerun spread,
    /// at most the most a Mac that runs its step holds for jobs at its best: a spread read off other
    /// targets' reruns (each twice its run before here) never books one whose own peak fits a Mac
    /// past them all, where it would never run again.
    #[test]
    fn a_spread_never_books_a_measured_target_past_every_mac() {
        let (_d, c, w, _clock) = every((0, 0));
        spread_of_two(&c);
        assert_eq!(granted(&w, &limited_ask("m1", 30_000, 30_000)), ["6/1/1"], "booked within m1's 30 GB, not at 40");
        assert!(c.too_big().is_empty(), "{:?}", c.too_big());
    }

    /// Task #1586 confirm review: the lead's own room at its best is its capacity's limit (its ask
    /// is kept without its capacity, `ask_own`), not the memory it has free now: with 42 GB at its
    /// best and 25 GB free, a 20 GB target of a spread of 2 is booked at 40 GB and waits for room,
    /// never packed at its own 20 beside the jobs there to grow past them.
    #[test]
    fn the_leads_own_room_at_its_best_bounds_a_spread() {
        let (_d, c, _w, _clock) = every((0, 0));
        spread_of_two(&c);
        let cap = Capacity {
            at: unix_now(),
            limit_mb: 42_000,
            disk_mb: 10_000,
            cores: 8,
            cores_free: 8,
            ..Default::default()
        };
        c.set_capacity(Some(cap.clone()));
        let own =
            Ask { mem_mb: 25_000, disk_mb: None, cap: Some(cap.clone()), want: 1, ..every_ask("m4", "pack", 0, 0) };
        assert!(c.ask_own(&own, &BTreeSet::new(), 0).is_none(), "booked at 40 GB: not in 25");
        assert!(c.too_big().is_empty(), "within its 42 GB at its best: {:?}", c.too_big());
        let room = Ask { mem_mb: 41_000, ..own };
        assert!(c.ask_own(&room, &BTreeSet::new(), 0).is_some(), "granted once 40 GB is free");
    }

    /// Task #1586 confirm review: the Macs a spread is bounded by are those `too_big` weighs, heard
    /// from lately: while m2 (42 GB at its best) is around, a 20 GB target of a spread of 2 is
    /// booked at 40 GB, past m1's 30; with m2 away, at m1's 30 GB and granted there, not at 40 by
    /// the Mac away, flagged past every Mac.
    #[test]
    fn a_spread_is_bounded_by_the_macs_around() {
        let (_d, c, w, clock) = every((0, 0));
        spread_of_two(&c);
        let m2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        assert!(granted(&m2, &limited_ask("m2", 1_000, 42_000)).is_empty(), "1 GB free now");
        assert!(granted(&w, &limited_ask("m1", 30_000, 30_000)).is_empty(), "booked at 40 GB while m2 is around");
        clock.advance(AROUND + Duration::from_secs(1));
        assert_eq!(granted(&w, &limited_ask("m1", 30_000, 30_000)), ["6/1/1"], "booked within m1's 30 GB");
        assert!(c.too_big().is_empty(), "{:?}", c.too_big());
    }

    /// Task #1501: a target is weighed against each Mac at its best, not its room now: past a busy
    /// member's memory and disk now but within its memory less its floor and its disk with its
    /// jobs' reservations given back, it isn't flagged; past every Mac's best, it is. The lead's
    /// own ask is weighed with its capacity (its ask is kept without it), and an ask bounding no
    /// disk (the lead's own while it runs nothing, a member's that says none) fits any disk, as
    /// packing grants it: what's granted there is never flagged as granted nowhere.
    #[test]
    fn too_big_weighs_each_mac_at_its_best() {
        let (_d, c, w, _clock) = every((0, 0));
        // (m1 busy: 4 GB for a job now, 1 GB of disk; at its best 30 GB, and 6 GB with its jobs'
        // 5 GB reserved given back.)
        let cap = Capacity {
            limit_mb: 30_000,
            disk_mb: 1_000,
            reserved_mb: 5_000,
            ..every_ask("m1", "pack", 0, 0).cap.unwrap()
        };
        let busy = Ask { disk_mb: Some(1_000), cap: Some(cap), ..every_ask("m1", "pack", 4_000, 0) };
        assert!(w.ask(&busy).unwrap().is_none());
        measured_offer(
            &c,
            "pack",
            &[
                ("6/1/1", Some((10_000, 3_000, 2000))),
                ("6/1/2", Some((40_000, 100, 2000))),
                ("6/1/3", Some((1_000, 7_000, 2000))),
            ],
        );
        let big = c.too_big();
        assert_eq!(big.len(), 1, "{big:?}");
        let b = &big[0];
        assert_eq!((b.targets, b.mac.as_str(), b.mac_mem_mb, b.mac_disk_mb), (2, "m1", 30_000, Some(6_000)), "{b:?}");
        assert_eq!((b.target.as_str(), b.mem_mb), ("6/1/2", 40_000), "past its best memory; 6/1/1 within it");

        // (The lead's own, m4: 4 GB for a job now, its disk left out of its ask as it runs nothing;
        // at its best 30 GB, as its capacity says. Kept without its capacity, it was weighed at its
        // 4 GB and fit nothing. Its disk bounds nothing: a target past its capacity's 6 GB fits.)
        let (_d, c, _w, _clock) = every((0, 0));
        measured_offer(&c, "pack", &[("r", Some((10_000, 20_000, 2000)))]);
        let cap = Capacity { at: unix_now(), limit_mb: 30_000, disk_mb: 6_000, cores: 8, ..Default::default() };
        c.set_capacity(Some(cap.clone()));
        let own = Ask { mem_mb: 4_000, disk_mb: None, cap: Some(cap.clone()), ..every_ask("m4", "pack", 0, 0) };
        assert!(c.ask_own(&own, &BTreeSet::new(), 0).is_none(), "4 GB now: not granted");
        assert_eq!(c.too_big(), Vec::new(), "within the lead's best");
        // (Past its best memory: flagged, with its room at best, no disk bound.)
        measured_offer(&c, "pack", &[("r", Some((10_000, 20_000, 2000))), ("r2", Some((31_000, 1_500, 2000)))]);
        let big = c.too_big();
        assert_eq!(big.len(), 1, "{big:?}");
        let b = &big[0];
        assert_eq!((b.target.as_str(), b.mac.as_str(), b.mac_mem_mb, b.mac_disk_mb), ("r2", "m4", 30_000, None));
        let f = crate::agent::flags::too_big(&crate::agent::Status { too_big: big, ..Default::default() });
        assert!(f[0].said.contains("has 29.3 GB of memory and no disk bound for jobs at its best"), "{}", f[0].said);

        // (The review's probe: the lead alone, room for one now, two targets of 20 GB disk past its
        // capacity's 6 GB. One is granted; the other, the same, isn't flagged as granted nowhere.)
        let (_d, c, _w, _clock) = every((0, 0));
        measured_offer(&c, "pack", &[("r", Some((10_000, 20_000, 2000))), ("r2", Some((10_000, 20_000, 2000)))]);
        c.set_capacity(Some(cap.clone()));
        let own = Ask { mem_mb: 12_000, disk_mb: None, cap: Some(cap), want: 1, ..every_ask("m4", "pack", 0, 0) };
        let g = c.ask_own(&own, &BTreeSet::new(), 0).expect("its disk bounds nothing: granted");
        assert!(matches!(&g.work, Granted::Job { targets, .. } if targets.len() == 1), "{:?}", g.work);
        assert_eq!(c.too_big(), Vec::new(), "the one left fits as the one granted did");

        // (A member whose ask says no disk: granted on its memory alone, so weighed so.)
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "pack", &[("h", Some((7_500, 50_000, 2000))), ("h2", Some((7_500, 50_000, 2000)))]);
        let blind = Ask { disk_mb: None, cap: None, want: 1, ..every_ask("m1", "pack", 20_000, 0) };
        assert_eq!(granted(&w, &blind).len(), 1, "granted on its memory");
        assert_eq!(c.too_big(), Vec::new(), "the other fits it the same");
    }

    /// Task #1367: an ask no offer reached the room rule for says so, not the room left: no offer
    /// at all is `Rule::Empty` (no memory or disk figure), the lead's own planned jobs to a member
    /// and a step the Mac doesn't run are `Rule::Away`, named by step; an offer it can take but not
    /// in its room keeps the room's words, also beside offers for other Macs; and a room refusal
    /// never outlives the offers it was of: the plan emptied, the next ask says so, and an ask
    /// refused before any packing (the build paused) or while the plan has no pass lets it go.
    #[test]
    fn an_ask_offered_nothing_says_why_not_the_room() {
        let (_d, c, w, _clock) = every((0, 0));
        let a = every_ask("m1", "pack", 9000, 100_000);
        let held = |c: &Coordinator| c.answers(0)["m1"].last().and_then(|x| x.held.clone());
        let ask = |c: &Coordinator| {
            assert!(w.ask(&a).unwrap().is_none());
            held(c).unwrap()
        };
        // Nothing offered anywhere (the plan offered, its pass set).
        c.offer("p", Vec::new());
        let h = ask(&c);
        assert_eq!((h.rule, h.words.as_str()), (sched::Rule::Empty, sched::EMPTY));
        // The lead's own planned jobs: not a member's, named by step, once each.
        let key = |t: &str| (t.to_string(), "k".to_string(), 0);
        let own = |step: &str, id: &str| Offer {
            step: step.into(),
            targets: vec![key("a")],
            job: Some(id.into()),
            args: Vec::new(),
        };
        c.offer("p", vec![own("inputs", "j1"), own("rail", "j2"), own("pack", "j3"), own("pack", "j4")]);
        let h = ask(&c);
        assert_eq!(h.rule, sched::Rule::Away);
        assert_eq!(h.words, "3 steps offered are the lead's alone: inputs, rail, pack");
        // A step offered to every member that this Mac doesn't run.
        let slope = Offer { step: "slope-hi".into(), targets: vec![key("6/1/1")], job: None, args: Vec::new() };
        c.offer("p", vec![slope.clone()]);
        let h = ask(&c);
        assert_eq!((h.rule, h.words.as_str()), (sched::Rule::Away, "1 step offered isn't one this Mac runs: slope-hi"));
        // An offer it can take but not in its room keeps the room's words, the job named the one
        // that doesn't fit, its need against the room.
        measured_offer(&c, "pack", &[("6/1/1", Some((20_000, 100, 2000)))]);
        let h = ask(&c);
        assert_eq!(h.rule, sched::Rule::Room);
        assert!(
            h.words.starts_with("pack 6/1/1 needs 19.5 GB of memory") && h.words.contains("memory short by"),
            "{h:?}"
        );
        // So too beside work for other Macs: the room refusal isn't hidden.
        let mut both = c.shared.lock().unwrap().offers.clone();
        both.extend([own("rail", "j2"), slope]);
        c.offer("p", both);
        let h = ask(&c);
        assert_eq!(h.rule, sched::Rule::Room, "{h:?}");
        assert!(h.words.starts_with("pack 6/1/1 needs 19.5 GB"), "{h:?}");
        // The plan emptied: the next ask's refusal is the empty plan's, no room figure lingering.
        c.offer("p", Vec::new());
        ask(&c);
        assert_eq!(c.refusals()["m1"], sched::EMPTY);
        // A room refusal let go by an ask refused before any packing (the build paused).
        measured_offer(&c, "pack", &[("6/1/1", Some((20_000, 100, 2000)))]);
        ask(&c);
        assert!(c.refusals()["m1"].contains("GB"), "{:?}", c.refusals());
        c.set_pause(Some(jobrt::control::Pause { mode: jobrt::control::Mode::Freeze, by: "x".into(), at: 1 }), 1);
        assert!(w.ask(&a).is_err() || c.refusals().get("m1").is_none());
        assert!(!c.refusals().contains_key("m1"), "{:?}", c.refusals());
        c.set_pause(None, 2);
        // And by an ask while the plan has no pass: nothing offered, said so.
        ask(&c);
        assert!(c.refusals()["m1"].contains("GB"));
        c.shared.lock().unwrap().pass.clear();
        let h = ask(&c);
        assert_eq!((h.rule, c.refusals()["m1"].as_str()), (sched::Rule::Empty, sched::EMPTY));
    }

    /// Task #1367 review: the lead's state of 13 Nov 2026, plan complete by the coordinator: the
    /// one target offered done under its key, its record not yet read by the plan offering it (task
    /// #1375: a plan under way as its job ended), said so, else no offer at all (said complete by the
    /// lead's status: flags::nothing_words); never the room.
    #[test]
    fn a_done_plan_says_its_targets_are_done_not_the_room() {
        let (_d, c, w, _clock) = every((0, 0));
        let a = every_ask("m1", "available", 24_000, 50_000);
        let o = Offer {
            step: "available".into(),
            targets: vec![("terrain".into(), "k".into(), 0)],
            job: None,
            args: Vec::new(),
        };
        c.offer("p", vec![o]);
        c.shared.lock().unwrap().done.insert(("available".into(), "terrain".into()), "k".into());
        assert!(w.ask(&a).unwrap().is_none());
        assert_eq!(c.refusals()["m1"], "nothing offered is free to take: 1 done (its record not read yet)");
        c.offer("p", Vec::new());
        assert!(w.ask(&a).unwrap().is_none());
        assert_eq!(c.refusals()["m1"], sched::EMPTY);
    }

    /// Task #1378: a member's job's target held done at its hand-off (the pooled route: the
    /// member journals the entry itself), its hand-off then refused by the lead's merge (`merged`):
    /// no longer said done, nor kept out of the forecast's work to come, and granted at the next
    /// ask; work the merge passed over under another key than the one held is let go alone, never
    /// one done under the key it holds.
    #[test]
    fn a_refused_hand_offs_target_is_no_longer_said_done() {
        let (_d, c, w, _clock) = every((0, 0));
        c.set_epoch(1);
        let a = every_ask("m1", "available", 24_000, 50_000);
        let o = Offer {
            step: "available".into(),
            targets: vec![("terrain".into(), "k".into(), 0)],
            job: None,
            args: Vec::new(),
        };
        c.offer("p", vec![o]);
        let g = w.ask(&a).unwrap().expect("granted");
        let done = Some(("available".to_string(), vec![("terrain".to_string(), "k".to_string())]));
        let h = Handoff { done, ..Default::default() };
        w.done(&Done { lease: g.lease, handoff: Some(h), journaled: true, ..Default::default() }).unwrap();
        let work = crate::agent::jobs::Work { step: "available".into(), targets: vec![("terrain".into(), "k".into())] };
        assert_eq!(crate::agent::forecast::unread(&c.done_unread(), [&work]).len(), 1);
        assert!(w.ask(&a).unwrap().is_none());
        assert_eq!(c.refusals()["m1"], "nothing offered is free to take: 1 done (its record not read yet)");
        let again = |k: &str, refused: Option<&str>| crate::pool::records::Again {
            member: "m-000000000000000b".into(),
            job: jobrt::jobid::JobId { epoch: 1, n: g.lease },
            step: "available".into(),
            targets: vec![("terrain".into(), k.into())],
            refused: refused.map(str::to_string),
        };
        c.merged(&[], &[again("k-older", None)]);
        assert_eq!(c.done_unread().len(), 1, "passed over under another key: the one held kept");
        let other = crate::pool::records::Again { step: "pack".into(), ..again("k", None) };
        c.merged(&[], &[other]);
        assert_eq!(c.done_unread().len(), 1, "another step's: the one held kept");
        c.merged(&[], &[again("k", Some("writes outside its step's names"))]);
        assert!(c.done_unread().is_empty() && crate::agent::forecast::unread(&c.done_unread(), [&work]).is_empty());
        assert!(w.ask(&a).unwrap().is_some(), "granted again: one refusal alone holds nothing (task #1384)");
        let h: Vec<_> = c.history_since(0).into_iter().filter(|e| e.kind == "refused").collect();
        assert!(h.len() == 1 && h[0].note == "writes outside its step's names", "{h:?}");
        assert_eq!(h[0].worker.as_deref(), Some("m1"), "the Mac its job ran on");
    }

    /// Task #1384: a target whose hand-off the lead's merge refuses every time is held from the
    /// worker it was refused from from its second refusal in a row on (one alone may be a
    /// one-off), longer with each after (an hour, then two), the worker found by its done entry,
    /// else its "done" event in the history; refused twice it's in the status's
    /// `handoffs_refused` and flagged ("refused"), till a page's retry or a merged hand-off of it.
    /// And a job's refusal never lets go of the done entry a later job of the same target made at
    /// the same key (its own hand-off still to merge).
    #[test]
    fn a_hand_off_refused_every_time_backs_off_and_is_flagged() {
        let (_d, c, w, _clock) = every((0, 0));
        c.set_epoch(1);
        let offer = |k: &str| Offer {
            step: "available".into(),
            targets: vec![("terrain".into(), k.into(), 0)],
            job: None,
            args: Vec::new(),
        };
        c.offer("p", vec![offer("k")]);
        let refused = |g: &Grant| crate::pool::records::Again {
            member: "m-000000000000000b".into(),
            job: jobrt::jobid::JobId { epoch: 1, n: g.lease },
            step: "available".into(),
            targets: vec![("terrain".into(), "k".into())],
            refused: Some("writes outside its step's names".into()),
        };
        let w2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        let hand_off = |w: &client::Client, g: &Grant| {
            let done = Some(("available".to_string(), vec![("terrain".to_string(), "k".to_string())]));
            let h = Handoff { done, ..Default::default() };
            w.done(&Done { lease: g.lease, handoff: Some(h), journaled: true, ..Default::default() }).unwrap();
        };
        let failed = |worker: &str| {
            let s = c.shared.lock().unwrap();
            s.failed.get(&(worker.to_string(), cost_key("available", "terrain"))).map(|f| f.1)
        };
        let status = || crate::agent::Status { handoffs_refused: c.handoffs_refused(), ..Default::default() };
        let (a1, a2) = (every_ask("m1", "available", 24_000, 50_000), every_ask("m2", "available", 24_000, 50_000));
        // Refused once: counted, nothing held, not flagged.
        let g1 = w.ask(&a1).unwrap().expect("granted");
        hand_off(&w, &g1);
        c.merged(&[], &[refused(&g1)]);
        assert_eq!(failed("m1"), None, "one refusal alone holds nothing");
        assert_eq!(status().handoffs_refused.len(), 1);
        assert!(crate::agent::flags::refused(&status(), unix_now()).is_empty(), "once: not flagged");
        // Refused again on m2, its done entry let go first (a plan offering it at another key):
        // its worker by its "done" event; held from m2 an hour, and flagged.
        let g2 = w2.ask(&a2).unwrap().expect("granted");
        hand_off(&w2, &g2);
        c.offer("p", vec![offer("k2")]);
        c.offer("p", vec![offer("k")]);
        assert!(c.done_unread().is_empty());
        c.merged(&[], &[refused(&g2)]);
        assert_eq!(failed("m2"), Some(1), "twice in a row: an hour");
        assert!(w2.ask(&a2).unwrap().is_none(), "m2 held");
        assert_eq!(
            c.refusals()["m2"],
            "nothing offered is free to take: 1 in backoff after failing or being refused here"
        );
        let st = status();
        assert_eq!(st.handoffs_refused[0].times, 2);
        let f = crate::agent::flags::refused(&st, unix_now());
        assert!(f.len() == 1 && f[0].kind == "refused" && f[0].mac == "m2", "{f:?}");
        let line = f[0].line();
        assert!(
            line.starts_with("refused: available: 1 target's hand-off refused 2 times in a row or more (terrain ×2)"),
            "{line}"
        );
        assert!(line.contains("writes outside its step's names"), "{line}");
        // m1, not held, takes it; a refusal of the first job told again leaves g3's done entry, at
        // the same key, and holds m1 two hours (the third in a row).
        let g3 = w.ask(&a1).unwrap().expect("m1 not held");
        hand_off(&w, &g3);
        c.merged(&[], &[refused(&g1)]);
        assert_eq!(c.done_unread().len(), 1, "a later job's done entry kept");
        assert_eq!(failed("m1"), Some(2));
        // A page's retry: the hold and the count both gone.
        c.clear_failed(Some("available"), "terrain", "a test");
        assert!(failed("m1").is_none() && c.handoffs_refused().is_empty());
        // Refused once more, then g3's hand-off merged: its target's refusals end.
        c.merged(&[], &[refused(&g1)]);
        assert_eq!(failed("m1"), None, "counted afresh after the retry");
        let done =
            [("e".to_string(), "m-000000000000000b".to_string(), "available".to_string(), vec!["terrain".to_string()])];
        c.merged(&done, &[]);
        assert!(c.handoffs_refused().is_empty());
    }

    /// Task #1384: a refused job with no done entry nor lease left is held from the Mac its "end"
    /// event names: a lead's own job of a lead before this one (moved by hand) holds that Mac,
    /// never this one.
    #[test]
    fn a_refused_job_known_by_its_history_alone_holds_the_mac_it_ran_on() {
        let (_d, c, _w, _clock) = every((0, 0));
        c.set_epoch(1);
        let job = jobrt::jobid::JobId { epoch: 1, n: 77 };
        let e = history::Event {
            worker: Some("old-lead #2".into()),
            job: Some(job),
            step: Some("pack".into()),
            targets: vec!["6/1/1".into()],
            ok: Some(true),
            ..history::Event::new("end")
        };
        c.note(e);
        let refused = crate::pool::records::Again {
            member: "m-00000000000000aa".into(),
            job,
            step: "pack".into(),
            targets: vec![("6/1/1".into(), "k".into())],
            refused: Some("a bad content name".into()),
        };
        c.merged(&[], &[refused.clone()]);
        c.merged(&[], &[refused]);
        let s = c.shared.lock().unwrap();
        let held: Vec<&String> = s.failed.keys().map(|(w, _)| w).collect();
        assert_eq!(held, ["old-lead"], "the Mac its end names, not this one ({})", c.me);
        assert_eq!(s.handoffs_refused[&("pack".to_string(), "6/1/1".to_string())].mac, "old-lead");
    }

    /// Task #1447: the failures' backoff is the pool's settings (jobrt::backoff), taken as asked:
    /// by default an hour, doubling to 32 h; set, from its start doubling to its ceiling, which the
    /// failures are forgotten at too, and the forecast's state carries it.
    #[test]
    fn the_backoff_holds_as_its_settings_say() {
        let (_d, c, _w, clock) = every((0, 0));
        let key = ("m1".to_string(), cost_key("pack", "6/1/1"));
        let mut s = c.shared.lock().unwrap();
        let t0 = s.now();
        // (Whether pack 6/1/1 is kept from m1 `h` hours after its `n`th failure in a row.)
        let holds = |s: &mut Shared, n: u32, h: f64| {
            s.failed.insert(key.clone(), (t0, n));
            s.backoff("m1", "pack", "6/1/1", t0 + Duration::from_secs_f64(h * 3600.0))
        };
        assert!(holds(&mut s, 1, 0.9) && !holds(&mut s, 1, 1.1), "an hour");
        assert!(holds(&mut s, 2, 1.9) && !holds(&mut s, 2, 2.1), "two");
        assert!(holds(&mut s, 6, 31.9) && !holds(&mut s, 6, 32.1), "32 h");
        assert!(holds(&mut s, 40, 31.9) && !holds(&mut s, 40, 32.1), "32 h at most");
        let set = |s: &mut Shared, name: &str, v: f64| {
            let a = asks::SettingAsk { name: name.into(), value: v.into(), by: "t".into(), at: unix_now() };
            take_ask(s, &asks::Ask::Setting(a)).unwrap();
        };
        set(&mut s, "backoff-start-hours", 0.5);
        assert!(holds(&mut s, 1, 0.4) && !holds(&mut s, 1, 0.6), "half an hour, as set");
        assert!(holds(&mut s, 7, 31.9) && !holds(&mut s, 7, 32.1), "doubling to the default ceiling");
        set(&mut s, "backoff-ceiling-hours", 3.0);
        assert!(holds(&mut s, 2, 0.9) && !holds(&mut s, 2, 1.1));
        assert!(holds(&mut s, 4, 2.9) && !holds(&mut s, 4, 3.1), "3 h at most, as set");
        // (Out of its range: refused, the setting as it was.)
        let a = asks::SettingAsk { name: "backoff-ceiling-hours".into(), value: 500.into(), by: "t".into(), at: 0 };
        assert!(take_ask(&mut s, &asks::Ask::Setting(a)).is_err());
        assert_eq!(s.fail_hold.ceiling_h, 3.0);
        // Forgotten at the ceiling, not at 32 h.
        s.failed.insert(key.clone(), (t0, 1));
        drop(s);
        assert_eq!(
            c.sched_state().fail_hold,
            jobrt::backoff::Backoff { start_h: 0.5, ceiling_h: 3.0, ..Default::default() }
        );
        clock.advance(Duration::from_secs(3 * 3600 + 60));
        c.expire();
        assert!(c.shared.lock().unwrap().failed.is_empty(), "forgotten past the ceiling");
    }

    /// Task #1447: a lead's restart over the same history holds the same targets against the same
    /// workers and keeps the hand-offs' refusals in a row (so the refused flag stays): failures
    /// and refusals counted again from its "fail", "done", "end", "refused" and "merged" events.
    #[test]
    fn a_lead_restart_keeps_the_holds_and_refusals_its_history_says() {
        let (d, c, w, _clock) = every((0, 0));
        c.set_epoch(1);
        let offer = |step: &str, t: &str| Offer {
            step: step.into(),
            targets: vec![(t.into(), "k".into(), 0)],
            job: None,
            args: Vec::new(),
        };
        c.offer("p", vec![offer("available", "terrain"), offer("pack", "6/1/1")]);
        let member = "m-000000000000000b";
        let refused = |job: jobrt::jobid::JobId, t: &str| crate::pool::records::Again {
            member: member.into(),
            job,
            step: "available".into(),
            targets: vec![(t.into(), "k".into())],
            refused: Some("writes outside its step's names".into()),
        };
        let job = |g: &Grant| jobrt::jobid::JobId { epoch: 1, n: g.lease };
        let hand_off = |g: &Grant| {
            let done = Some(("available".to_string(), vec![("terrain".to_string(), "k".to_string())]));
            let h = Handoff { done, ..Default::default() };
            w.done(&Done { lease: g.lease, handoff: Some(h), journaled: true, ..Default::default() }).unwrap();
        };
        // Refused twice in a row from m1: counted, and m1 held an hour.
        let a1 = every_ask("m1", "available", 24_000, 50_000);
        for _ in 0..2 {
            let g = w.ask(&a1).unwrap().expect("granted");
            hand_off(&g);
            c.merged(&[], &[refused(job(&g), "terrain")]);
        }
        // m2 fails pack 6/1/1: held from it.
        let w2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        let g = w2.ask(&every_ask("m2", "pack", 24_000, 50_000)).unwrap().expect("granted");
        w2.fail(g.lease, "boom", None).unwrap();
        // A refusal a merged hand-off of its target ended (the merge's jobs in the file alone).
        let gone = jobrt::jobid::JobId { epoch: 1, n: 900 };
        c.merged(&[], &[refused(gone, "gone")]);
        let done = [("e".to_string(), member.to_string(), "available".to_string(), vec!["gone".to_string()])];
        c.note(crate::pubtimes::merged_event(&done));
        c.merged(&done, &[]);
        // This lead's own job that failed after one of its two targets: the other held from it, as
        // `finish_failed` holds it; one a "done" ended (its lead moved) is that one's.
        let own = |n: u64, ended: bool| {
            let job = jobrt::jobid::JobId { epoch: 1, n };
            let ev = |kind: &str, targets: &[&str]| history::Event {
                worker: Some("m4".into()),
                job: Some(job),
                step: Some("pack".into()),
                targets: targets.iter().map(|t| t.to_string()).collect(),
                ..history::Event::new(kind)
            };
            c.note(ev("lease", &["6/2/1", &format!("6/2/{n}")]));
            c.note(history::Event { ok: Some(false), held: true, ..ev("end", &["6/2/1"]) });
            if ended {
                c.note(history::Event { ok: Some(true), ..ev("done", &["6/2/1"]) });
            }
        };
        own(7, false);
        own(8, true);
        let kept = |c: &Coordinator| {
            let s = c.shared.lock().unwrap();
            let failed: Vec<(String, String, u32)> =
                s.failed.iter().map(|((w, k), (_, n))| (w.clone(), k.clone(), *n)).collect();
            let refused: Vec<(String, String, u32, String, String)> = s
                .handoffs_refused
                .values()
                .map(|r| (r.step.clone(), r.target.clone(), r.times, r.mac.clone(), r.why.clone()))
                .collect();
            (failed, refused)
        };
        let (failed, refused) = kept(&c);
        assert_eq!(
            failed,
            [("m1".to_string(), cost_key("available", "terrain"), 1), ("m2".to_string(), cost_key("pack", "6/1/1"), 1)]
        );
        assert_eq!(refused.len(), 1);
        c.stop();
        let (b, _) = start_for_test(&d.path().join("coord"), "m4", "");
        let (failed_after, refused_after) = kept(&b);
        let own_hold = ("m4".to_string(), cost_key("pack", "6/2/7"), 1);
        assert_eq!(failed_after, [failed.clone(), vec![own_hold]].concat(), "the same holds, and the own job's");
        assert_eq!(refused_after, refused, "the refusals in a row kept, the merged one's ended");
        let s = b.shared.lock().unwrap();
        let now = s.now();
        assert!(s.backoff("m1", "available", "terrain", now) && s.backoff("m2", "pack", "6/1/1", now));
        assert!(s.backoff("m4", "pack", "6/2/7", now) && !s.backoff("m4", "pack", "6/2/8", now));
        drop(s);
        let st = crate::agent::Status { handoffs_refused: b.handoffs_refused(), ..Default::default() };
        let f = crate::agent::flags::refused(&st, unix_now());
        assert!(f.len() == 1 && f[0].kind == "refused", "still flagged after the restart: {f:?}");
    }

    /// Task #1567 (unit job 1078 failed on 6/5/18, and all 8 targets its lease hadn't finished were
    /// held on the mini an hour): a failed job holds against its Mac only the targets it failed on,
    /// the lead's own ("end") and a member's ("fail", and a "done" that failed), live and again on
    /// a restart from the history; one naming none (an older app's, an event before them) every
    /// target not done, as before.
    #[test]
    fn a_failed_job_holds_only_the_targets_it_failed_on_live_and_after_a_restart() {
        let (d, c, w, _clock) = every((0, 0));
        c.set_epoch(1);
        let me = c.me.clone();
        let ts = |n: u32| -> Vec<(String, String)> { (1..=3).map(|i| (format!("6/{n}/{i}"), "k".into())).collect() };
        let names = |v: &[&str]| -> Vec<String> { v.iter().map(|t| t.to_string()).collect() };
        // (Granted as an ask grants: its lease and its "lease" event.)
        let grant = |worker: &str, targets: &[(String, String)]| {
            let mut s = c.shared.lock().unwrap();
            let (now, unix) = (s.now(), s.wall_s());
            let id = s.leases.grant_at(worker, Work::Job { step: "pack".into(), targets: targets.to_vec() }, now, unix);
            let job = s.leases.job_of(id);
            s.history.add(history::Event {
                worker: Some(worker.into()),
                job,
                step: Some("pack".into()),
                targets: targets.iter().map(|t| t.0.clone()).collect(),
                ..history::Event::new("lease")
            });
            (id, job)
        };
        // (The lead's own job's end, as its agent notes it: crate::agent's `note_end`.)
        let own_end = |job, done: &[&str], failed: &[&str]| {
            c.note(history::Event {
                worker: Some(me.clone()),
                job,
                step: Some("pack".into()),
                targets: names(done),
                ok: Some(false),
                held: true,
                failed: names(failed),
                ..history::Event::new("end")
            });
        };
        // The lead's own, 6/1/3 done, failed on 6/1/1; one naming none.
        let (id, job) = grant(&me, &ts(1));
        c.finish_failed(id, &ts(1)[2..], &names(&["6/1/1"]), "");
        own_end(job, &["6/1/3"], &["6/1/1"]);
        let (id, job) = grant(&me, &ts(2));
        c.finish_failed(id, &[], &[], "");
        own_end(job, &[], &[]);
        // m2's: one failed on 6/3/2, one that handed 6/4/1 off and failed on 6/4/3; m3's naming none.
        let w2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        let (id, _) = grant("m2", &ts(3));
        w2.end_with(&Fail { lease: id, error: "boom".into(), failed_on: names(&["6/3/2"]), ..Default::default() })
            .unwrap();
        let (id, _) = grant("m2", &ts(4));
        let h = Handoff { done: Some(("pack".into(), ts(4)[..1].to_vec())), ..Default::default() };
        let d4 = Done {
            lease: id,
            handoff: Some(h),
            journaled: true,
            failed: true,
            failed_on: names(&["6/4/3"]),
            ..Default::default()
        };
        assert_eq!(w2.done(&d4).unwrap(), client::Handed::Taken);
        let w3 = client::Client::at(w.urls(), c.contact.token.clone(), "m3");
        let (id, _) = grant("m3", &ts(5));
        w3.fail(id, "boom", None).unwrap();
        let held = |c: &Coordinator| -> BTreeSet<(String, String)> {
            c.shared.lock().unwrap().failed.keys().cloned().collect()
        };
        let key = |w: &str, t: &str| (w.to_string(), cost_key("pack", t));
        let want: BTreeSet<_> = [
            key(&me, "6/1/1"),
            key(&me, "6/2/1"),
            key(&me, "6/2/2"),
            key(&me, "6/2/3"),
            key("m2", "6/3/2"),
            key("m2", "6/4/3"),
            key("m3", "6/5/1"),
            key("m3", "6/5/2"),
            key("m3", "6/5/3"),
        ]
        .into();
        assert_eq!(held(&c), want, "live");
        // (Each member's event says what it held.)
        let failed_of = |kind: &str| -> Vec<Vec<String>> {
            c.history().iter().filter(|e| e.kind == kind).map(|e| e.failed.clone()).collect()
        };
        assert_eq!(failed_of("fail"), [names(&["6/3/2"]), Vec::new()]);
        assert_eq!(failed_of("done"), [names(&["6/4/3"])]);
        c.stop();
        let (b, _) = start_for_test(&d.path().join("coord"), &me, "");
        assert_eq!(held(&b), want, "the same after a restart");
    }

    /// A lease of pack's `targets` granted to `worker` as an ask grants it, its "lease" event too.
    fn grant_pack(c: &Coordinator, worker: &str, targets: &[&str]) -> (u64, Option<jobrt::jobid::JobId>) {
        let mut s = c.shared.lock().unwrap();
        let (now, unix) = (s.now(), s.wall_s());
        let work =
            Work::Job { step: "pack".into(), targets: targets.iter().map(|t| (t.to_string(), "k".into())).collect() };
        let id = s.leases.grant_at(worker, work, now, unix);
        let job = s.leases.job_of(id);
        s.history.add(history::Event {
            worker: Some(worker.into()),
            job,
            step: Some("pack".into()),
            targets: targets.iter().map(|t| t.to_string()).collect(),
            ..history::Event::new("lease")
        });
        (id, job)
    }

    /// A job of pack's `targets` done well on `worker`, as its "done" notes it.
    fn did_pack(c: &Coordinator, worker: &str, targets: &[&str]) {
        c.note(history::Event {
            worker: Some(worker.into()),
            step: Some("pack".into()),
            targets: targets.iter().map(|t| t.to_string()).collect(),
            ok: Some(true),
            ..history::Event::new("done")
        });
    }

    /// Whether pack is kept whole from `worker` (a target of it no failure held).
    fn braked_on_pack(c: &Coordinator, worker: &str) -> bool {
        let s = c.shared.lock().unwrap();
        let now = s.now();
        s.backoff(worker, "pack", "6/9/9", now)
    }

    /// A member's failed job of pack over `targets` told as its agent tells it, by
    /// "/work/fail" (`done` none) or by "/work/done" failed (those `done` handed off),
    /// `excused` (`Fail::excused`) or not.
    fn member_fails(c: &Coordinator, w: &client::Client, worker: &str, targets: &[&str], done: usize, excused: &str) {
        let (id, _) = grant_pack(c, worker, targets);
        if done == 0 {
            let f = Fail { lease: id, error: "its disk is full".into(), excused: excused.into(), ..Default::default() };
            w.end_with(&f).unwrap();
            return;
        }
        let did = targets[..done].iter().map(|t| (t.to_string(), "k".into())).collect();
        let d = Done {
            lease: id,
            handoff: Some(Handoff { done: Some(("pack".into(), did)), ..Default::default() }),
            journaled: true,
            failed: true,
            excused: excused.into(),
            ..Default::default()
        };
        assert_eq!(w.done(&d).unwrap(), client::Handed::Taken);
    }

    /// Task #1514 review: a member's job paused after some of its lease's targets, its "done" well
    /// naming those, is marked `partial` in the history (its time the whole run's: no measure of
    /// theirs, crate::agent::forecast::ended); one that did all its lease's is not, nor a failed one.
    #[test]
    fn a_members_job_done_with_some_of_its_targets_is_partial() {
        let (_d, c, w, _clock) = every((0, 0));
        c.set_epoch(1);
        let w2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        let done = |targets: &[&str], did: usize, failed: bool| {
            let (id, _) = grant_pack(&c, "m2", targets);
            let did = targets[..did].iter().map(|t| (t.to_string(), "k".into())).collect();
            let d = Done {
                lease: id,
                handoff: Some(Handoff { done: Some(("pack".into(), did)), ..Default::default() }),
                journaled: true,
                failed,
                ..Default::default()
            };
            assert_eq!(w2.done(&d).unwrap(), client::Handed::Taken);
            let e = c.history().iter().rev().find(|e| e.kind == "done").cloned().unwrap();
            (e.partial, e.ok)
        };
        assert_eq!(done(&["6/1/1", "6/1/2"], 1, false), (true, Some(true)), "paused after one of two");
        assert_eq!(done(&["6/2/1", "6/2/2"], 2, false), (false, Some(true)), "all of them");
        assert_eq!(done(&["6/3/1", "6/3/2"], 1, true), (false, Some(false)), "failed: no measure anyway");
    }

    /// Task #1567 review: a Mac failing one job of a step after another, whatever targets each
    /// failed on (a fault of its own: its disk, the NAS from it), those targets built well on
    /// another Mac since, is braked on the step: past `step-brake-jobs` (3) failed within
    /// `step-brake-minutes` (120), told by "/work/fail" or by "/work/done" failed, the whole step
    /// is kept from it as a failed target is, said in the history ("brake") and in why its asks
    /// get none; again after a restart; a page's retry of a target of the step, of any step, lets
    /// it go, then and after a restart.
    #[test]
    fn a_mac_failing_job_after_job_of_a_step_is_braked_on_it() {
        let (d, c, w, _clock) = every((0, 0));
        c.set_epoch(1);
        let w2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        member_fails(&c, &w2, "m2", &["6/1/1"], 0, "");
        member_fails(&c, &w2, "m2", &["6/1/2"], 0, "");
        member_fails(&c, &w2, "m2", &["6/2/1", "6/1/3"], 1, "");
        assert!(!braked_on_pack(&c, "m2"), "three failed jobs, their targets built nowhere else: theirs alone held");
        did_pack(&c, "m3", &["6/1/1", "6/1/2"]);
        assert!(!braked_on_pack(&c, "m2"), "two counted");
        did_pack(&c, "m3", &["6/1/3"]);
        assert!(braked_on_pack(&c, "m2"), "the third, a \"done\" failed, counted: the whole step held");
        let said = "pack kept from m2 after 3 of its jobs failed here within 120 min (step-brake-jobs, step-brake-minutes), for 1 h 0 min";
        let notes: Vec<String> = c.history().iter().filter(|e| e.kind == "brake").map(|e| e.note.clone()).collect();
        assert_eq!(notes, [said]);
        c.offer(
            "p",
            vec![Offer {
                step: "pack".into(),
                targets: vec![("6/9/9".into(), "k 6/9/9".into(), 0)],
                job: None,
                args: Vec::new(),
            }],
        );
        assert!(w2.ask(&every_ask("m2", "pack", 24_000, 50_000)).unwrap().is_none());
        let why = c.refusals()["m2"].clone();
        assert!(why.contains("pack kept from this Mac after 3 of its jobs failed here within 120 min"), "{why}");
        c.stop();
        let (b, _) = start_for_test(&d.path().join("coord"), &c.me, "");
        assert!(braked_on_pack(&b, "m2"), "again after a restart");
        b.clear_failed(None, "6/1/1", "a test");
        assert!(!braked_on_pack(&b, "m2"), "a page's retry of a target of it, of any step, lets it go");
        b.stop();
        let (b, _) = start_for_test(&d.path().join("coord"), &c.me, "");
        assert!(!braked_on_pack(&b, "m2"), "and after a restart");
    }

    /// Task #1567 review: the lead's own jobs of a step failing one after another (its "end" that
    /// held, `finish_failed`) brake it on the step as a member's do, live and after a restart; a
    /// page's retry of the step between forgets those not counted yet.
    #[test]
    fn the_lead_s_own_failing_jobs_brake_it_on_their_step() {
        let (d, c, _w, _clock) = every((0, 0));
        c.set_epoch(1);
        let me = c.me.clone();
        let fail_all = |ts: [&str; 3]| {
            for t in ts {
                let (id, job) = grant_pack(&c, &me, &[t]);
                c.finish_failed(id, &[], &[], "");
                c.note(history::Event {
                    worker: Some(me.clone()),
                    job,
                    step: Some("pack".into()),
                    ok: Some(false),
                    held: true,
                    ..history::Event::new("end")
                });
            }
            did_pack(&c, "m3", &ts);
        };
        let first = ["6/1/1", "6/1/2", "6/1/3"];
        for t in first {
            let (id, job) = grant_pack(&c, &me, &[t]);
            c.finish_failed(id, &[], &[], "");
            c.note(history::Event {
                worker: Some(me.clone()),
                job,
                step: Some("pack".into()),
                ok: Some(false),
                held: true,
                ..history::Event::new("end")
            });
        }
        c.clear_failed(Some("pack"), "6/1/1", "a test");
        did_pack(&c, "m3", &first);
        assert!(!braked_on_pack(&c, &me), "a retry between: forgotten, not counted");
        fail_all(["6/2/1", "6/2/2", "6/2/3"]);
        // (Braked once: the first three, forgotten, never braked it.)
        let brakes =
            |c: &Coordinator| c.shared.lock().unwrap().failed.get(&(me.clone(), sched::brake_key("pack"))).map(|e| e.1);
        assert!(braked_on_pack(&c, &me), "live");
        assert_eq!(brakes(&c), Some(1));
        c.stop();
        let (b, _) = start_for_test(&d.path().join("coord"), &me, "");
        assert!(braked_on_pack(&b, &me), "after a restart");
        assert_eq!(brakes(&b), Some(1), "after a restart");
    }

    /// Task #1567 review: a brake is for a faulty Mac, not a faulty step or data (a server's
    /// outage, targets failing wherever they run): a Mac's failed job counts only once every
    /// target it was held on is built well on another Mac since, not on the Mac itself; three
    /// bad targets failing on every Mac while the step's others go well brake none. The last Mac
    /// a step goes well on isn't braked, its fellows braked; a failure that isn't its Mac's
    /// (`Fail::excused`: z6 tiles set aside alone, a memory-guard stop) counts nothing; each so
    /// after a restart too.
    #[test]
    fn a_brake_is_for_a_mac_s_fault_not_its_step_s() {
        let (d, c, w, _clock) = every((0, 0));
        c.set_epoch(1);
        let at = |m: &str| client::Client::at(w.urls(), c.contact.token.clone(), m);
        let macs = ["m2", "m3", "m4"];
        // (Three bad targets, failing on every Mac, the others going well on each.)
        for (i, m) in macs.iter().enumerate() {
            let wm = at(m);
            for t in ["6/1/1", "6/1/2", "6/1/3"] {
                member_fails(&c, &wm, m, &[t], 0, "");
            }
            did_pack(&c, m, &[&format!("6/7/{i}")]);
        }
        assert!(macs.iter().all(|m| !braked_on_pack(&c, m)), "the targets' fault: no Mac braked");
        // (m5's failed targets built well since on m5 alone: not counted.)
        let w5 = at("m5");
        for t in ["6/2/1", "6/2/2", "6/2/3"] {
            member_fails(&c, &w5, "m5", &[t], 0, "");
        }
        did_pack(&c, "m5", &["6/2/1", "6/2/2", "6/2/3"]);
        assert!(!braked_on_pack(&c, "m5"), "built on the Mac that failed them");
        // (m6's, two targets each, counted once both are built elsewhere.)
        let w6 = at("m6");
        for ts in [["6/3/1", "6/3/2"], ["6/3/3", "6/3/4"], ["6/3/5", "6/3/6"]] {
            member_fails(&c, &w6, "m6", &ts, 0, "");
        }
        did_pack(&c, "m2", &["6/3/1", "6/3/3", "6/3/5"]);
        assert!(!braked_on_pack(&c, "m6"), "half of what each was held on built: none counted");
        did_pack(&c, "m2", &["6/3/2", "6/3/4", "6/3/6"]);
        assert!(braked_on_pack(&c, "m6"), "all built elsewhere: its own fault");
        c.stop();
        let (b, _) = start_for_test(&d.path().join("coord"), &c.me, "");
        let braked: Vec<bool> = ["m2", "m3", "m4", "m5", "m6"].iter().map(|m| braked_on_pack(&b, m)).collect();
        assert_eq!(braked, [false, false, false, false, true], "the same after a restart");
        b.stop();
        // (Two Macs: m2 braked; m3 then, its one fellow braked, isn't; m4's failures excused.)
        let (d, c, w, _clock) = every((0, 0));
        c.set_epoch(1);
        let at = |m: &str| client::Client::at(w.urls(), c.contact.token.clone(), m);
        let (w2, w3, w4) = (at("m2"), at("m3"), at("m4"));
        for t in ["6/2/1", "6/2/2", "6/2/3"] {
            member_fails(&c, &w2, "m2", &[t], 0, "");
        }
        did_pack(&c, "m3", &["6/2/1", "6/2/2", "6/2/3"]);
        assert!(braked_on_pack(&c, "m2"));
        for t in ["6/3/1", "6/3/2", "6/3/3"] {
            member_fails(&c, &w3, "m3", &[t], 0, "");
        }
        did_pack(&c, "m2", &["6/3/1", "6/3/2", "6/3/3"]);
        assert!(!braked_on_pack(&c, "m3"), "the last Mac it went well on, not braked");
        for (t, why) in [("6/4/1", SOURCE_DOWN), ("6/4/2", SQUEEZED), ("6/4/3", SOURCE_DOWN)] {
            member_fails(&c, &w4, "m4", &[t], 0, why);
        }
        did_pack(&c, "m3", &["6/4/1", "6/4/2", "6/4/3"]);
        assert!(!braked_on_pack(&c, "m4"), "excused, nothing counted");
        let excused: Vec<String> = c
            .history()
            .iter()
            .filter(|e| e.kind == "fail" && !e.excused.is_empty())
            .map(|e| e.excused.clone())
            .collect();
        assert_eq!(excused, [SOURCE_DOWN, SQUEEZED, SOURCE_DOWN], "said on their events");
        c.stop();
        let (b, _) = start_for_test(&d.path().join("coord"), &c.me, "");
        let braked: Vec<bool> = ["m2", "m3", "m4"].iter().map(|m| braked_on_pack(&b, m)).collect();
        assert_eq!(braked, [true, false, false], "the same after a restart");
    }

    /// Task #1447 review: a page's retry (`clear_failed`) is in the history, so a restarted lead
    /// forgets what it forgot: a target retried of its step and one retried of any step come back
    /// neither held nor refused in a row; another target stays held.
    #[test]
    fn a_page_s_retry_holds_across_a_lead_restart() {
        let (d, c, w, _clock) = every((0, 0));
        c.set_epoch(1);
        let offer = |step: &str, t: &str| Offer {
            step: step.into(),
            targets: vec![(t.into(), "k".into(), 0)],
            job: None,
            args: Vec::new(),
        };
        c.offer("p", vec![offer("pack", "6/1/1"), offer("pack", "6/1/2"), offer("pack", "6/1/3")]);
        let w2 = client::Client::at(w.urls(), c.contact.token.clone(), "m2");
        // (Each failed in turn: one held, the next ask is granted the next.)
        for _ in 0..3 {
            let g = w2.ask(&every_ask("m2", "pack", 24_000, 50_000)).unwrap().expect("granted");
            w2.fail(g.lease, "boom", None).unwrap();
        }
        // (m3 builds them well: m2's failures were its own, toward its brake.)
        did_pack(&c, "m3", &["6/1/1", "6/1/2", "6/1/3"]);
        let refused = crate::pool::records::Again {
            member: "m-000000000000000b".into(),
            job: jobrt::jobid::JobId { epoch: 1, n: 900 },
            step: "pack".into(),
            targets: vec![("6/1/2".into(), "k".into())],
            refused: Some("writes outside its step's names".into()),
        };
        c.merged(&[], &[refused]);
        // (Three failed jobs of the step on m2, m3 building them well, brake it there too: sched::Brakes.)
        assert_eq!(c.shared.lock().unwrap().failed.len(), 4, "all three failed on m2, and its brake");
        assert_eq!(c.shared.lock().unwrap().handoffs_refused.len(), 1);
        assert_eq!(c.clear_failed(Some("pack"), "6/1/1", "a test"), 2, "the target and its step's brake");
        assert_eq!(c.clear_failed(None, "6/1/2", "a test"), 1);
        let kept = |c: &Coordinator| {
            let s = c.shared.lock().unwrap();
            let failed: Vec<String> = s.failed.keys().map(|(w, k)| format!("{w} {k}")).collect();
            (failed, s.handoffs_refused.len())
        };
        assert_eq!(kept(&c), (vec![format!("m2 {}", cost_key("pack", "6/1/3"))], 0));
        c.stop();
        let (b, _) = start_for_test(&d.path().join("coord"), "m4", "");
        assert_eq!(kept(&b), (vec![format!("m2 {}", cost_key("pack", "6/1/3"))], 0), "as retried before the restart");
    }

    /// Task #1170: room held for the first offer refused for its room is the hold the status says
    /// even with nothing offered after it to hold back (a lead whose last offer waited said only
    /// the room left): the target it waits for named, and what it needs.
    #[test]
    fn a_room_wait_with_nothing_after_it_is_the_hold() {
        let (_d, c, w, _clock) = every((0, 0));
        let m = Some((5000, 100, 2000));
        measured_offer(&c, "pack", &[("6/1/1", m), ("6/1/2", m)]);
        let a = Ask { want: 2, ..every_ask("m1", "pack", 9000, 100_000) };
        assert_eq!(all_granted(&w, &a), [vec!["6/1/1".to_string()]]);
        let why = c.refusals().get("m1").cloned().unwrap_or_default();
        assert!(
            why.starts_with("room held for a job of pack 6/1/2 (")
                && why.ends_with("): nothing else offered is free to take or fits"),
            "{why}"
        );
        let held = c.answers(0)["m1"][0].held.clone().map(|h| h.rule);
        assert_eq!(held, Some(sched::Rule::Waiting));
    }

    /// The memory a step's runs of its earlier way took (`ran_before`).
    const OLDER_MB: u64 = 1000;

    /// A step that has run before, its memory not measured the way it runs now: a cold start, but
    /// not one never measured. A run of its earlier way (`OLDER_MB`, a target not offered: task
    /// #979, its cold starts sized by it) where it has one, and a disk floor.
    fn ran_before(c: &Coordinator, step: &str) {
        if let Some(v) = cost_version(step).checked_sub(1) {
            let cost = Cost { peak_mb: OLDER_MB, secs: 600, v, ..Default::default() };
            c.add_costs_by(&[(cost_key(step, "6/63/63"), cost)], "m1");
        }
        c.add_disks(&[(cost_key(step, "6/63/63"), 10)]);
    }

    /// A cold `slope` target offered after `step`'s measured ones (2 GB, two threads).
    fn with_cold_slope(c: &Coordinator, step: &str, n: usize) {
        packable(c, step, n, Some(2));
        ran_before(c, "slope-hi");
        let mut offers = c.shared.lock().unwrap().offers.clone();
        // (Listed first, as the plan lists a region's slope ahead of what it reads: task #909.)
        offers.insert(
            0,
            Offer {
                step: "slope-hi".into(),
                targets: vec![("6/2/2".into(), "k 6/2/2".into(), 0)],
                job: None,
                args: Vec::new(),
            },
        );
        c.offer("p", offers);
    }

    /// Task #499: a cold start is packed by its provisional need (its step's runs of its earlier way
    /// times 3/2, task #979): beside measured jobs when that fits the room left, and measured jobs
    /// beside it; past the room left, not beside (alone once its worker holds nothing, whatever its
    /// size).
    #[test]
    fn packing_takes_a_cold_start_by_its_provisional_need() {
        let provisional = OLDER_MB * 3 / 2;
        let a = |mem: u64| Ask {
            want: 3,
            can: vec!["trees".into(), "slope-hi".into()],
            ..every_ask("m1", "trees", mem, 100_000)
        };
        // Room for both measured (2 GB each) and the cold one: all three.
        let (_d, c, w, _clock) = every((0, 0));
        with_cold_slope(&c, "trees", 2);
        // (Slope first: listed first in the plan.)
        assert_eq!(all_granted(&w, &a(4000 + provisional)), [["6/2/2"], ["6/1/1"], ["6/1/2"]], "beside");
        // A megabyte short: the measured ones only.
        let (_d, c, w, _clock) = every((0, 0));
        with_cold_slope(&c, "trees", 2);
        assert_eq!(all_granted(&w, &a(4000 + provisional - 1)).len(), 2, "past the room left: two of the three");
        // Nothing held: a cold start bigger than its whole room goes, alone.
        let (_d, c, w, _clock) = every((0, 0));
        ran_before(&c, "slope-hi");
        c.offer(
            "p",
            vec![Offer {
                step: "slope-hi".into(),
                targets: vec![("6/2/2".into(), "k 6/2/2".into(), 0)],
                job: None,
                args: Vec::new(),
            }],
        );
        assert_eq!(all_granted(&w, &a(provisional / 2)), [["6/2/2"]]);
        // Measured jobs beside a running cold start, by its provisional need.
        packable(&c, "trees", 2, Some(2));
        assert_eq!(all_granted(&w, &a(4000 + provisional)), [["6/1/1"], ["6/1/2"]], "beside a cold start");
    }

    /// Task #499 review: a step never measured in any way runs alone, nothing beside it; and at
    /// most one cold start on a Mac: two cold steps asked for by the same Mac, one granted.
    #[test]
    fn a_never_measured_step_runs_alone_and_one_cold_start_a_mac() {
        let lo = || Offer {
            step: "lo".into(),
            targets: vec![("3/1/1".into(), "k 3/1/1".into(), 0)],
            job: None,
            args: Vec::new(),
        };
        let a = Ask {
            want: 4,
            can: vec!["trees".into(), "slope-hi".into(), "terrain-hi".into(), "lo".into()],
            ..every_ask("m1", "trees", 64_000, 100_000)
        };
        // Never measured (lo): not beside measured jobs; alone on a Mac holding nothing, then
        // nothing beside it.
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "trees", 2, Some(2));
        let mut offers = c.shared.lock().unwrap().offers.clone();
        offers.push(lo());
        c.offer("p", offers.clone());
        assert_eq!(all_granted(&w, &a), [["6/1/1"], ["6/1/2"]]);
        let (_d, c, w, _clock) = every((0, 0));
        c.offer("p", vec![lo()]);
        assert_eq!(all_granted(&w, &a), [["3/1/1"]]);
        packable(&c, "trees", 2, Some(2));
        assert!(all_granted(&w, &a).is_empty(), "beside a step never measured: nothing");
        let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
        assert!(why.contains("lo has no measure to size it by"), "{why}");
        // Two cold steps (both run before), one Mac: one of them.
        let (_d, c, w, _clock) = every((0, 0));
        ran_before(&c, "slope-hi");
        ran_before(&c, "terrain-hi");
        let cold = |step: &str| Offer {
            step: step.into(),
            targets: vec![("6/2/2".into(), "k".into(), 0)],
            job: None,
            args: Vec::new(),
        };
        c.offer("p", vec![cold("slope-hi"), cold("terrain-hi")]);
        assert_eq!(all_granted(&w, &a).len(), 1, "one cold start a Mac");
        let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
        assert!(why.contains("one cold start on a Mac at a time"), "{why}");
    }

    /// Task #499 review: a cold start's cores are the whole Mac unless its step honours the threads
    /// it's granted (`THREADS_HONOURED`): a cold terrain job takes all 8, so nothing goes beside
    /// it, nor it beside a measured job; a cold slope job a thread (task #896).
    #[test]
    fn a_cold_start_counts_the_whole_mac_unless_its_step_honours_its_threads() {
        assert!(sched::THREADS_HONOURED.contains(&"slope-hi") && !sched::THREADS_HONOURED.contains(&"terrain-hi"));
        let a = Ask {
            want: 4,
            can: vec!["trees".into(), "terrain-hi".into()],
            ..every_ask("m1", "trees", 64_000, 100_000)
        };
        let cold = Offer {
            step: "terrain-hi".into(),
            targets: vec![("6/2/2".into(), "k".into(), 0)],
            job: None,
            args: Vec::new(),
        };
        // Beside a measured job: not granted (cores).
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "trees", 1, Some(2));
        ran_before(&c, "terrain-hi");
        assert_eq!(all_granted(&w, &Ask { want: 1, can: vec!["trees".into()], ..a.clone() }), [["6/1/1"]]);
        let mut offers = c.shared.lock().unwrap().offers.clone();
        offers.push(cold.clone());
        c.offer("p", offers);
        assert!(all_granted(&w, &a).is_empty(), "the whole Mac's cores");
        let why = c.refusals().into_values().collect::<Vec<_>>().join("; ");
        assert!(why.contains("a job of terrain-hi takes 8"), "{why}");
        // Alone, all 8 threads; nothing beside it.
        let (_d, c, w, _clock) = every((0, 0));
        ran_before(&c, "terrain-hi");
        c.offer("p", vec![cold]);
        let g = w.ask(&a).unwrap().unwrap();
        assert_eq!(g.threads, 8);
        packable(&c, "trees", 2, Some(2));
        assert!(all_granted(&w, &a).is_empty(), "no core left beside it");
    }

    /// Task #823: the lead's own cold pyramids-fill job (a fetch waiting on GSI, its fetches its own
    /// threads) is granted one thread (task #896: a cold start's, measured from there), not the
    /// whole Mac (the mini's first held 6 of 12 cores), so a measured job goes beside it. (Its step
    /// has no earlier way: the cold start's figure is the one it's offered with.)
    #[test]
    fn a_cold_pyramids_fill_takes_a_thread() {
        assert!(sched::THREADS_HONOURED.contains(&"pyramids-fill"));
        let (_d, c, _w, _clock) = every((0, 0));
        ran_before(&c, "pyramids-fill");
        packable(&c, "trees", 1, Some(2));
        let mut offers = vec![Offer {
            step: "pyramids-fill".into(),
            targets: vec![("6/55/23".into(), "k 6/55/23".into(), OLDER_MB)],
            job: Some("pyramids-fill 6/55/23".into()),
            args: Vec::new(),
        }];
        offers.extend(c.shared.lock().unwrap().offers.clone());
        c.offer("p", offers);
        let a = Ask {
            want: 2,
            can: vec!["pyramids-fill".into(), "trees".into()],
            ..every_ask("m4", "pyramids-fill", 64_000, 100_000)
        };
        let g = c.ask_own(&a, &BTreeSet::new(), 0).unwrap();
        assert!(matches!(&g.work, Granted::Job { step, .. } if step == "pyramids-fill"), "{:?}", g.work);
        assert_eq!(g.threads, 1);
        assert_eq!(g.more.len(), 1, "a measured job beside it");
    }

    /// Task #838: a redo (its jobs only change build records, `steps::records_only`) goes beside a
    /// long cold job holding the whole Mac, at one thread, by its runs' memory (task #979: measured
    /// as any step, under its step's own key, `redo::note_cost`). Never measured, its first job
    /// waits for the lead's jobs to end, as any step never measured.
    #[test]
    fn a_cold_redo_goes_beside_a_long_lead_job() {
        let (_d, c, _w, _clock) = every((0, 0));
        ran_before(&c, "terrain-hi");
        let own = |step: &str, t: &str| Offer {
            step: step.into(),
            targets: vec![(t.into(), format!("k {t}"), 0)],
            job: Some(format!("{step} {t}")),
            args: Vec::new(),
        };
        let a = Ask {
            want: 2,
            can: vec!["terrain-hi".into(), "redo".into()],
            ..every_ask("m4", "terrain-hi", 64_000, 100_000)
        };
        c.offer("p", vec![own("terrain-hi", "3/1/1")]);
        let g = c.ask_own(&a, &BTreeSet::new(), 0).unwrap();
        assert!(matches!(&g.work, Granted::Job { step, .. } if step == "terrain-hi"), "{:?}", g.work);
        assert_eq!(g.threads, 8, "a cold terrain job: the whole Mac");
        c.offer("p", vec![own("redo", "redo 1")]);
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "never measured: it waits");
        let cost = Cost { peak_mb: 300, secs: 2, v: cost_version("redo"), ..Default::default() };
        c.add_costs_by(&[(cost_key("redo", "redo"), cost)], "m4");
        let g = c.ask_own(&a, &BTreeSet::new(), 0).unwrap();
        assert!(matches!(&g.work, Granted::Job { step, .. } if step == "redo"), "{:?}", g.work);
        assert_eq!((g.threads, g.peak_mb), (1, 300), "by its step's runs");
    }

    /// Task #932: the lead packs a Mac by the memory floor's arithmetic, from what its ask says: a
    /// job starts only where what's available less every running job's growth to come (its
    /// expected peak less what it holds, or nothing once it holds more) less its own expected peak
    /// stays at the floor. The ask's memory (`build_mb`: what the jobs may hold above the floor)
    /// less each running job's expected peak or what it holds, the larger (`Capacity::held_each`).
    /// A Mac whose memory is under its floor, under the brake or cooling down after a give-back
    /// (`Capacity::mem_held_back`), is granted nothing, and the refusal says why.
    #[test]
    fn packing_reserves_the_running_jobs_growth_and_holds_back_below_the_floor() {
        // (trees measured at 2 GB a job; a Mac whose jobs may hold 9 GB above its floor.)
        let ask = |want: usize, held_each: Vec<WaitingJob>| {
            let held_mb = held_each.iter().map(|h| h.held_mb).sum();
            Ask {
                want,
                cap: Some(Capacity {
                    at: unix_now(),
                    cores: 8,
                    cores_free: 8,
                    build_mb: 9_000,
                    held_mb,
                    held_each,
                    avail_mb: 9_000 - held_mb,
                    mem_floor_mb: 2_048,
                    ..Default::default()
                }),
                ..every_ask("m1", "trees", 9_000, 100_000)
            }
        };
        let two = |held: [u64; 2]| {
            let (_d, c, w, _clock) = every((0, 0));
            packable(&c, "trees", 6, Some(2));
            let g = w.ask(&ask(2, Vec::new())).unwrap().unwrap();
            let leases: Vec<u64> = std::iter::once(g.lease).chain(g.more.iter().map(|m| m.lease)).collect();
            assert_eq!(leases.len(), 2);
            let each = leases.iter().zip(held).map(|(&lease, held_mb)| WaitingJob { lease, held_mb }).collect();
            let got = all_granted(&w, &ask(3, each)).len();
            (got, c.refusals().get("m1").cloned().unwrap_or_default())
        };
        // Both jobs at 1 GB, each with 1 GB to grow: 9 less 2 + 2 leaves 5: two more.
        assert_eq!(two([1_000, 1_000]).0, 2);
        // One grown past its 2 GB peak to 4 GB: counted at 4, 9 less 2 + 4 leaves 3: one more, not
        // the two that what they hold (5 GB) or their peaks (4 GB) alone would leave room for.
        assert_eq!(two([1_000, 4_000]).0, 1);
        // Held back (under the floor, the brake, a give-back's cool-down): none, the refusal saying
        // why.
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "trees", 6, Some(2));
        let mut a = ask(3, Vec::new());
        a.cap.as_mut().unwrap().mem_held_back = Some("the memory brake: macOS's memory pressure is at warning".into());
        assert!(all_granted(&w, &a).is_empty());
        let why = c.refusals().get("m1").cloned().unwrap_or_default();
        assert!(why.contains("memory: the memory brake: macOS's memory pressure is at warning"), "{why}");
        // (The room said in words on a refusal: available, the floor, what's reserved.)
        let c2 = Capacity { avail_mb: 9 << 10, mem_floor_mb: 6 << 10, mem_reserved_mb: 3 << 10, ..Default::default() };
        assert_eq!(
            mem_words(&c2, 0),
            "9.0 GB available · 6.0 GB floor · 3.0 GB reserved for its jobs' growth · 0.0 GB for a new job"
        );
        // Its memory not read (the agent's reading None): said so, never as 0 GB available and a 0
        // GB floor, in the refusal and the words alike.
        let unread = Capacity { mem_held_back: Some(MEM_UNREAD.into()), ..ask(1, Vec::new()).cap.unwrap() };
        let unread = Capacity { avail_mb: 0, mem_floor_mb: 0, ..unread };
        assert_eq!(mem_words(&unread, 0), MEM_UNREAD);
        let (_d, c, w, _clock) = every((0, 0));
        packable(&c, "trees", 6, Some(2));
        let a = Ask { cap: Some(unread), ..ask(3, Vec::new()) };
        assert!(all_granted(&w, &a).is_empty());
        let why = c.refusals().get("m1").cloned().unwrap_or_default();
        assert!(why.contains(&format!("memory: {MEM_UNREAD}")) && !why.contains("0.0 GB floor"), "{why}");
    }

    /// Task #499: the room left is never more than what its Mac's jobs hold now leaves (its memory
    /// guard's last sample, `Capacity::held_mb`): a cold start holding past its provisional need is
    /// counted at what it holds, so nothing goes beside an overrun (held past the whole room
    /// included); the guard stops one that grows past the limit (agent::memguard's tests). An
    /// older agent whose capacity says it holds nothing (0) is packed by the needs alone.
    #[test]
    fn packing_counts_what_a_cold_start_holds_now() {
        let a = |held_mb: u64| Ask {
            want: 3,
            can: vec!["trees".into(), "slope-hi".into()],
            cap: Some(Capacity { at: unix_now(), cores: 8, cores_free: 8, held_mb, ..Default::default() }),
            ..every_ask("m1", "trees", 20_000, 100_000)
        };
        let (_d, c, w, _clock) = every((0, 0));
        ran_before(&c, "slope-hi");
        c.offer(
            "p",
            vec![Offer {
                step: "slope-hi".into(),
                targets: vec![("6/2/2".into(), "k 6/2/2".into(), 0)],
                job: None,
                args: Vec::new(),
            }],
        );
        assert_eq!(all_granted(&w, &a(0)), [["6/2/2"]]);
        packable(&c, "trees", 4, Some(2));
        // Holding 17 GB of the 20: one 2 GB job fits beside it, not two.
        assert_eq!(all_granted(&w, &a(17_000)), [["6/1/1"]], "by what it holds");
        // Holding 19 GB, or past the whole room: nothing.
        assert!(all_granted(&w, &a(19_000)).is_empty(), "an overrun: nothing beside");
        assert!(all_granted(&w, &a(64_000)).is_empty(), "held past the room: nothing");
        // Held said 0 (an older agent's capacity): by the needs, 20 GB less the cold slope's 1.5 GB
        // and the 2 GB job held: two more.
        assert_eq!(all_granted(&w, &a(0)).len(), 2, "by the needs alone");
    }

    /// Today's stalls (task #499, 21 Oct): (1) bld-fetch, the lead's own, unmeasured the way it
    /// runs now (its floor cleared) on the M4: the other slots no longer sit idle beside it while
    /// it's within its provisional need; (2) slope unmeasured while the M4 runs a one-thread input
    /// check: it starts beside it instead of waiting for a Mac running nothing.
    #[test]
    fn todays_two_cold_starts_no_longer_stall() {
        // (1) bld-fetch held, cold: measured slope jobs go beside it.
        let (_d, c, _w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 4, Some(2));
        ran_before(&c, "bld-fetch");
        let a = Ask { want: 11, can: vec!["slope-hi".into()], ..every_ask("m4", "slope-hi", 40_000, 400_000) };
        let _f = c.hold("bld-fetch", &[("6/9/0".into(), "k 6/9/0".into())]).unwrap();
        let g = c.ask_own(&a, &BTreeSet::new(), 0).expect("beside the cold bld-fetch");
        assert!(1 + g.more.len() >= 2, "{}", 1 + g.more.len());
        // (2) the M4 holding a measured input check; slope not measured the way it runs now:
        // granted beside it.
        let (_d, c, _w, _clock) = every((0, 0));
        packable(&c, "inputs", 1, Some(1));
        ran_before(&c, "slope-hi");
        let _i = c.hold("inputs", &[("6/1/1".into(), "k 6/1/1".into())]).unwrap();
        c.offer(
            "p",
            vec![Offer {
                step: "slope-hi".into(),
                targets: vec![("6/2/2".into(), "k 6/2/2".into(), 0)],
                job: None,
                args: Vec::new(),
            }],
        );
        let a = Ask { want: 11, can: vec!["slope-hi".into()], ..every_ask("m4", "slope-hi", 40_000, 400_000) };
        let g = c.ask_own(&a, &BTreeSet::new(), 0).expect("slope beside the input check");
        assert!(matches!(&g.work, Granted::Job { step, .. } if step == "slope-hi"));
    }

    fn placement(slack: &[(&str, u64)]) -> crate::agent::placement::Placement {
        crate::agent::placement::Placement { slack: slack.iter().map(|(s, v)| (s.to_string(), *v)).collect() }
    }

    /// Placement on (crate::agent::placement): a member's ask tried on the long poles' step first
    /// (no slack in the forecast), and within it from the target measured to take longest; off, the
    /// shared steps in plan order, from the plan's front.
    #[test]
    fn placement_the_long_poles_first() {
        let (_d, c, w, _clock) = every((0, 0));
        for (step, ts) in
            [("pack", vec![("6/1/1", 60)]), ("slope-hi", vec![("3/1/1", 600), ("3/1/2", 900), ("3/1/3", 300)])]
        {
            for (t, secs) in ts {
                let sizes = [("threads".to_string(), 1)].into();
                c.add_costs_by(
                    &[(
                        cost_key(step, t),
                        Cost { peak_mb: 500, secs, worker: None, v: cost_version(step), sizes, ..Default::default() },
                    )],
                    "m1",
                );
                c.add_disks(&[(cost_key(step, t), 10)]);
            }
        }
        let offers = || {
            vec![
                Offer {
                    step: "pack".into(),
                    targets: vec![("6/1/1".into(), "k".into(), 0)],
                    job: None,
                    args: Vec::new(),
                },
                Offer {
                    step: "slope-hi".into(),
                    targets: ["3/1/1", "3/1/2", "3/1/3"].iter().map(|t| (t.to_string(), format!("k {t}"), 0)).collect(),
                    job: None,
                    args: Vec::new(),
                },
            ]
        };
        let a = Ask { can: vec!["pack".into(), "slope-hi".into()], ..every_ask("m1", "pack", 4096, 10_000) };
        // Off: plan order (no step ranked by hand, task #909), from its front.
        c.offer("p", offers());
        let g = w.ask(&a).unwrap().unwrap();
        assert!(matches!(&g.work, Granted::Job { step, targets, .. } if step == "pack" && targets[0].0 == "6/1/1"));
        w.give_back(g.lease, "the test").unwrap();
        // On: slope has no slack (it ends with the build), pack ten minutes': slope first, from its
        // longest, then the next longest.
        c.set_placement(Some(placement(&[("slope-hi", 0), ("pack", 600)])));
        c.offer("p", offers());
        assert_eq!(granted(&w, &a), ["3/1/2"]);
        assert_eq!(granted(&w, &a), ["3/1/1"]);
        assert_eq!(granted(&w, &a), ["3/1/3"]);
        assert_eq!(granted(&w, &a), ["6/1/1"]);
        // Off again: as before.
        c.set_placement(None);
        assert!(c.shared.lock().unwrap().placement.is_none());
    }

    /// Task #1454: a target whose run stopped short is placed by what is left of it (its pace over
    /// the rest, crate::agent::forecast::partials, as the forecast takes it), not last as never
    /// measured: 3/1/3's run made 10 of 100 z6 tiles in 300 s, so 3,000 s are left (the step not
    /// seen to resume: no record of a run of it resuming), past 3/1/2's 900; once a run of it ends
    /// well, it has no time left.
    #[test]
    fn placement_takes_a_stopped_run_by_its_time_left() {
        let (_d, c, w, _clock) = every((0, 0));
        for (t, secs) in [("3/1/1", 600), ("3/1/2", 900)] {
            let sizes = [("threads".to_string(), 1)].into();
            let cost = Cost { peak_mb: 500, secs, v: cost_version("slope-hi"), sizes, ..Default::default() };
            c.add_costs_by(&[(cost_key("slope-hi", t), cost)], "m1");
            c.add_disks(&[(cost_key("slope-hi", t), 10)]);
        }
        let job = jobrt::jobid::JobId { epoch: 1, n: 77 };
        let progress = history::Progress {
            target: Some("slope-hi 3/1/3".into()),
            done: 10.0,
            total: 100.0,
            since: 0.0,
            unit: "z6 tiles".into(),
            secs: 300.0,
        };
        c.note(history::Event {
            job: Some(job),
            step: Some("slope-hi".into()),
            targets: vec!["3/1/3".into()],
            ok: Some(false),
            v: Some(cost_version("slope-hi")),
            progress: Some(progress),
            ..history::Event::new("fail")
        });
        assert_eq!(c.shared.lock().unwrap().sched.secs_of("slope-hi", "3/1/3", "m1"), Some(3000));
        let offers = vec![Offer {
            step: "slope-hi".into(),
            targets: ["3/1/1", "3/1/2", "3/1/3"].iter().map(|t| (t.to_string(), format!("k {t}"), 0)).collect(),
            job: None,
            args: Vec::new(),
        }];
        let a = Ask { can: vec!["slope-hi".into()], ..every_ask("m1", "slope-hi", 4096, 10_000) };
        c.set_placement(Some(placement(&[("slope-hi", 0)])));
        c.offer("p", offers);
        assert_eq!(granted(&w, &a), ["3/1/3"]);
        assert_eq!(granted(&w, &a), ["3/1/2"]);
        assert_eq!(granted(&w, &a), ["3/1/1"]);
        c.note(history::Event {
            job: Some(jobrt::jobid::JobId { epoch: 1, n: 78 }),
            step: Some("slope-hi".into()),
            targets: vec!["3/1/3".into()],
            ok: Some(true),
            ..history::Event::new("done")
        });
        let mut s = c.shared.lock().unwrap();
        assert!(s.sched.stopped.is_empty(), "{:?}", s.sched.stopped);
        // (The good end cleared it without the history read again; read again, it is the same.)
        let events = s.history.all();
        s.sched.set_stopped(&events);
        assert!(s.sched.stopped.is_empty(), "{:?}", s.sched.stopped);
    }

    /// Task #1455: a job's record saying it resumed blocks, of a job the history names (no cost of
    /// its own: its run stopped), is kept, and says so (`set_records` true), so the stopped run's
    /// time left is what is left of it; a record of a job the history doesn't name isn't kept, and
    /// the same records again change nothing.
    #[test]
    fn a_record_of_a_resumed_run_makes_its_steps_stops_resume() {
        let (_d, c, _w, _clock) = every((0, 0));
        let progress = history::Progress {
            target: Some("slope-hi 3/1/3".into()),
            done: 10.0,
            total: 100.0,
            unit: "z6 tiles".into(),
            secs: 300.0,
            since: 0.0,
        };
        c.note(history::Event {
            job: Some(jobrt::jobid::JobId { epoch: 1, n: 77 }),
            step: Some("slope-hi".into()),
            targets: vec!["3/1/3".into()],
            ok: Some(false),
            v: Some(cost_version("slope-hi")),
            progress: Some(progress),
            ..history::Event::new("fail")
        });
        let mut s = c.shared.lock().unwrap();
        assert_eq!(s.sched.secs_of("slope-hi", "3/1/3", "m1"), Some(3000), "a redo");
        let facts = |resumed| jobrt::timings::JobFacts { resumed, ..Default::default() };
        let records: crate::needs::Records = [("1-77".to_string(), facts(3)), ("1-99".to_string(), facts(3))].into();
        assert!(s.sched.set_records(records.clone()));
        assert_eq!(s.sched.records.keys().collect::<Vec<_>>(), ["1-77"]);
        let events = s.history.all();
        s.sched.set_stopped(&events);
        assert_eq!(s.sched.secs_of("slope-hi", "3/1/3", "m1"), Some(2700), "what is left");
        assert!(!s.sched.set_records(records));
    }

    /// Task #1455: the lead's phase sharer, reading the timings log, hands the schedule its job
    /// records, and where one says a stopped run resumed blocks, reads the history's stops again
    /// (`phase_sharer`): a lead started on a history whose stopped run's record came in its log
    /// reads it first as a redo (its stops read before any record), then as what is left of it.
    #[test]
    fn the_phase_sharer_reads_a_resumed_runs_record_into_its_steps_stops() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("coord");
        let job = jobrt::jobid::JobId { epoch: 1, n: 77 };
        {
            let (c, _) = start_for_test(&dir, "m4", "");
            let progress = history::Progress {
                target: Some("slope-hi 3/1/3".into()),
                done: 10.0,
                total: 100.0,
                unit: "z6 tiles".into(),
                secs: 300.0,
                since: 0.0,
            };
            c.note(history::Event {
                job: Some(job),
                step: Some("slope-hi".into()),
                targets: vec!["3/1/3".into()],
                ok: Some(false),
                v: Some(cost_version("slope-hi")),
                progress: Some(progress),
                ..history::Event::new("fail")
            });
            let done = Some(jobrt::timings::Done { resumed: 3, ..Default::default() });
            c.add_timings(&jobrt::timings::RunRec { job: Some(job), wall_s: 30.0, done, ..Default::default() });
        }
        let (c, _) = start_for_test(&dir, "m4", "");
        let left = || c.shared.lock().unwrap().sched.secs_of("slope-hi", "3/1/3", "m1");
        store::testkit::eventually("the stopped run read as what is left of it", || left() == Some(2700));
    }

    /// Task #1163: each ask answered is kept (`Coordinator::answers`, what the lead's departure
    /// lines name): the jobs it wanted and got, the steps offered, the packing's rule; an ask refused
    /// before any packing, in words. Those before `since` aren't given.
    #[test]
    fn each_ask_answered_is_kept_with_what_held_it_back() {
        let (_d, c, w, _clock) = every((0, 0));
        let sizes = [("threads".to_string(), 1)].into();
        let cost = Cost { peak_mb: 500, secs: 60, v: cost_version("pack"), sizes, ..Default::default() };
        c.add_costs_by(&[(cost_key("pack", "6/1/1"), cost)], "m1");
        c.add_disks(&[(cost_key("pack", "6/1/1"), 10)]);
        c.offer(
            "p",
            vec![Offer {
                step: "pack".into(),
                targets: vec![("6/1/1".into(), "k".into(), 0)],
                job: None,
                args: Vec::new(),
            }],
        );
        let a = Ask { want: 2, ..every_ask("m1", "pack", 4096, 10_000) };
        assert_eq!(granted(&w, &a), ["6/1/1"]);
        // (Another app's ask: refused before any packing.)
        c.shared.lock().unwrap().app = "20261112-0015-4a3c868e".into();
        assert!(w.ask(&Ask { app: Some("20261111-2310-96c737d7".into()), ..a.clone() }).is_err());
        let all = c.answers(0);
        let m1 = &all["m1"];
        assert_eq!(m1.len(), 2, "{m1:?}");
        assert_eq!((m1[0].want, m1[0].got, m1[0].offered.as_slice()), (2, 1, ["pack".to_string()].as_slice()));
        assert_eq!(m1[0].held.as_ref().map(|h| h.rule), Some(sched::Rule::Room), "{m1:?}");
        assert!(m1[0].refused.is_none());
        assert_eq!((m1[1].got, m1[1].held.is_none()), (0, true));
        assert!(m1[1].refused.as_deref().is_some_and(|w| w.starts_with("on the app of")), "{m1:?}");
        assert!(c.answers(m1[1].at + 1).is_empty(), "none since");
    }

    /// Task #440 review: placement leaves a member out of those a target may go to only while load
    /// from outside the pool fills its cores, not while its own jobs do. Member m2, at half m1's
    /// time, holds one job: granted all 8 cores, all busy by its load, it still takes each target
    /// (sooner there, task #1413); granted 4 with all 8 busy (4 outside, the most counted: half),
    /// it's left out and m1 takes every target.
    #[test]
    fn placement_leaves_out_only_a_member_swamped_outside_the_pool() {
        let (_d, c, _w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 40, Some(1));
        c.set_placement(Some(placement(&[])));
        // (m2 at half m1's time: each target finishes sooner there while it would take one.)
        let paces = crate::paces::Paces {
            lead: "m1".into(),
            macs: [("m1".to_string(), 1.0), ("m2".to_string(), 0.5)].into(),
            ..Default::default()
        };
        c.shared.lock().unwrap().sched.set_paces(paces);
        let offer = c.shared.lock().unwrap().offers[0].clone();
        let one = |i: usize| Offer { targets: vec![offer.targets[i].clone()], ..offer.clone() };
        let a1 = every_ask("m1", "slope-hi", 64_000, 100_000);
        // (Its slots past the job it holds free: it would take another, task #552.)
        let a2 = Ask {
            want: 2,
            cap: Some(Capacity { at: unix_now(), cores: 8, cores_free: 0, ..Default::default() }),
            ..every_ask("m2", "slope-hi", 64_000, 100_000)
        };
        let m1_takes = |threads: u32| -> usize {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            for l in s.leases.all(now) {
                s.leases.cancel(l.id);
            }
            let id = s.leases.grant(
                "m2",
                Work::Job {
                    step: "slope-hi".into(),
                    targets: vec![(offer.targets[39].0.clone(), offer.targets[39].1.clone())],
                },
                now,
            );
            s.leases.set_threads(id, threads);
            s.seen("m1", String::new(), Some(&a1), now);
            s.seen("m2", String::new(), Some(&a2), now);
            (0..39).filter(|&i| !s.pick_every(&one(i), &a1, now).is_empty()).count()
        };
        assert_eq!(m1_takes(8), 0, "m2 sooner, a slot free: each its");
        assert_eq!(m1_takes(4), 39, "m2 swamped outside the pool: left out");
    }

    /// Task #440 review, #896: the load average is rounded up, so an excess of one core counts no
    /// cores busy outside the pool; past it, all of the excess, at most half the Mac's cores.
    #[test]
    fn the_loads_rounding_isnt_load_outside_the_pool() {
        let ask = |free: u32| Ask {
            cap: Some(Capacity { at: unix_now(), cores: 8, cores_free: free, ..Default::default() }),
            ..every_ask("m1", "slope-hi", 64_000, 100_000)
        };
        assert_eq!(outside_cores(&ask(7), 0), 0, "one: the load's rounding");
        assert_eq!(outside_cores(&ask(6), 0), 2);
        assert_eq!(outside_cores(&ask(5), 2), 0, "its job's two and one more");
        assert_eq!(outside_cores(&ask(4), 2), 2);
        assert_eq!(outside_cores(&ask(0), 2), 4, "at most half its cores (task #684)");
    }

    /// Task #684: a load far past the Mac's cores (a niced test build) keeps half its cores at
    /// most: its own jobs still get the other half.
    #[test]
    fn load_outside_the_pool_keeps_half_the_cores_at_most() {
        let (_d, c, _w, _clock) = every((0, 0));
        packable(&c, "slope-hi", 40, Some(1));
        let offer = c.shared.lock().unwrap().offers[0].clone();
        let mut a = every_ask("m1", "slope-hi", 64_000, 100_000);
        a.want = 8;
        a.cap = Some(Capacity { at: unix_now(), cores: 12, cores_free: 0, ..Default::default() });
        assert_eq!(outside_cores(&a, 0), 6);
        // (The forecast packs it into the same: its cores less those (State::cores_left).)
        assert_eq!(sched::State::default().cores_left(crate::agent::seam::for_tests(), &a), 6);
        let mut s = c.shared.lock().unwrap();
        let now = s.now();
        s.seen("m1", String::new(), Some(&a), now);
        assert!(!s.pick_every(&offer, &a, now).is_empty(), "granted beside the load");
    }

    /// Task #440 review: a member's job weighing the whole isn't starved by two members' jobs
    /// filling the budget: after `OWN_AGE` held back for it alone it goes beside them (none of them
    /// the whole).
    #[test]
    fn a_members_whole_job_goes_after_waiting() {
        let (_d, c, _w, clock) = every((0, 0));
        heavy_slope(&c);
        let whole = [("threads".to_string(), 1), ("bytes".to_string(), 120_000_000_000)];
        let cost = Cost {
            peak_mb: 2000,
            secs: 600,
            worker: None,
            v: cost_version("slope-hi"),
            sizes: whole.into(),
            ..Default::default()
        };
        c.add_costs_by(&[(cost_key("slope-hi", "6/1/6"), cost)], "m1");
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        let offer = {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
            s.offers[0].clone()
        };
        let six = Offer { targets: vec![offer.targets[5].clone()], ..offer.clone() };
        let a3 = every_ask("m3", "slope-hi", 64_000, 100_000);
        let held = |c: &Coordinator| {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            for (w, i) in [("m1", 0), ("m2", 1)] {
                let ts = vec![offer.targets[i].0.clone()].into_iter().map(|t| (t, String::new())).collect();
                s.leases.grant(w, Work::Job { step: "slope-hi".into(), targets: ts }, now);
            }
        };
        held(&c);
        let take = |c: &Coordinator| {
            let s = c.shared.lock().unwrap();
            let now = s.now();
            s.pick_every(&six, &a3, now)
        };
        assert!(take(&c).is_empty(), "the budget full: waits");
        clock.advance(jobrt::budget::nas::OWN_AGE - Duration::from_secs(1));
        {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            for l in s.leases.all(now) {
                s.leases.cancel(l.id);
            }
        }
        held(&c);
        assert!(take(&c).is_empty(), "not yet aged");
        clock.advance(Duration::from_secs(1));
        assert_eq!(take(&c).len(), 1, "aged: goes beside the members' halves");
    }

    /// Task #444: a member's job weighing less than the whole but more than the room the leased
    /// jobs leave (depth-lo's) isn't starved by a stream of smaller jobs refilling the budget: until
    /// `OWN_AGE` the smaller ones go; once aged, its room is held (no smaller job that would take it
    /// starts, a member's or the lead's), and it goes once it outweighs the leased jobs together.
    #[test]
    fn a_members_heavy_job_reserves_room_after_waiting() {
        let (_d, c, _w, clock) = every((0, 0));
        heavy_slope(&c);
        let weigh = |t: &str, bytes: u64| {
            let sizes = [("threads".to_string(), 1), ("bytes".to_string(), bytes)];
            let cost = Cost {
                peak_mb: 2000,
                secs: 600,
                worker: None,
                v: cost_version("slope-hi"),
                sizes: sizes.into(),
                ..Default::default()
            };
            c.add_costs_by(&[(cost_key("slope-hi", t), cost)], "m1");
        };
        // (6/1/1 500; 6/1/2 to 6/1/5 200 each; 6/1/6 600.)
        weigh("6/1/6", 36_000_000_000);
        for i in 2..=5 {
            weigh(&format!("6/1/{i}"), 12_000_000_000);
        }
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        let offer = {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
            s.offers[0].clone()
        };
        let one = |i: usize| Offer { targets: vec![offer.targets[i].clone()], ..offer.clone() };
        let lease = |c: &Coordinator, w: &str, i: usize| {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            let ts = vec![(offer.targets[i].0.clone(), String::new())];
            s.leases.grant(w, Work::Job { step: "slope-hi".into(), targets: ts }, now)
        };
        let end = |c: &Coordinator, id| {
            c.shared.lock().unwrap().leases.cancel(id);
        };
        let take = |c: &Coordinator, w: &str, i: usize| {
            let s = c.shared.lock().unwrap();
            let now = s.now();
            s.pick_every(&one(i), &every_ask(w, "slope-hi", 64_000, 100_000), now)
        };
        // (A third of `OWN_AGE` passing, the leases `ids` beating every 10 s, as their workers do.)
        let tick = |c: &Coordinator, ids: &[u64]| {
            for _ in 0..jobrt::budget::nas::OWN_AGE.as_secs() / 30 {
                clock.advance(Duration::from_secs(10));
                let mut s = c.shared.lock().unwrap();
                let now = s.now();
                for l in s.leases.all(now).into_iter().filter(|l| ids.contains(&l.id)) {
                    assert!(s.leases.renew(l.id, &l.worker, None, now));
                }
            }
        };
        let big = lease(&c, "m1", 0);
        let mut small = lease(&c, "m2", 1);
        assert!(take(&c, "m3", 5).is_empty(), "500 + 200 + 600: waits");
        // (A stream of smaller jobs: each one ending, the next goes in its place before it's aged.)
        for i in [2, 3] {
            tick(&c, &[big, small]);
            end(&c, small);
            assert!(take(&c, "m3", 5).is_empty(), "500 + 600: waits");
            assert_eq!(take(&c, "m4", i).len(), 1, "not aged: the smaller one goes");
            small = lease(&c, "m4", i);
        }
        tick(&c, &[big, small]);
        assert!(take(&c, "m3", 5).is_empty(), "aged, but 500 + 200 + 600 > 1000");
        assert!(take(&c, "m4", 4).is_empty(), "aged: its room held, no smaller job takes it");
        assert!(take(&c, "m2", 1).is_empty(), "nor another member's");
        let lead = c.shared.lock().unwrap().lead_name.clone();
        assert!(take(&c, &lead, 4).is_empty(), "nor the lead's");
        end(&c, small);
        // (Task #603: aged, heavier than the leased jobs together, it goes past the whole: it
        // waits for heavier work to end, never for lighter.)
        assert_eq!(take(&c, "m3", 5).len(), 1, "aged, 600 outweighs the 500 leased: it goes");
        let held = lease(&c, "m3", 5);
        assert!(take(&c, "m4", 4).is_empty(), "1100 leased: nothing else goes");
        end(&c, big);
        end(&c, held);
        assert_eq!(take(&c, "m4", 4).len(), 1, "they ended: the smaller one goes");
    }

    /// Task #1417 follow-up, as the live lead stood on 19 Nov: the window cut to a step, a heavy
    /// target aged in the budget holding its room, the light ones held back behind it, nothing
    /// running and no Mac listing the NAS (the pool idle till the lone job's hold ended). What the
    /// next job needs is the room held, not the light ones' weight; with no answers the window
    /// holds. The lead's own answers at its best, the disks quiet (it samples them while work
    /// waits for the budget), end the hold at once, the heavy one goes beside nothing, and the
    /// window grows on its answers, never past the load they tested.
    #[test]
    fn a_cut_window_grows_back_on_the_leads_answers_once_the_pool_is_idle() {
        use jobrt::budget::nas::{Hold, State, Tuning, STEP};
        let (_d, c, _w, clock) = every((0, 0));
        heavy_slope(&c);
        // (6/1/1 weighs 500; 6/1/2 to 6/1/5 40 each.)
        for i in 2..=5 {
            let sizes = [("threads".to_string(), 1), ("bytes".to_string(), 2_400_000_000)];
            let cost = Cost {
                peak_mb: 2000,
                secs: 600,
                worker: None,
                v: cost_version("slope-hi"),
                sizes: sizes.into(),
                ..Default::default()
            };
            c.add_costs_by(&[(cost_key("slope-hi", &format!("6/1/{i}")), cost)], "m1");
        }
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        let k = Tuning::default();
        let (offer, lead) = {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
            // (Cut to a step by a lone job, its lone way shut.)
            let t = s.wall_s();
            let kept = State {
                at: t,
                window: STEP.into(),
                threshold: Some(STEP.into()),
                cut_at: Some(t),
                settled_at: Some(t),
                lone_at: Some(t),
                ..State::default()
            };
            assert!(s.nas_pace.restore(&kept, t, k.restore_s));
            (s.offers[0].clone(), s.lead_name.clone())
        };
        let one = |i: usize| Offer { targets: vec![offer.targets[i].clone()], ..offer.clone() };
        let take = |w: &str, i: usize| {
            let s = c.shared.lock().unwrap();
            let now = s.now();
            s.pick_every(&one(i), &every_ask(w, "slope-hi", 64_000, 100_000), now)
        };
        // (A reading: the lead's own answers `ms` over a 2-ms floor, None while it lists nothing,
        // its calls missing their deadline where `missed` says; the disks quiet.)
        let read = |ms: Option<f64>, missed: bool| {
            clock.advance(Duration::from_secs(k.read_s));
            let mut s = c.shared.lock().unwrap();
            let at = s.wall_s();
            let calls = missed.then_some([1.0, 1.0, 0.0]);
            let cap = Capacity {
                at,
                nas_ms: ms,
                nas_floor_ms: ms.map(|_| 2.0),
                nas_at: at,
                nas_calls: calls,
                ..Default::default()
            };
            s.own_cap = Some(cap);
            s.pace_nas(&lead, Some(&[2.0]), 85, &k);
            let l = s.nas_own.unwrap();
            (l.window, l.alone, s.nas_pace.last.as_ref().unwrap().verdict.hold())
        };
        assert!(!c.nas_waiting(), "nothing held back yet");
        // (A light job runs on m2 for an `OWN_AGE` and more, the lead's NAS calls missing their
        // deadline; the heavy one asked for all along, held back for the budget, ages.)
        let light = {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            let ts = vec![(offer.targets[1].0.clone(), String::new())];
            s.leases.grant("m2", Work::Job { step: "slope-hi".into(), targets: ts }, now)
        };
        for _ in 0..=jobrt::budget::nas::OWN_AGE.as_secs() / k.read_s {
            let (window, alone, _) = read(Some(20.0), true);
            assert_eq!((window, alone), (STEP, false));
            assert!(take("m3", 0).is_empty(), "500 beside 40 in a window of 50");
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            assert!(s.leases.renew(light, "m2", None, now));
        }
        assert!(c.nas_waiting(), "held back lately: the lead samples the NAS's answers");
        c.shared.lock().unwrap().leases.cancel(light);
        // (Idle: nothing running, nothing listing. The light ones held back for the heavy one's
        // room, the heavy one for the lone way's hold; what the next job needs is that room, but
        // with no answers the window holds.)
        for _ in 0..6 {
            assert!(take("m4", 2).is_empty(), "40 leaves no room for the aged 500");
            assert!(take("m3", 0).is_empty(), "500 past the window, beside nothing held back");
            let (window, alone, hold) = read(None, false);
            assert_eq!((window, alone, hold), (STEP, false, Some(Hold::NoAnswer)), "no answers: no growth");
            let wants = c.shared.lock().unwrap().nas_pace.last.as_ref().unwrap().wants;
            assert_eq!(wants, Some(500), "the room held for the aged one, not the light ones' 40");
        }
        // (The lead's own answers at its best, the disks quiet: the hold ends, and the heavy one
        // goes alone.)
        let (window, alone, _) = read(Some(2.5), false);
        assert!(alone, "spare: a job beside nothing goes");
        assert!(window > STEP && window <= 500, "grown on the lead's answer, toward the room held at most: {window}");
        assert_eq!(take("m3", 0).len(), 1, "the aged heavy one goes beside nothing");
        let heavy = {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            let ts = vec![(offer.targets[0].0.clone(), String::new())];
            s.leases.grant("m3", Work::Job { step: "slope-hi".into(), targets: ts }, now)
        };
        // (Beside it, answers at their best: the window grows on them once its load is judged, a
        // step a minute past the threshold, never more than one job past the 500 in use, until a
        // light one fits beside it.)
        let mut went = None;
        for i in 0..120 {
            if !take("m4", 2).is_empty() {
                went = Some(i);
                break;
            }
            let (window, _, _) = read(Some(2.5), false);
            assert!(window <= 500 + 500, "one job past what's in use at most: {window}");
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            assert!(s.leases.renew(heavy, "m3", None, now));
        }
        assert!(went.is_some(), "grown back on its answers: a light job goes beside the heavy one");
    }

    /// Task #1417 round 4: what the pacing reads as the room the work held back needs is what its
    /// refusal weighed, not the targets weighed again one by one. The lead's own planned job of two
    /// targets (800 and 40 of the NAS alone, 420 as the job), held back beside nothing by a window
    /// of 300 while the lone way is held, needs 420: the window is what limits, and with room on
    /// the NAS it grows (weighed target by target, it needed the lighter one's 40, read as not
    /// what limits, and never grew).
    #[test]
    fn the_pacing_reads_the_room_its_refusal_needed() {
        use jobrt::budget::nas::{Hold, State, Tuning, Verdict};
        let (_d, c, _w, clock) = every((0, 0));
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        let k = Tuning::default();
        let cost = |bytes: u64| Cost {
            peak_mb: 500,
            secs: 600,
            worker: None,
            v: cost_version("rail"),
            sizes: [("threads".to_string(), 1), ("bytes".to_string(), bytes)].into(),
            ..Default::default()
        };
        packable(&c, "rail", 2, Some(1));
        // (80 and 4 MB/s, ten minutes each: 800 and 40 of the NAS, 420 together.)
        c.add_costs_by(
            &[(cost_key("rail", "6/1/1"), cost(48_000_000_000)), (cost_key("rail", "6/1/2"), cost(2_400_000_000))],
            "m4",
        );
        let ts = ["6/1/1", "6/1/2"].map(|t| (t.to_string(), format!("k {t}"), 0)).to_vec();
        c.offer("p", vec![Offer { step: "rail".into(), targets: ts, job: Some("rail 6/1".into()), args: Vec::new() }]);
        let lead = {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
            // (Cut to 300 just now, the lone way held.)
            let t = s.wall_s();
            let kept = State {
                at: t,
                window: 300.0,
                threshold: Some(300.0),
                cut_at: Some(t),
                settled_at: Some(t),
                lone_at: Some(t),
                ..State::default()
            };
            assert!(s.nas_pace.restore(&kept, t, k.restore_s));
            s.lead_name.clone()
        };
        // (A reading: the lead's own answers `ms` over a 2-ms floor, its calls missing their
        // deadline where `missed` says, the disks quiet.)
        let read = |ms: f64, missed: bool| {
            clock.advance(Duration::from_secs(k.read_s));
            let mut s = c.shared.lock().unwrap();
            let at = s.wall_s();
            let nas_calls = missed.then_some([1.0, 1.0, 0.0]);
            s.own_cap = Some(Capacity {
                at,
                nas_ms: Some(ms),
                nas_floor_ms: Some(2.0),
                nas_at: at,
                nas_calls,
                ..Default::default()
            });
            s.pace_nas(&lead, Some(&[2.0]), 85, &k);
            s.nas_pace.last.clone().unwrap()
        };
        let r = read(2.5, true);
        assert_eq!(r.verdict, Verdict::Held(Hold::HoldOff));
        let a = Ask { can: vec!["rail".into()], ..every_ask("m4", "rail", 64_000, 100_000) };
        assert!(c.ask_own(&a, &BTreeSet::new(), 0).is_none(), "420 past a window of 300, the lone way held");
        let r = read(2.5, false);
        assert_eq!(r.wants, Some(420), "the job's room, as its refusal weighed it");
        assert_eq!(r.verdict, Verdict::Grew, "the window what limits: grown with room on the NAS");
        assert!(c.shared.lock().unwrap().nas_pace.window() > 300);
    }

    /// A stale answer from a Mac holding no leased jobs (paused, or gone quiet) is left out: it
    /// neither cuts the window nor keeps it from growing. One from a Mac holding jobs stays,
    /// stale: it may cut, never grow.
    #[test]
    fn a_stale_answer_counts_only_from_a_mac_holding_jobs() {
        let k = jobrt::budget::nas::Tuning::default();
        let t = 10_000;
        let cap = |at: u64| Capacity { nas_ms: Some(40.0), nas_floor_ms: Some(5.0), nas_at: at, ..Default::default() };
        let caps = [("m1".to_string(), cap(t)), ("m4".to_string(), cap(t - 3600))];
        let answers = pool_answers(&caps, &BTreeSet::new(), t, &k);
        assert_eq!(answers.iter().map(|a| (a.mac.as_str(), a.fresh)).collect::<Vec<_>>(), [("m1", true)]);
        let answers = pool_answers(&caps, &BTreeSet::from(["m4"]), t, &k);
        assert_eq!(
            answers.iter().map(|a| (a.mac.as_str(), a.fresh)).collect::<Vec<_>>(),
            [("m1", true), ("m4", false)]
        );
    }

    /// Task #1506: what the pool's jobs move is each Mac's, its slots' summed, each weighed as a
    /// job is by the NAS's limits; a capacity not sent within the span and a beat is left out.
    #[test]
    fn the_pools_moving_is_each_macs_weighed() {
        let k = jobrt::budget::nas::Tuning::default();
        let t = 10_000;
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100.0 * (1u64 << 20) as f64, creates_s: 40.0, ..Default::default() };
        // (Read and written MB/s, then creates, listed, stats and deletes a second.)
        let cap = |at: u64, mb: f64, creates: f64| Capacity {
            nas_at: at,
            nas_traffic: Some([mb, 0.0, 0.0, creates, 0.0, 0.0, 0.0]),
            ..Default::default()
        };
        let caps = [
            ("m1".to_string(), cap(t, 10.0, 0.0)),
            ("m4 #1".to_string(), cap(t, 0.0, 4.0)),
            ("m4 #2".to_string(), cap(t, 20.0, 0.0)),
            ("m6".to_string(), cap(t - 3600, 50.0, 0.0)),
            ("m7".to_string(), Capacity { nas_at: t, ..Default::default() }),
        ];
        assert_eq!(pool_moving(&caps, &limits, t, &k), [("m1".to_string(), 100), ("m4".to_string(), 300)]);
        assert!(pool_moving(&caps[3..], &limits, t, &k).is_empty(), "none measured within the span");
    }

    /// Task #444 review: a target over the budget that fits no asking member (its measured memory
    /// past theirs) is never noted waiting, so it never ages into holding the budget's room.
    #[test]
    fn a_target_no_member_can_take_never_reserves() {
        let (_d, c, _w, clock) = every((0, 0));
        heavy_slope(&c);
        let limits =
            jobrt::budget::nas::Limits { bytes_s: 100e6, creates_s: 40.0, downloads: None, ..Default::default() };
        let offer = {
            let mut s = c.shared.lock().unwrap();
            (s.nas, s.nas_own) = (Some(limits), Some(limits));
            s.offers[0].clone()
        };
        let one = |i: usize| Offer { targets: vec![offer.targets[i].clone()], ..offer.clone() };
        {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            for (w, i) in [("m1", 0), ("m2", 1)] {
                let ts = vec![(offer.targets[i].0.clone(), String::new())];
                s.leases.grant(w, Work::Job { step: "slope-hi".into(), targets: ts }, now);
            }
        }
        let take = |c: &Coordinator, mem: u64| {
            let s = c.shared.lock().unwrap();
            let now = s.now();
            s.pick_every(&one(5), &every_ask("m3", "slope-hi", mem, 100_000), now)
        };
        // (Its 2000 MB past the 1000 the member spares: not noted, whatever the budget.)
        assert!(take(&c, 1000).is_empty());
        clock.advance(Duration::from_secs(60));
        assert!(take(&c, 1000).is_empty());
        assert!(c.shared.lock().unwrap().nas_waits.lock().unwrap().is_empty(), "never noted waiting");
        // (One that could take it but for the budget: noted.)
        assert!(take(&c, 64_000).is_empty());
        assert_eq!(c.shared.lock().unwrap().nas_waits.lock().unwrap().len(), 1);
        // (Never noted, it can't have aged into holding room past `OWN_AGE` either: `nas_reserved`
        // reads only the waits noted.)
    }

    /// Task #1413: placement on, of two members asking whose room fits a target, it goes to the one
    /// that finishes it soonest (its needs over each Mac's supply: m2 at three times m1's time), the
    /// other passing it by; its grant's history says why. A target the sooner one couldn't take
    /// (it failed it lately, or it's past its room) is the other's, and so is every one once the
    /// sooner one no longer asks. Off: either may take any.
    #[test]
    fn placement_gives_each_target_to_the_member_that_finishes_it_soonest() {
        let (_d, c, w1, clock) = every((0, 0));
        let w2 = client::Client::at(w1.urls(), c.contact.token.clone(), "m2");
        let ts: Vec<String> = (0..40).map(|i| format!("6/{}/{}", i % 20, i / 20)).collect();
        // (In one call each: every call writes the whole costs file.)
        let cost = Cost { peak_mb: 500, secs: 900, worker: None, v: cost_version("pack"), ..Default::default() };
        c.add_costs_by(&ts.iter().map(|t| (cost_key("pack", t), cost.clone())).collect::<Vec<_>>(), "mini");
        c.add_disks(&ts.iter().map(|t| (cost_key("pack", t), 10)).collect::<Vec<_>>());
        // (Both asking lately: nothing offered yet.)
        let (a1, a2) = (every_ask("m1", "pack", 4096, 10_000), every_ask("m2", "pack", 4096, 10_000));
        assert!(w1.ask(&a1).unwrap().is_none() && w2.ask(&a2).unwrap().is_none());
        let one = |t: &str| Offer {
            step: "pack".into(),
            targets: vec![(t.to_string(), "k".into(), 0)],
            job: None,
            args: Vec::new(),
        };
        let picks = |c: &Coordinator| -> Vec<(bool, bool)> {
            let s = c.shared.lock().unwrap();
            let now = s.now();
            ts.iter()
                .map(|t| (!s.pick_every(&one(t), &a1, now).is_empty(), !s.pick_every(&one(t), &a2, now).is_empty()))
                .collect()
        };
        // Off: both may take every one.
        assert!(picks(&c).iter().all(|&(x, y)| x && y));
        c.set_placement(Some(placement(&[])));
        // (m2 at three times m1's time a target, m1 at the lead's.)
        let paces = crate::paces::Paces {
            lead: "mini".into(),
            macs: [("mini".to_string(), 1.0), ("m1".to_string(), 1.0), ("m2".to_string(), 3.0)].into(),
            ..Default::default()
        };
        c.shared.lock().unwrap().sched.set_paces(paces);
        assert!(picks(&c).iter().all(|&p| p == (true, false)), "each to m1");
        // A target m1 couldn't take itself (it failed it lately, or it's past its room) is m2's.
        {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            for t in &ts[..20] {
                s.failed.insert(("m1".into(), cost_key("pack", t)), (now, 1));
            }
        }
        let after = picks(&c);
        assert!(after[..20].iter().all(|&p| p == (false, true)), "failed on m1: m2's");
        assert!(after[20..].iter().all(|&p| p == (true, false)));
        let small = every_ask("m1", "pack", 100, 10_000);
        assert!(w1.ask(&small).unwrap().is_none());
        assert!(picks(&c).iter().all(|&(_, y)| y), "past m1's room: m2's");
        // Granted, its lease event says what it was sized to and why it went there (in the file, as
        // its job's page reads it; memory keeps its sizing).
        assert!(w1.ask(&a1).unwrap().is_none());
        c.offer(
            "p",
            vec![Offer {
                step: "pack".into(),
                targets: ts[20..].iter().map(|t| (t.clone(), "k".into(), 0)).collect(),
                job: None,
                args: Vec::new(),
            }],
        );
        assert!(w1.ask(&a1).unwrap().is_some());
        let history = c.history();
        let lease = history.iter().rev().find(|e| e.kind == "lease").unwrap();
        let file = c.shared.lock().unwrap().history.dir().map(Path::to_path_buf).unwrap();
        let data = history::data_in_file(&file, lease.seq).unwrap();
        assert_eq!((lease.data.as_ref(), lease.sized_s.map(u64::from)), (None, data["sized_s"].as_u64()));
        assert_eq!(data["threads"].as_u64().map(|t| t > 0), Some(true), "{data}");
        assert!(data["sized_s"].as_u64().is_some(), "{data}");
        let why = data["why"].as_str().unwrap_or_default();
        assert!(why.starts_with("soonest done here") && why.contains("m2 45.0 min"), "{why}");
        // The other no longer asking: the one asking takes any.
        clock.advance(ASKING);
        w2.ask(&a2).unwrap();
        let s = c.shared.lock().unwrap();
        let now = s.now();
        // (Past the one m1 was granted, and the one m2 just was.)
        assert!(ts[22..].iter().all(|t| !s.pick_every(&one(t), &a2, now).is_empty()));
    }

    /// Placement on: a task of a kind a worker is measured slower at than this Mac goes to it only
    /// while the head start it was offered with covers the worker's run (its pace, with the margin,
    /// times this Mac's measured time at the kind); one not offered ahead, never; off, as before
    /// (never).
    #[test]
    fn placement_a_slower_worker_gets_a_task_only_with_a_head_start_that_covers_it() {
        let (d, c, m1) = start();
        let clock = store::clock::Virtual::new();
        c.shared.lock().unwrap().clock = clock.clone();
        let ask = Ask {
            worker: "m1".into(),
            kind: "native".into(),
            can: vec!["terrainsub".into()],
            mem_mb: 4096,
            ..Default::default()
        };
        let root = d.path().join("job");
        std::fs::create_dir_all(&root).unwrap();
        let offer = |ahead: Option<f64>| {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            let o = task::Offer {
                owner: 42,
                kind: "terrainsub".into(),
                spec: serde_json::json!({}),
                root: root.clone(),
                inputs: Default::default(),
                mem_mb: 100,
                ahead,
            };
            let o = task::stage(s.tasks.dir(), o).unwrap();
            s.tasks.offer(o, now).unwrap()
        };
        {
            let mut s = c.shared.lock().unwrap();
            // Four times this Mac's time; this Mac's own run of one, 10 s.
            s.tasks.paces.insert(("m1".into(), "terrainsub".into()), 4.0);
            s.tasks.note_here("terrainsub", 10.0);
        }
        let took = |c: &Coordinator| match m1.ask(&ask).unwrap().map(|g| g.work) {
            Some(Granted::Task { id, .. }) => {
                c.shared.lock().unwrap().tasks.close(id);
                Some(id)
            }
            _ => None,
        };
        let plain = offer(None);
        let ahead = offer(Some(6.0));
        // Off: neither (it's slower).
        assert_eq!(took(&c), None);
        c.set_placement(Some(placement(&[])));
        // On: 4 × 1.25 × 10 s = 50 s within the 60 s head start: the one offered ahead.
        assert_eq!(took(&c), Some(ahead));
        // 15 s on, 45 s left: not enough.
        let late = offer(Some(6.0));
        clock.advance(Duration::from_secs(15));
        assert_eq!(took(&c), None);
        assert!(
            c.shared.lock().unwrap().tasks.by_id.contains_key(&late)
                && c.shared.lock().unwrap().tasks.by_id.contains_key(&plain)
        );
        // Measured faster: any, as before.
        c.shared.lock().unwrap().tasks.paces.insert(("m1".into(), "terrainsub".into()), 0.5);
        assert_eq!(took(&c), Some(plain));
    }

    /// The lead's plan leaves out what other workers' leases hold, its own jobs' aside.
    #[test]
    fn the_targets_other_workers_hold_are_theirs_alone() {
        let (_d, c, w, _clock) = every((0, 0));
        measured_offer(&c, "pack", &[("6/1/1", Some((500, 10, 60)))]);
        let own = c.hold("pack", &[("6/1/2".into(), "k".into())]).unwrap();
        let g = w.ask(&every_ask("m1", "pack", 4096, 10_000)).unwrap().unwrap();
        assert_eq!(c.held("pack").len(), 2);
        assert_eq!(c.held_by_others("pack"), ["6/1/1".to_string()].into());
        c.finish(own, &[]);
        w.give_back(g.lease, "the test").unwrap();
        // A cold start of it under way on m1: none of the lead's own meanwhile; once measured, any.
        measured_offer(&c, "lo", &[("3/1/1", None), ("3/1/2", None)]);
        assert!(!c.cold_under_way("lo"), "none under way");
        let own = c.hold("lo", &[("3/1/2".into(), "k".into())]).unwrap();
        assert!(!c.cold_under_way("lo"), "the lead's own isn't another's");
        c.finish(own, &[]);
        let _ = w.ask(&every_ask("m1", "lo", 4096, 10_000)).unwrap().unwrap();
        assert!(c.cold_under_way("lo"));
        c.add_costs(&[(
            cost_key("lo", "3/1/9"),
            Cost { peak_mb: 500, secs: 60, worker: None, v: cost_version("lo"), ..Default::default() },
        )]);
        assert!(!c.cold_under_way("lo"), "measured: not a cold start");
    }

    /// Runs are contiguous in plan order: a target held (by the lead's own job, or another worker's)
    /// ends a run, and the next starts at the front of what's open.
    #[test]
    fn every_step_runs_are_contiguous() {
        let (_d, c, w, _clock) = every((0, 0));
        let m = Some((500, 10, 60));
        measured_offer(&c, "pack", &[("6/1/1", m), ("6/1/2", m), ("6/1/3", m), ("6/1/4", m)]);
        c.hold("pack", &[("6/1/2".into(), "k 6/1/2".into())]).unwrap();
        let a = every_ask("m1", "pack", 4096, 10_000);
        assert_eq!(granted(&w, &a), ["6/1/1"]);
        assert_eq!(granted(&w, &a), ["6/1/3", "6/1/4"]);
    }

    fn w_step(w: &client::Client, a: &Ask) -> Option<String> {
        match w.ask(a).unwrap().map(|g| g.work) {
            Some(Granted::Job { step, targets, .. }) => Some(format!("{step} {}", targets[0].0)),
            _ => None,
        }
    }

    #[test]
    fn a_hand_off_may_touch_only_its_steps_files() {
        let ts = |t: &str| vec![(t.to_string(), "k".to_string())];
        let h = |step: &str, t: &str, files: &[&str], raw: &[(&str, &str)]| {
            let changes = files.iter().map(|l| (l.to_string(), Some(format!("{l}.0000000000000003.pack")))).collect();
            let raw = raw
                .iter()
                .map(|(a, n)| (a.to_string(), buildstore::rawpack::Pack { name: n.to_string(), bytes: 1 }))
                .collect();
            Handoff { changes, done: Some((step.into(), ts(t))), raw, ..Default::default() }
        };
        // A z3 tile's lo pack and its z6 tiles' hi packs; not another z3 tile's.
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h(
                "slope-hi",
                "3/2/2",
                &["layers/slope/lo/3-2-2", "layers/slope/hi/6-16-16", "layers/slope/hi/6-23-23"],
                &[]
            ),
            "slope-hi",
            &ts("3/2/2")
        )
        .is_ok());
        // Part of a lease's targets (a job paused at a safe point, or stopped): those it did, and
        // only their files.
        let two = vec![("3/2/2".to_string(), "k".to_string()), ("3/3/2".to_string(), "k".to_string())];
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h("slope-hi", "3/2/2", &["layers/slope/lo/3-2-2"], &[]),
            "slope-hi",
            &two
        )
        .is_ok());
        assert!(
            check_handoff(
                crate::agent::seam::for_tests(),
                &h("slope-hi", "3/2/2", &["layers/slope/lo/3-2-2", "layers/slope/lo/3-3-2"], &[]),
                "slope-hi",
                &two
            )
            .is_err(),
            "a file of a target it didn't do"
        );
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h("slope-hi", "3/2/2", &["layers/slope/hi/6-24-16"], &[]),
            "slope-hi",
            &ts("3/2/2")
        )
        .is_err());
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h("slope-hi", "3/2/2", &["layers/terrain/hi/6-16-16"], &[]),
            "slope-hi",
            &ts("3/2/2")
        )
        .is_err());
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h("trees", "3/2/2", &["layers/trees-leaf/hi/6-17-17", "layers/trees-cover/lo/3-2-2"], &[]),
            "trees",
            &ts("3/2/2")
        )
        .is_ok());
        // A tree cover z6 tile: its own hi packs and its mid, never its z3 tile's lo pack or another
        // z6 tile's; an assembly isn't a member's.
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h(
                "trees",
                "6/17/17",
                &["layers/trees-leaf/hi/6-17-17", "layers/trees-cover/hi/6-17-17", "work/trees-mid/6-17-17"],
                &[]
            ),
            "trees",
            &ts("6/17/17")
        )
        .is_ok());
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h("trees", "6/17/17", &["layers/trees-cover/lo/3-2-2"], &[]),
            "trees",
            &ts("6/17/17")
        )
        .is_err());
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h("trees", "6/17/17", &["work/trees-mid/6-17-18"], &[]),
            "trees",
            &ts("6/17/17")
        )
        .is_err());
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h("trees-lo", "3/2/2", &["layers/trees-cover/lo/3-2-2"], &[]),
            "trees-lo",
            &ts("3/2/2")
        )
        .is_err());
        assert!(
            saves("trees-lo", "3/2/2", "layers/trees-leaf/lo/3-2-2")
                && !saves("trees-lo", "3/2/2", "layers/trees-leaf/hi/6-16-16")
        );
        // Terrain's and slope's z6 tiles: their hi pack and mid; their assemblies: their lo pack.
        assert!(
            saves("terrain-hi", "6/16/16", "layers/terrain/hi/6-16-16")
                && saves("terrain-hi", "6/16/16", "work/terrain-mid/6-16-16")
        );
        assert!(
            !saves("terrain-hi", "6/16/16", "layers/terrain/lo/3-2-2")
                && !saves("terrain-hi", "6/16/16", "layers/terrain/hi/6-16-17")
                && !saves("terrain-hi", "6/16/16", "work/slope-mid/6-16-16")
        );
        assert!(
            saves("slope-hi", "6/16/16", "layers/slope/hi/6-16-16")
                && saves("slope-hi", "6/16/16", "work/slope-mid/6-16-16")
                && !saves("slope-hi", "6/16/16", "layers/slope/lo/3-2-2")
        );
        assert!(
            saves("terrain-lo", "3/2/2", "layers/terrain/lo/3-2-2")
                && !saves("terrain-lo", "3/2/2", "layers/slope/lo/3-2-2")
                && !saves("terrain-lo", "3/2/2", "layers/terrain/hi/6-16-16")
        );
        assert!(
            saves("slope-lo", "3/2/2", "layers/slope/lo/3-2-2")
                && !saves("slope-lo", "3/2/2", "work/slope-mid/6-16-16")
        );
        // (A z3 tile's whole run, a lease of the scheme before: as it was.)
        assert!(
            saves("terrain-hi", "3/2/2", "layers/terrain/lo/3-2-2")
                && saves("terrain-hi", "3/2/2", "layers/terrain/hi/6-16-16")
        );
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h("pois", "6/1/3", &["work/pois/6-1-3"], &[]),
            "pois",
            &ts("6/1/3")
        )
        .is_ok());
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h("pois", "6/1/3", &["work/peaks/6-1-3"], &[]),
            "pois",
            &ts("6/1/3")
        )
        .is_err());
        // Raw tiles' archives: its own shards, named by their content.
        let terrain = |raw: &[(&str, &str)]| {
            check_handoff(
                crate::agent::seam::for_tests(),
                &h("terrain-hi", "3/2/2", &["layers/terrain/lo/3-2-2"], raw),
                "terrain-hi",
                &ts("3/2/2"),
            )
        };
        assert!(terrain(&[("6-20-21", "6-20-21.0123456789abcdef.tiles"), ("3-2-2", "3-2-2.0123456789abcdef.tiles")])
            .is_ok());
        // Another shard's (an earlier job's tiles, packed with this one's) too, and the root's.
        assert!(
            terrain(&[("6-30-21", "6-30-21.0123456789abcdef.tiles"), ("root", "root.0123456789abcdef.tiles")]).is_ok()
        );
        assert!(terrain(&[("6-64-21", "6-64-21.0123456789abcdef.tiles")]).is_err());
        assert!(terrain(&[("5-20-21", "5-20-21.0123456789abcdef.tiles")]).is_err());
        assert!(terrain(&[("6-020-21", "6-020-21.0123456789abcdef.tiles")]).is_err());
        assert!(terrain(&[("6-20-21", "6-20-22.0123456789abcdef.tiles")]).is_err());
        assert!(terrain(&[("6-20-21", "../6-20-21.0123456789abcdef.tiles")]).is_err());
        let peaks = |a: &str| {
            check_handoff(
                crate::agent::seam::for_tests(),
                &h("peaks", "6/20/21", &["work/peaks/6-20-21"], &[(a, &format!("{a}.0123456789abcdef.tiles"))]),
                "peaks",
                &ts("6/20/21"),
            )
        };
        assert!(
            peaks("6-21-22").is_ok()
                && peaks("3-2-2").is_ok()
                && peaks("6-25-21").is_ok()
                && peaks("../6-25-21").is_err()
        );
        // A step no worker does.
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &h("catalog", "catalog", &[], &[]),
            "catalog",
            &ts("catalog")
        )
        .is_err());
    }

    #[test]
    fn a_member_asks_beats_and_hands_back_once() {
        let (d, c, w) = start();
        let units = vec![
            ("6/1/3".to_string(), "k3".to_string(), 20u64 << 20),
            ("6/1/1".into(), "k1".into(), 10 << 20),
            ("6/1/2".into(), "k2".into(), 500 << 20),
            ("6/1/4".into(), "k4".into(), 30 << 20),
        ];
        measure_units(&c, 4);
        c.add_costs(&[(
            "6/1/2".into(),
            Cost { peak_mb: 5000, secs: 60, worker: None, v: cost_version("unit"), ..Default::default() },
        )]);
        c.offer_units("2026-09-28", units.clone());
        // This Mac's own job holds 6/1/4.
        let own = c.hold("unit", &[("6/1/4".into(), "k4".into())]).unwrap();
        // A run from the front, not what this Mac builds, ended by one needing more than it spares
        // (6/1/2, 5 GB); the pass comes with it.
        let g = w.ask(&ask(4096)).unwrap().unwrap();
        let Granted::Job { targets, pass, .. } = &g.work else { panic!() };
        assert_eq!(targets, &vec![("6/1/3".to_string(), "k3".to_string()), ("6/1/1".into(), "k1".into())]);
        assert_eq!(pass, "2026-09-28");
        assert!(w.ask(&ask(4096)).unwrap().is_none(), "held: nothing left");
        assert!(w.beat(g.lease, Some("1/2 z3 tiles")).unwrap());
        // A hand-off naming another z6 tile's files is refused; its own, journaled whole.
        // (Its raw tiles' archives, on the NAS whatever became of it, kept for naming: the well
        // named alone.)
        let mut bad = handoff(&[("6/1/3", "k3"), ("6/1/1", "k1")]);
        bad.changes.insert("base/6-9-9".into(), None);
        bad.raw = vec![
            ("6-1-1".into(), buildstore::rawpack::Pack { name: "6-1-1.0123456789abcdef.tiles".into(), bytes: 9 }),
            ("6-1-1".into(), buildstore::rawpack::Pack { name: "../x.tiles".into(), bytes: 9 }),
        ];
        assert!(matches!(
            w.done(&Done { lease: g.lease, handoff: Some(bad), ..Default::default() }).unwrap(),
            client::Handed::Refused(_)
        ));
        let kept = buildstore::handoff::waiting_in(&c.journal()).unwrap();
        assert_eq!(kept.len(), 1);
        assert!(
            kept[0].0.parent().unwrap().ends_with(buildstore::handoff::RAW_AGAIN)
                && kept[0].1.done.is_none()
                && kept[0].1.changes.is_empty()
        );
        assert_eq!(
            kept[0].1.raw.iter().map(|r| r.1.name.as_str()).collect::<Vec<_>>(),
            ["6-1-1.0123456789abcdef.tiles"]
        );
        std::fs::remove_file(&kept[0].0).unwrap();
        assert_eq!(
            w.done(&Done {
                lease: g.lease,
                handoff: Some(handoff(&[("6/1/3", "k3"), ("6/1/1", "k1")])),
                costs: vec![(
                    "6/1/3".into(),
                    Cost { peak_mb: 2000, secs: 300, worker: None, v: 0, ..Default::default() }
                )],
                ..Default::default()
            })
            .unwrap(),
            client::Handed::Taken
        );
        let waiting = buildstore::handoff::waiting_in(&c.journal()).unwrap();
        assert_eq!(waiting.len(), 1);
        assert!(waiting[0].1.done.is_some() && waiting[0].1.changes.contains_key("base/6-1-3"));
        assert!(!w.beat(g.lease, None).unwrap(), "the lease ended with its hand-off");
        // (Task #1103: its cost kept with the run that measured it, its lease's.)
        let run = jobrt::jobid::JobId { epoch: g.epoch, n: g.lease };
        assert!(c.shared.lock().unwrap().costs.values().any(|c| c.secs == 300 && c.job == Some(run)));
        // Done: not offered again before the plan shows it, nor after under the same key; again
        // under a new key.
        assert!(w.ask(&ask(4096)).unwrap().is_none());
        c.offer_units("2026-09-28", units.clone());
        assert!(w.ask(&ask(4096)).unwrap().is_none());
        // A second hand-off for the ended lease: gone.
        assert_eq!(
            w.done(&Done {
                lease: g.lease,
                handoff: Some(handoff(&[("6/1/3", "k3"), ("6/1/1", "k1")])),
                ..Default::default()
            })
            .unwrap(),
            client::Handed::Gone
        );
        c.finish(own, &[("6/1/4".to_string(), "k4".to_string())]);
        let mut changed = units.clone();
        changed[1].1 = "k1b".into();
        c.offer_units("2026-09-28", changed);
        let g2 = w.ask(&ask(4096)).unwrap().unwrap();
        let Granted::Job { targets, .. } = &g2.work else { panic!() };
        assert_eq!(targets, &vec![("6/1/1".to_string(), "k1b".to_string())]);
        // It fails: not offered to it again for a while.
        w.fail(g2.lease, "boom", None).unwrap();
        assert!(w.ask(&ask(4096)).unwrap().is_none());
        // What 6/1/3 cost is learned.
        assert_eq!(c.shared.lock().unwrap().costs["6/1/3"].peak_mb, 2000);
        // The wrong token: refused.
        let bad = client::Client::at(w.urls().to_vec(), "nope".into(), "m1");
        assert!(bad.ask(&ask(4096)).is_err());
        drop(d);
    }

    #[test]
    fn a_hand_off_may_touch_only_its_units_files() {
        let ts = vec![("6/1/3".to_string(), "k3".to_string())];
        let ok = handoff(&[("6/1/3", "k3")]);
        assert!(check_handoff(crate::agent::seam::for_tests(), &ok, "unit", &ts).is_ok());
        let with = |l: &str, v: Option<&str>| {
            let mut h = ok.clone();
            h.changes.insert(l.into(), v.map(str::to_string));
            check_handoff(crate::agent::seam::for_tests(), &h, "unit", &ts)
        };
        assert!(with("global/roads/6-1-3", Some("global/roads/6-1-3.0000000000000004.roads")).is_ok());
        assert!(with("layers/grid-canopy/hi/6-1-3", None).is_ok());
        // Another step's file of the same tile, another z6 tile's, a value that isn't its content name.
        assert!(with("sources/osm/2026-09-28/pieces/6-1-3", None).is_err());
        assert!(with("work/pois/6-1-3", None).is_err());
        assert!(with("global/roads/6-1-3", Some("../../../../etc/passwd")).is_err());
        assert!(with("global/roads/6-1-3", Some("base/6-1-3.0000000000000003.base")).is_err());
        // An upload it says it checked must be one of its own.
        let mut h = ok.clone();
        h.checked.push("base/6-9-9.0000000000000009.base".into());
        assert!(check_handoff(crate::agent::seam::for_tests(), &h, "unit", &ts).is_err());
        let mut h = ok.clone();
        h.pending.insert("base/6-1-3.0000000000000003.base".into());
        h.checked.push("base/6-1-3.0000000000000003.base".into());
        assert!(check_handoff(crate::agent::seam::for_tests(), &h, "unit", &ts).is_ok());
        // Not its lease's record.
        assert!(check_handoff(
            crate::agent::seam::for_tests(),
            &ok,
            "unit",
            &[("6/1/4".to_string(), "k4".to_string())]
        )
        .is_err());
    }

    #[test]
    fn the_page_is_over_https_where_tailscale_serves_it() {
        let v = serde_json::json!({ "TCP": { "443": { "HTTPS": true } }, "Web": { "mac.tail1.ts.net:443": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:8090" } } } } }); // (pool port: not bound)
        assert_eq!(coordwire::net::https_in(&v, 8090).as_deref(), Some("https://mac.tail1.ts.net/"));
        assert_eq!(coordwire::net::https_in(&v, 8091), None);
        assert_eq!(coordwire::net::https_in(&serde_json::json!({}), 8090), None);
        // The map's own port, beside it; one under a path doesn't serve the pages' /api/….
        let both = serde_json::json!({ "Web": { "mac.tail1.ts.net:443": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:8090" }, "/map": { "Proxy": "http://127.0.0.1:8080" } } }, "mac.tail1.ts.net:8443": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:18085" } } } } }); // (pool port: not bound)
        assert_eq!(coordwire::net::https_in(&both, 18085).as_deref(), Some("https://mac.tail1.ts.net:8443/"));
        assert_eq!(coordwire::net::https_in(&both, 8080), None);
    }

    #[test]
    fn stalled_idle_and_bogus_connections_dont_stop_it() {
        use std::io::{Read, Write};
        let (_d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let token = c.contact.token.clone();
        let mut held = Vec::new();
        // Headers never finished, connections never used, bodies announced (with the token) and
        // never sent, and a length past what exists.
        for i in 0..40 {
            let mut s = std::net::TcpStream::connect(&addr).unwrap();
            match i % 4 {
                0 => s.write_all(b"POST /work/ask HTTP/1.1\r\nHost: x\r\nContent-Ty").unwrap(),
                1 => {}
                2 => s.write_all(format!("POST /work/ask HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: 5000\r\n\r\n").as_bytes()).unwrap(),
                _ => s.write_all(b"POST /work/ask HTTP/1.1\r\nHost: x\r\nContent-Length: 18446744073709551615\r\n\r\n").unwrap(),
            }
            held.push(s);
        }
        // A worker is still answered, and a job too.
        c.offer_units("p", vec![("6/1/1".into(), "k1".into(), 1 << 20)]);
        assert!(w.ask(&ask(4096)).unwrap().is_some());
        let job = client::Client::at(w.urls(), c.job_token.clone(), "job");
        assert_eq!(job.post_json("/task/workers", &serde_json::json!({ "kind": "tail" })).unwrap().0, 200);
        // A job's request with the workers' token: refused.
        let as_job = client::Client::at(w.urls(), c.contact.token.clone(), "job");
        assert!(as_job.post_json("/task/workers", &serde_json::json!({})).is_err());
        // The page, at the address everything gives, without a token.
        let mut s = std::net::TcpStream::connect(&addr).unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
        let mut page = String::new();
        s.read_to_string(&mut page).unwrap();
        assert!(page.starts_with("HTTP/1.1 200") && page.contains("Scenic build"), "{}", &page[..page.len().min(200)]);
        // The page's manifest and icons, likewise.
        let get = |path: &str| {
            let mut s = std::net::TcpStream::connect(&addr).unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
            let mut b = Vec::new();
            s.read_to_end(&mut b).unwrap();
            b
        };
        let manifest = String::from_utf8(get("/manifest.webmanifest")).unwrap();
        assert!(
            manifest.starts_with("HTTP/1.1 200")
                && manifest.contains("application/manifest+json")
                && manifest.contains("\"start_url\": \"./\"")
        );
        // (The page's version: in the page served, and on every answer, the page's own or not; and
        // no service worker.)
        let version = http::page_version();
        // (A job's page, task #1105, likewise: any id, the page reads it.)
        for path in ["/", "/index.html", "/job/5-1794000000001"] {
            let r = String::from_utf8(get(path)).unwrap();
            assert!(
                r.starts_with("HTTP/1.1 200")
                    && r.contains(&format!("content=\"{version}\""))
                    && !r.contains("__VERSION__"),
                "{path}: the version is in the page"
            );
        }
        for path in ["/", "/dash.js", "/api/nope"] {
            let r = String::from_utf8(get(path)).unwrap().to_ascii_lowercase();
            assert!(r.contains(&format!("\r\nx-page-version: {version}\r\n")), "{path}: {r}");
        }
        // (The worker the page had: one that ends itself, keeping nothing.)
        let sw = String::from_utf8(get("/sw.js")).unwrap();
        assert!(
            sw.starts_with("HTTP/1.1 200")
                && sw.contains("self.registration.unregister()")
                && !sw.contains("\"fetch\""),
            "{sw}"
        );
        let icon = get("/icons/icon-192.png");
        assert!(icon.starts_with(b"HTTP/1.1 200") && icon.windows(8).any(|w| w == b"\x89PNG\r\n\x1a\n"));
        // (Task #792, the server's own layers: the page gzipped for a client that asks, a PNG never.)
        let get_gz = |path: &str| {
            let mut s = std::net::TcpStream::connect(&addr).unwrap();
            s.write_all(
                format!("GET {path} HTTP/1.1\r\nHost: x\r\nAccept-Encoding: gzip\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .unwrap();
            let mut b = Vec::new();
            s.read_to_end(&mut b).unwrap();
            String::from_utf8_lossy(&b[..b.windows(4).position(|x| x == b"\r\n\r\n").unwrap()]).to_ascii_lowercase()
        };
        let page = get_gz("/");
        assert!(page.contains("content-encoding: gzip") && page.contains("vary: accept-encoding"), "{page}");
        assert!(!get_gz("/icons/icon-192.png").contains("content-encoding"));
        // (No page under /work/ (task #1101): refused, as any path not one.)
        assert!(String::from_utf8(get("/work/")).unwrap().starts_with("HTTP/1.1 403"));
        assert!(String::from_utf8(get("/work/dash.js")).unwrap().starts_with("HTTP/1.1 403"));
        // A connection whose headers don't come is closed by the server once their time is up, not
        // before. (Timed from before it's made: the server's clock can't start before this one,
        // however slowly this test's thread goes on. This end's own wait is a watchdog: a read that
        // runs it out means the server never closed it, which a busy Mac doesn't explain. Its time
        // 2 s, not `HEADERS_MAX`'s 20, #1112: set for this connection alone, the held ones above
        // kept stalled while the worker was answered.)
        let headers_max = Duration::from_secs(2);
        c.shared
            .lock()
            .unwrap()
            .headers_max_ms
            .store(headers_max.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
        let t = Instant::now();
        let mut slow = std::net::TcpStream::connect(&addr).unwrap();
        slow.write_all(b"GET / HTTP/1.1\r\nHost").unwrap();
        slow.set_read_timeout(Some(store::testkit::WATCHDOG)).unwrap();
        let mut b = [0u8; 64];
        match slow.read(&mut b) {
            Ok(n) => assert!(
                t.elapsed() >= headers_max,
                "closed after {:?} with {n} bytes, before the headers' time was up",
                t.elapsed()
            ),
            Err(e) => panic!("the server never closed it: no answer in {:?} ({e})", t.elapsed()),
        }
        drop(held);
    }

    #[test]
    fn leases_and_the_token_outlive_a_restart() {
        let (d, c, w) = start();
        measure_units(&c, 2);
        c.offer_units("p", vec![("6/1/1".into(), "k1".into(), 1 << 20), ("6/1/2".into(), "k2".into(), 1 << 20)]);
        let own = c.hold("unit", &[("6/1/2".into(), "k2".into())]).unwrap();
        let g = w.ask(&Ask { ..ask(4096) }).unwrap().unwrap();
        let token = c.contact.token.clone();
        let job_token = c.job_token.clone();
        drop(c);
        // (A new port: the old listener's threads live on in this process.)
        let (c2, port) = start_for_test(&d.path().join("coord"), "m4", "");
        assert_eq!(c2.contact.token, token);
        // A job left running across its agent's restart (taken over) offers through the new one
        // with the token it was started with (#906).
        assert_eq!(c2.job_token, job_token);
        let job = client::Client::at(vec![format!("http://127.0.0.1:{port}")], job_token, "job");
        assert_eq!(job.post_json("/task/workers", &serde_json::json!({ "kind": "tail" })).unwrap().0, 200);
        let w2 = client::Client::at(vec![format!("http://127.0.0.1:{port}")], token, "m1");
        assert!(w2.beat(g.lease, None).unwrap(), "the member's lease lives on");
        assert!(!c2.renew(own, None), "this Mac's own ended with its agent");
        assert_eq!(
            w2.done(&Done { lease: g.lease, handoff: Some(handoff(&[("6/1/1", "k1")])), ..Default::default() })
                .unwrap(),
            client::Handed::Taken
        );
    }

    /// Task #1103: a lead restarted with its state lost (its store and files gone) and its clock
    /// behind what it gave (set back, or the numbers its clock gave ahead) gives no lease number its
    /// history names, so no job id twice; the history's events from before job ids (`lease`, a
    /// number) are read as such.
    #[test]
    fn a_restart_with_its_state_lost_gives_no_number_its_history_names() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("coord");
        let ahead = unix_now() * 1000 + 3_600_000;
        let (c, _) = start_for_test(&dir, "m4", "");
        c.note(history::Event {
            worker: Some("m1".into()),
            job: Some(jobrt::jobid::JobId { epoch: 3, n: ahead }),
            ..history::Event::new("lease")
        });
        c.stop();
        drop(c);
        std::fs::remove_dir_all(dir.join("store")).ok();
        std::fs::remove_file(dir.join("leases.json")).ok();
        let (c, _) = start_for_test(&dir, "m4", "");
        let n = c.hold("unit", &[("6/1/1".into(), "k1".into())]).unwrap();
        assert!(n > ahead, "{n} past {ahead}");
        // (A line from before job ids: its lease's number alone, under `lease`.)
        let old: history::Event = serde_json::from_str(&format!(r#"{{"kind":"done","lease":{}}}"#, ahead + 5)).unwrap();
        assert_eq!(old.job, Some(jobrt::jobid::JobId { epoch: 0, n: ahead + 5 }));
        assert!(serde_json::to_string(&old).unwrap().contains(&format!(r#""job":"0-{}""#, ahead + 5)));
    }

    /// Task #1183: the map's head an app before it kept in the store for a next lead (`map-head`)
    /// is deleted as the store opens; the rest stays.
    #[test]
    fn a_document_no_code_keeps_is_deleted_as_the_store_opens() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("coord");
        let s = crate::pool::store::Store::open(&dir.join("store"), store::clock::real()).unwrap();
        let seq = s.submit(
            [("map-head".to_string(), serde_json::json!(2717)), ("settings".to_string(), serde_json::json!({}))].into(),
            Vec::new(),
        );
        assert!(s.wait(seq, crate::pool::store::DURABLE_WAIT));
        s.stop();
        drop(s);
        let (c, _) = start_for_test(&dir, "m4", "");
        c.stop();
        drop(c);
        let s = crate::pool::store::Store::open(&dir.join("store"), store::clock::real()).unwrap();
        assert_eq!((s.doc("map-head"), s.doc("settings")), (None, Some(serde_json::json!({}))));
    }

    /// A coordinator on every address holds its jobs' loopback address too: no process binds
    /// 127.0.0.1 on its port beside it (a test's coordinator once did, on the mini, and took the
    /// lead's jobs' requests, refusing their token: #906); its jobs reach it there.
    #[test]
    fn a_wildcard_coordinator_holds_its_jobs_loopback() {
        let d = tempfile::tempdir().unwrap();
        let l = store::spawn::listen(("0.0.0.0", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let c = Coordinator::start_on(crate::agent::seam::for_tests(), &d.path().join("coord"), l, "m4", "").unwrap();
        let taken = port_free(port).unwrap_err();
        assert_eq!(taken.kind(), std::io::ErrorKind::AddrInUse, "{taken}");
        let job = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.job_token.clone(), "job");
        assert_eq!(job.post_json("/task/workers", &serde_json::json!({ "kind": "tail" })).unwrap().0, 200);
        c.stop();
        // (Both kept as it stops, held still: the next coordinator of this process takes both.)
        assert_eq!(port_free(port).unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
        let next = Coordinator::start(crate::agent::seam::for_tests(), &d.path().join("next"), port, "m4", "").unwrap();
        let job = client::Client::at(vec![format!("http://127.0.0.1:{port}")], next.job_token.clone(), "job");
        assert_eq!(job.post_json("/task/workers", &serde_json::json!({ "kind": "tail" })).unwrap().0, 200);
        next.stop();
    }

    /// A test's coordinator whose jobs' loopback address is another process's (a test's running
    /// beside) fails at once, never waiting (#914); a test listening anew on a port this process
    /// kept no listener of is refused at once too.
    #[test]
    fn a_test_s_coordinator_never_waits_for_a_port() {
        let d = tempfile::tempdir().unwrap();
        let other = store::spawn::listen(("127.0.0.1", 0)).unwrap();
        let port = other.local_addr().unwrap().port();
        let l = store::spawn::listen(("0.0.0.0", port)).unwrap();
        let e = Coordinator::start_on(crate::agent::seam::for_tests(), &d.path().join("coord"), l, "m4", "")
            .err()
            .expect("refused");
        assert!(format!("{e:#}").contains("doesn't wait"), "{e:#}");
        // (Its port no longer this process's: a test listening there anew is refused.)
        let refused = std::panic::catch_unwind(|| listeners_on(port).map(drop));
        assert!(refused.is_err(), "listened anew on {port}");
        store::spawn::sockets(|| drop(other));
    }

    /// Its jobs' loopback address another process's: the coordinator waits, never serving beside
    /// it, and starts once it's let go (an agent before a restart, still letting go: #906).
    #[test]
    fn a_coordinator_whose_loopback_is_taken_starts_once_it_is_free() {
        use std::sync::atomic::{AtomicBool, Ordering};
        LOOPBACK_WAITS.with(|w| w.set(true));
        let d = tempfile::tempdir().unwrap();
        let other = store::spawn::listen(("127.0.0.1", 0)).unwrap();
        let port = other.local_addr().unwrap().port();
        let l = store::spawn::listen(("0.0.0.0", port)).unwrap();
        let let_go = Arc::new(AtomicBool::new(false));
        let lg = let_go.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(LOOPBACK_RETRY * 2); // (absence: it doesn't start meanwhile)
            lg.store(true, Ordering::SeqCst);
            store::spawn::sockets(|| drop(other));
        });
        let c = Coordinator::start_on(crate::agent::seam::for_tests(), &d.path().join("coord"), l, "m4", "").unwrap();
        assert!(let_go.load(Ordering::SeqCst), "started beside the other process");
        t.join().unwrap();
        let job = client::Client::at(vec![format!("http://127.0.0.1:{port}")], c.job_token.clone(), "job");
        assert_eq!(job.post_json("/task/workers", &serde_json::json!({ "kind": "tail" })).unwrap().0, 200);
        c.stop();
    }

    /// A request as a browser, a page or a proxy sends it, straight to `addr`: `headers` over the
    /// usual ones (Host x, JSON); the answer's status, where a redirect leads, and its JSON.
    fn send(
        addr: &str,
        method: &str,
        path: &str,
        key: Option<&str>,
        headers: &[(&str, &str)],
        body: &serde_json::Value,
    ) -> (u16, String, serde_json::Value) {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        let b = body.to_string();
        let mut h: Vec<(String, String)> =
            [("Host", "x"), ("Content-Type", "application/json"), ("X-Worker", "a page")]
                .iter()
                .filter(|(k, _)| !headers.iter().any(|(o, _)| o.eq_ignore_ascii_case(k)))
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
        h.extend(headers.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        if let Some(k) = key {
            h.push(("Authorization".into(), format!("Bearer {k}")));
        }
        let head: String = h.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
        // (Written in one piece: a refusal answered once the head is in closes the connection, and
        // a body written after it, as on a loaded Mac, has the connection reset, the answer lost.)
        s.write_all(
            format!("{method} {path} HTTP/1.1\r\n{head}Content-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                .as_bytes(),
        )
        .unwrap();
        let mut r = Vec::new();
        s.read_to_end(&mut r).unwrap();
        let text = String::from_utf8_lossy(&r).to_string();
        let code = text.split(' ').nth(1).unwrap().parse().unwrap();
        let location = text
            .lines()
            .find_map(|l| l.strip_prefix("location: ").or_else(|| l.strip_prefix("Location: ")))
            .unwrap_or("")
            .trim()
            .to_string();
        let json = text.split("\r\n\r\n").nth(1).and_then(|b| serde_json::from_str(b.trim()).ok()).unwrap_or_default();
        (code, location, json)
    }

    #[test]
    fn the_build_page_reads_and_helps_without_a_key() {
        let (_d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let ask = |method: &str, path: &str, key: Option<&str>| -> (u16, String) {
            let (code, location, _) = send(&addr, method, path, key, &[], &serde_json::json!({}));
            (code, location)
        };
        // The page and what its dashboard reads: no key.
        assert_eq!(ask("GET", "/", None).0, 200);
        assert_eq!(ask("POST", "/api/swarm", None).0, 200);
        assert_eq!(ask("POST", "/api/history", None).0, 200);
        let (code, _, steps) = send(&addr, "POST", "/api/steps", None, &[], &serde_json::json!({}));
        assert_eq!(code, 200);
        assert_eq!(steps["steps"][0]["id"], "osm-pass");
        assert_eq!(steps["stages"][0]["id"], "pass");
        // Pausing: no key; the agents' own requests: the build's key.
        assert_eq!(ask("POST", "/api/pause", None).0, 200);
        assert_eq!(ask("POST", "/work/cancel", None).0, 403);
        assert_eq!(ask("POST", "/api/pause", Some(&c.contact.token)).0, 200);
        // (A wrong key is refused, so an agent with an old one reads the new one.)
        assert_eq!(ask("POST", "/api/pause", Some("0123456789abcdef0123456789abcdef")).0, 401);
        // (The page's addresses before task #1101, under /work/: not answered.)
        assert_eq!(ask("GET", "/work/", None).0, 403);
        assert_eq!(ask("POST", "/work/swarm", None).0, 403);
        assert_eq!(ask("POST", "/work/pause", Some(&c.contact.token)).0, 404);
    }

    /// docs/pool.md §10, The build page: a member's port refuses its page, the page's files and data
    /// and the owner's asks (404, no redirect, no page of its own), from an address typed or a page
    /// of its own origin; the lead's page asking this Mac's `/api/live` and `/api/settings` from
    /// its origin, `sw.js` and the jobs' calls are answered here.
    #[test]
    fn a_members_port_refuses_the_leads_page() {
        let (_d, b, w) = start_broker();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let home = tempfile::tempdir().unwrap();
        b.set_settings(home.path(), None);
        let get = |path: &str, h: &[(&str, &str)]| send(&addr, "GET", path, None, h, &serde_json::json!({}));
        for p in ["/?x=1", "/index.html", "/dash.js", "/job/5-12", "/api/job/5-12"] {
            let (code, location, _) = get(p, &[]);
            assert_eq!((code, location.as_str()), (404, ""), "{p}");
        }
        // (Through `tailscale serve` alike.)
        let proxied = [("X-Forwarded-Host", "m4.tail1.ts.net"), ("X-Forwarded-For", "100.101.1.2")];
        assert_eq!(get("/", &proxied).0, 404);
        // (The worker that ends the page's old one: answered here.)
        assert_eq!(get("/sw.js", &[]).0, 200);
        // (The page's addresses before task #1101: not answered.)
        assert_eq!(get("/work/", &[]).0, 403);
        let post = |path: &str, h: &[(&str, &str)]| send(&addr, "POST", path, None, h, &serde_json::json!({})).0;
        for p in ["/api/swarm", "/api/history", "/api/pause", "/api/act", "/api/settings", "/api/hold"] {
            assert_eq!(post(p, &[]), 404, "{p}");
        }
        // The lead's page, from its origin (CORS allows it): this Mac's settings, answered here.
        let own = brokers::Broker { urls: vec!["http://100.64.0.6:8090".into()], ..Default::default() };
        b.set_brokers(Some(brokers::Brokers::new(Vec::new(), &own)));
        assert_eq!(post("/api/settings", &[("Origin", "http://100.64.0.6:8090")]), 200);
        assert_eq!(post("/api/live", &[]), 503, "answered here: no live store given");
        // (A job's call, with its key: answered here.)
        let (code, _, _) = send(&addr, "POST", "/work/beat", Some(b.job_token()), &[], &serde_json::json!({}));
        assert_ne!(code, 404);
    }

    /// Task #871 step 3: this Mac's pause from any device, through its agent's control (answered
    /// once it takes it up, by its watcher's event).
    #[test]
    fn a_hold_is_answered_by_the_agents_control() {
        let (_d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let far = [("X-Forwarded-For", "100.101.1.2")];
        let held = serde_json::json!({ "held": true });
        assert_eq!(send(&addr, "POST", "/api/hold", None, &far, &held).0, 503, "no folder said yet");
        let home = tempfile::tempdir().unwrap();
        c.set_settings(home.path(), None);
        let hold = crate::agent::bus::Snap::new(jobrt::control::HoldState::default());
        let (beat, _beats) = std::sync::mpsc::channel();
        let mut control = crate::agent::asks::Handle::new(home.path().to_path_buf(), hold.clone(), beat);
        // (Only an answer ends the request's wait, and only the watcher's event takes the ask up:
        // no sweep comes in the watchdog's time. Answered at all is answered at once, however
        // loaded the Mac: #910.)
        c.shared.lock().unwrap().hold_wait = store::testkit::WATCHDOG;
        control.never_sweep();
        control.spawn();
        let (code, _, b) = send(&addr, "POST", "/api/hold", None, &far, &held);
        assert_eq!((code, b["ok"].as_bool()), (200, Some(true)), "{b}");
        assert!(hold.get().held.as_ref().is_some_and(|h| h.by == "the build page (100.101.1.2)"));
        assert!(jobrt::control::read_hold(home.path()).held.is_some());
        let (code, _, b) = send(&addr, "POST", "/api/hold", None, &far, &serde_json::json!({ "held": false }));
        assert_eq!((code, b["ok"].as_bool()), (200, Some(true)), "{b}");
        assert!(hold.get().held.is_none());
        assert_eq!(send(&addr, "POST", "/api/hold", None, &far, &serde_json::json!({})).0, 400);
    }

    #[test]
    fn the_build_pages_settings_go_through_the_commands_own_functions() {
        // (Task #521) `/api/settings` from any device: read, set and cleared in this Mac's agent's
        // folder and on the NAS, as `scenic in-use|memory|room|nas-room` would; a bad ask changes
        // nothing.
        let (_d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let far = [("X-Forwarded-For", "100.101.1.2")];
        let post = |b: serde_json::Value| send(&addr, "POST", "/api/settings", None, &far, &b);
        assert_eq!(post(serde_json::json!({})).0, 503, "no folder said yet");
        let (home, nas) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        c.set_settings(home.path(), Some(&store::nasfs::NasRoot::local_for_test(nas.path())));
        let (code, _, v) = post(serde_json::json!({}));
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["memory"]["set"], false);
        let (code, _, v) = post(serde_json::json!({ "in_use": 0, "memory": "2", "room": 1, "nas_room": "3 GB" }));
        assert_eq!(code, 200, "{v}");
        assert_eq!(crate::agent::share::read(home.path()).unwrap().cores, Some(0));
        let m = crate::agent::memfloor::read(home.path()).unwrap();
        assert!(m.mb == 2048 && m.by == "the build page (100.101.1.2)", "{m:?}");
        assert_eq!(crate::agent::room::target(home.path()).unwrap().bytes, 1 << 30);
        assert_eq!(
            crate::agent::room::nas_reserve(&store::nasfs::NasRoot::local_for_test(nas.path())).unwrap().bytes,
            3 << 30
        );
        assert_eq!(v["nas_room"]["bytes"], 3u64 << 30);
        assert_eq!(post(serde_json::json!({ "memory": "0.1" })).0, 400);
        assert_eq!(post(serde_json::json!({ "in_use": [1] })).0, 400);
        assert_eq!(crate::agent::memfloor::read(home.path()).unwrap().mb, 2048);
        let (code, _, v) =
            post(serde_json::json!({ "in_use": "off", "memory": "off", "room": "off", "nas_room": "off" }));
        assert_eq!(code, 200, "{v}");
        assert!(
            crate::agent::share::read(home.path()).is_none() && crate::agent::memfloor::read(home.path()).is_none()
        );
        assert!(
            crate::agent::room::target(home.path()).is_none()
                && crate::agent::room::nas_reserve(&store::nasfs::NasRoot::local_for_test(nas.path())).is_none()
        );
        c.set_settings(home.path(), None);
        assert_eq!(post(serde_json::json!({ "nas_room": "3" })).0, 400, "the NAS away");
        assert_eq!(post(serde_json::json!({ "room": "off" })).0, 200, "the NAS away: this Mac's still");
    }

    /// Task #922: `/api/asked` from any device (the lead's page asks each Mac's): this Mac's asks
    /// the lead refused, not yet seen, and the page's Dismiss marking one seen.
    #[test]
    fn the_build_page_reads_a_macs_refused_asks_and_marks_one_seen() {
        use crate::agent::answered::{self, Answered};
        let (_d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let far = [("X-Forwarded-For", "100.101.1.2")];
        let post = |b: serde_json::Value| send(&addr, "POST", "/api/asked", None, &far, &b);
        assert_eq!(post(serde_json::json!({})).0, 503, "no folder said yet");
        let home = tempfile::tempdir().unwrap();
        c.set_settings(home.path(), None);
        answered::note(
            home.path(),
            Answered::new("setting x", "set x", 7, Some("not a setting the lead takes".into())),
        );
        let (code, _, v) = post(serde_json::json!({}));
        assert_eq!((code, v["refused"][0]["key"].as_str()), (200, Some("setting x")), "{v}");
        assert_eq!(post(serde_json::json!({ "seen": { "key": "setting x" } })).0, 400, "which ask");
        let (code, _, v) = post(serde_json::json!({ "seen": { "key": "setting x", "at": 7 } }));
        assert_eq!((code, v["refused"].as_array().map(Vec::len)), (200, Some(0)), "{v}");
    }

    #[test]
    fn a_retry_forgets_a_targets_failures_by_every_worker() {
        // (Task #409 phase 3) a page's retry: no worker held off the target any more.
        let (_d, c, _w) = start();
        {
            let mut s = c.shared.lock().unwrap();
            let now = s.now();
            for (w, k) in [("m1", "6/1/2"), ("m2", "6/1/2"), ("m1", "slope-hi 6/1/2"), ("m1", "6/1/3")] {
                s.failed.insert((w.into(), k.into()), (now, 1));
            }
        }
        assert_eq!(c.clear_failed(Some("unit"), "6/1/2", "a test"), 2);
        assert_eq!(c.clear_failed(None, "6/1/2", "a test"), 1, "any step's");
        let left: Vec<String> = c.shared.lock().unwrap().failed.keys().map(|k| k.1.clone()).collect();
        assert_eq!(left, ["6/1/3"]);
        // (Kept so: the state the lead writes per term, read again by a restart's take-up.)
        let kept: Vec<String> = c.pool_state().failed.iter().map(|f| f.1.clone()).collect();
        assert_eq!(kept, ["6/1/3"]);
    }

    #[test]
    fn a_viewer_refuses_the_page_does_nothing_else_and_keeps_nothing() {
        // (Task #409 review; docs/pool.md §10, The build page) a member with no broker (tasks brokered by every
        // member off): the page refused, it's the lead's; its live store, settings and hold; every
        // other call refused, its key's or not; nothing written but its token, in its scratch.
        let (listener, port) = test_listener();
        let v = Coordinator::viewer(crate::agent::seam::for_tests(), listener, "m1", "1.2.3").unwrap();
        let addr = format!("127.0.0.1:{port}");
        let ask = |path: &str, key: Option<&str>| send(&addr, "POST", path, key, &[], &serde_json::json!({})).0;
        let get = || send(&addr, "GET", "/", None, &[], &serde_json::json!({}));
        assert_eq!(get().0, 404, "the page is the lead's");
        assert_eq!(ask("/api/swarm", None), 404);
        assert_eq!(ask("/api/steps", None), 404);
        let far = |path: &str| {
            send(
                &addr,
                "POST",
                path,
                None,
                &[("X-Forwarded-For", "100.101.1.2"), ("Origin", "http://100.64.0.6:8090")],
                &serde_json::json!({ "cancel": { "target": "6/1/2" } }),
            )
            .0
        };
        for p in ["/api/pause", "/work/ask", "/work/beat", "/work/cancel", "/api/act", "/api/inputs"] {
            assert_eq!(ask(p, Some(&v.contact.token)), 403, "{p} with its key");
        }
        // (The lead's page, from its origin: this Mac's settings alone; the build's asks are the lead's.)
        let own = brokers::Broker { urls: vec!["http://100.64.0.6:8090".into()], ..Default::default() };
        v.set_brokers(Some(brokers::Brokers::new(Vec::new(), &own)));
        for p in ["/work/ask", "/work/beat", "/work/cancel", "/api/act", "/api/pause", "/api/inputs"] {
            assert_eq!(far(p), 403, "{p} from the lead's page");
        }
        assert_eq!(far("/api/settings"), 503, "answered here: no folder said yet");
        assert!(v.take_page_acts().is_empty());
        assert_eq!(v.shared.lock().unwrap().history.seq(), 0, "no history of its own");
        let dir = v.shared.lock().unwrap().dir.clone();
        let mut kept: Vec<String> =
            std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        kept.sort();
        assert_eq!(kept, ["workers-token"]);
        assert!(dir.starts_with(std::env::temp_dir()));
        // Its scratch goes as it stops; a dead process's goes as the next starts.
        v.stop();
        assert!(!dir.exists());
        let stale = std::env::temp_dir().join(format!("scenic-viewer-{}-1", i32::MAX - 7));
        std::fs::create_dir_all(&stale).unwrap();
        let (listener, _) = test_listener();
        let next = Coordinator::viewer(crate::agent::seam::for_tests(), listener, "m1", "1.2.3").unwrap();
        assert!(!stale.exists());
        next.stop();
    }

    #[test]
    fn the_leads_page_has_its_pause_from_memory() {
        // (Task #673 review) the lead's NAS mirror waits for its agent's next loop: its own pages
        // see a press at once.
        let (d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let root = d.path().join("nas");
        std::fs::create_dir_all(&root).unwrap();
        let pv = crate::agent::pageview::PageView::new();
        let files: Arc<dyn crate::agent::pageview::Lead> = Arc::new(crate::agent::pageview::tests::Files(root.clone()));
        pv.set_inputs(crate::agent::pageview::Inputs {
            lead: crate::agent::pageview::LeadAt(Some(files)),
            ..Default::default()
        });
        pv.touch();
        assert!(crate::agent::pageview::tests::read(&pv, &root, unix_now()));
        c.set_pageview(pv);
        let pause = || send(&addr, "POST", "/api/swarm", None, &[], &serde_json::json!({})).2["pause"].clone();
        assert!(pause().is_null());
        let p = jobrt::control::Pause { mode: jobrt::control::Mode::Freeze, by: "x".into(), at: 1 };
        c.set_pause(Some(p), 1);
        assert_eq!(pause()["mode"], "freeze", "the lead's own, before its mirror");
    }

    #[test]
    fn only_a_request_naming_this_mac_from_its_own_page_and_the_owners_and_jobs_from_this_mac_itself() {
        let (_d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let post = |path: &str, key: Option<&str>, headers: &[(&str, &str)]| {
            send(&addr, "POST", path, key, headers, &serde_json::json!({ "kind": "tail" })).0
        };
        // A name a web page elsewhere could point here (DNS rebinding), a page elsewhere, or a JSON
        // request sent as a form is: refused, with the key or not.
        assert_eq!(post("/api/swarm", None, &[("Host", "evil.example")]), 403);
        assert_eq!(post("/api/swarm", None, &[("Origin", "https://evil.example")]), 403);
        assert_eq!(post("/api/pause", Some(&c.contact.token), &[("Origin", "http://192.168.1.66:8000")]), 403);
        assert_eq!(post("/api/swarm", None, &[("Content-Type", "text/plain")]), 415);
        // The build page's own, at the address it asked for: straight, or through tailscale serve.
        assert_eq!(
            post("/api/swarm", None, &[("Host", "100.70.85.80:8090"), ("Origin", "http://100.70.85.80:8090")]),
            200
        );
        assert_eq!(
            post(
                "/api/swarm",
                None,
                &[
                    ("Host", "127.0.0.1:8090"), // (pool port: not bound)
                    ("X-Forwarded-Host", "mac.tail1.ts.net"),
                    ("X-Forwarded-For", "100.101.1.2"),
                    ("Origin", "https://mac.tail1.ts.net")
                ]
            ),
            200
        );
        // A job's, from this Mac itself: not handed over by a proxy, whatever key.
        assert_eq!(post("/task/workers", Some(&c.job_token), &[]), 200);
        assert_eq!(post("/task/workers", Some(&c.job_token), &[("X-Forwarded-For", "100.101.1.2")]), 403);
        assert_eq!(post("/task/workers", Some(&c.contact.token), &[]), 401);
        // Through the proxy, from the internet (Tailscale Funnel), or an address that's none: never.
        assert_eq!(post("/api/swarm", None, &[("X-Forwarded-For", "8.8.8.8")]), 403);
        assert_eq!(
            post("/api/swarm", None, &[("X-Forwarded-For", "100.101.1.2"), ("Tailscale-Funnel-Request", "?1")]),
            403
        );
        assert_eq!(post("/api/swarm", None, &[("X-Forwarded-For", "100.101.1.2, nonsense")]), 403);
    }

    #[test]
    fn the_key_pages_carried_long_ago_is_no_key() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("coord");
        std::fs::create_dir_all(&dir).unwrap();
        let old = "0123456789abcdef0123456789abcdef";
        std::fs::write(dir.join("token"), old).unwrap();
        let (c, port) = start_for_test(&dir, "m4", "");
        assert!(c.contact.token != old && !dir.join("token").exists());
        let addr = format!("127.0.0.1:{port}");
        assert_eq!(send(&addr, "POST", "/api/pause", Some(old), &[], &serde_json::json!({})).0, 401);
        assert_eq!(send(&addr, "POST", "/api/pause", Some(&c.contact.token), &[], &serde_json::json!({})).0, 200);
    }

    /// The build page's Accept and Accept All on a held unit's banner (docs/inputs.md §4.5): asks
    /// for the agent to write, warnings' ids alone, never from a site elsewhere.
    #[test]
    fn a_page_accepts_the_gates_warnings() {
        let (_d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let page = |body: serde_json::Value| send(&addr, "POST", "/api/inputs", None, &[], &body).0;
        assert_eq!(page(serde_json::json!({ "unit": "some-unit", "accept": ["gt-neg.0123456789abcdef"] })), 200);
        assert_eq!(page(serde_json::json!({ "unit": "some-unit", "all": true })), 200);
        assert_eq!(page(serde_json::json!({ "unit": "some-unit", "accept": ["not an id"] })) / 100, 4);
        assert_eq!(page(serde_json::json!({ "unit": "../state", "all": true })) / 100, 4);
        assert_eq!(page(serde_json::json!({ "unit": "some-unit" })) / 100, 4);
        assert_eq!(
            send(
                &addr,
                "POST",
                "/api/inputs",
                None,
                &[("Origin", "https://evil.example")],
                &serde_json::json!({ "unit": "some-unit", "all": true })
            )
            .0,
            403
        );
        let asks = c.take_inputs_asks();
        assert_eq!(
            asks.iter().map(|a| (a.accept.clone(), a.all)).collect::<Vec<_>>(),
            [(vec!["gt-neg.0123456789abcdef".to_string()], false), (vec![], true)]
        );
        assert!(asks.iter().all(|a| a.unit == "some-unit" && a.by.starts_with("the build page")));
        // A member's agent's word to list now (with the build's key), and its owner's ask to forget
        // a z6 tile's records: never a page's forget.
        assert_eq!(
            send(
                &addr,
                "POST",
                "/api/inputs",
                Some(&c.contact.token),
                &[],
                &serde_json::json!({ "unit": "a/b", "check": true, "full": true })
            )
            .0,
            200
        );
        assert_eq!(
            send(
                &addr,
                "POST",
                "/api/inputs",
                Some(&c.contact.token),
                &[],
                &serde_json::json!({ "unit": "a/b", "forget": true })
            )
            .0,
            200
        );
        assert_eq!(page(serde_json::json!({ "unit": "some-unit", "forget": true })) / 100, 4);
        let asks = c.take_inputs_asks();
        assert!(asks[0].check && asks[0].full && asks[1].forget && asks.len() == 2);
        assert!(c.take_inputs_asks().is_empty());
    }

    /// Task #876: pages don't help with the build. The workers' calls with no key (an ask, a beat,
    /// a hand-back or failure, a task's files), whatever name it gives, are refused: never a task
    /// (one offered stays offered, no worker is added); the owner's asks (pausing) still go
    /// through without a key, the agents' with theirs.
    #[test]
    fn the_coordinator_never_offers_a_page_a_task() {
        let (d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let token = c.contact.token.clone();
        // A JSON request as a page makes it: the answer's status and body.
        let page = |path: &str, key: Option<&str>, body: serde_json::Value| -> (u16, serde_json::Value) {
            let (code, _, v) = send(&addr, "POST", path, key, &[], &body);
            (code, v)
        };
        let root = d.path().join("job");
        std::fs::create_dir_all(root.join("u")).unwrap();
        std::fs::write(root.join("u/in.bin"), b"input").unwrap();
        let job = client::Client::at(w.urls().to_vec(), c.job_token.clone(), "job");
        let offer = task::Offer {
            owner: 42,
            kind: "tail".into(),
            spec: serde_json::json!({ "unit": "6/1/1" }),
            root,
            inputs: [("u/in.bin".to_string(), 5)].into(),
            mem_mb: 100,
            ahead: None,
        };
        let id =
            job.post_json("/task/offer", &serde_json::to_value(&offer).unwrap()).unwrap().1["id"].as_u64().unwrap();
        // An ask with no key (and an empty key, which is none), whatever it says it is: refused.
        let web = serde_json::json!({ "worker": "Safari on iPad ab12cd", "kind": "web", "label": "Safari on iPad", "can": ["tail", "bldtile", "treeblock", "terrainsub"], "mem_mb": 3000, "cores": 4, "visible": true });
        let native = serde_json::json!({ "worker": "m4", "kind": "native", "can": ["unit", "tail"], "mem_mb": 3000, "cores": 4 });
        for (key, body) in [(None, &web), (Some(""), &web), (None, &native)] {
            let (code, b) = page("/work/ask", key, body.clone());
            assert_eq!(code, 403, "{b}");
        }
        // A beat, a hand-back or a failure for a lease: refused, the lead's own untouched.
        let lease = c.hold("unit", &[("6/1/1".to_string(), "k".to_string())]).unwrap();
        for path in ["/work/beat", "/work/done", "/work/fail"] {
            let (code, b) =
                page(path, None, serde_json::json!({ "worker": "m4", "lease": lease, "progress": "x", "error": "x" }));
            assert_eq!(code, 403, "{path}: {b}");
        }
        assert!(c.renew(lease, None), "the lead's own lease, untouched");
        // A task's files: none.
        for (method, path) in [("GET", "/work/in/1/u/in.bin"), ("PUT", "/work/out/1/u/out.bin")] {
            let (code, _, b) = send(&addr, method, path, None, &[("X-Worker", "page m4")], &serde_json::json!({}));
            assert_eq!(code, 403, "{method} {path}: {b}");
        }
        // Nothing given, no one added: the task waits for an agent.
        assert_eq!(job.post_json(&format!("/task/{id}"), &serde_json::json!({})).unwrap().1["state"], "offered");
        assert!(c.shared.lock().unwrap().workers.keys().all(|n| !n.contains("Safari") && !n.starts_with("page ")));
        // An agent, with the build's key, takes it.
        let m1 = client::Client::at(w.urls().to_vec(), token.clone(), "m1");
        let g = m1
            .ask(&Ask {
                worker: "m1".into(),
                kind: "native".into(),
                can: vec!["tail".into()],
                mem_mb: 1000,
                ..Default::default()
            })
            .unwrap()
            .unwrap();
        assert!(matches!(g.work, Granted::Task { id: t, .. } if t == id));
        // Not the agents' own requests, and not a job's.
        assert_eq!(page("/work/cancel", None, serde_json::json!({})).0, 403);
        assert_eq!(page("/task/workers", None, serde_json::json!({})).0, 401);
        // Its pause: made now by this Mac's clock, by the build page, whatever it says.
        let forever =
            serde_json::json!({ "pause": { "mode": "drain", "by": "the owner", "at": u64::MAX }, "at": u64::MAX });
        assert_eq!(page("/api/pause", None, forever.clone()).0, 200);
        let p = c.shared.lock().unwrap().paused.clone().unwrap();
        assert!(
            p.by.starts_with("the build page") && p.at <= unix_now() && c.shared.lock().unwrap().pause_at <= unix_now(),
            "{}",
            p.by
        );
        // (So the owner's resume goes through. An agent's time is its own, a minute ahead at most.)
        assert_eq!(page("/api/pause", Some(&token), serde_json::json!({ "pause": null })).0, 200);
        assert!(c.shared.lock().unwrap().paused.is_none());
        assert_eq!(page("/api/pause", Some(&token), forever).0, 200);
        assert!(c.shared.lock().unwrap().pause_at <= unix_now() + AHEAD_S);
        assert_eq!(
            page("/api/pause", Some(&token), serde_json::json!({ "pause": null, "at": unix_now() + AHEAD_S })).0,
            200
        );
        assert!(c.shared.lock().unwrap().paused.is_none());
    }

    /// A task given back (it couldn't start on the worker, #703) is "task-back" in the history, its
    /// why the note and no `ok: false`; one that failed stays "task-fail".
    #[test]
    fn a_task_given_back_is_not_a_failure() {
        let (d, b, w) = start_broker();
        let c = &*b.c;
        let root = d.path().join("job");
        std::fs::create_dir_all(&root).unwrap();
        let job = client::Client::at(w.urls().to_vec(), c.job_token.clone(), "job");
        let offer = task::Offer {
            owner: 42,
            kind: "tail".into(),
            spec: serde_json::json!({ "unit": "6/1/1" }),
            root,
            inputs: Default::default(),
            mem_mb: 800,
            ahead: None,
        };
        job.post_json("/task/offer", &serde_json::to_value(&offer).unwrap()).unwrap();
        let ask = Ask {
            worker: "m1".into(),
            kind: "native".into(),
            can: vec!["tail".into()],
            mem_mb: 4000,
            cores: 4,
            ..Default::default()
        };
        let g = w.ask(&ask).unwrap().unwrap();
        w.give_back(g.lease, "needs 25 GB free on the disk").unwrap();
        let g = w.ask(&ask).unwrap().unwrap();
        w.fail(g.lease, "exit status: 1", None).unwrap();
        let ends: Vec<_> = c
            .history_since(0)
            .into_iter()
            .filter(|e| e.kind.starts_with("task-"))
            .map(|e| (e.kind, e.ok, e.note))
            .collect();
        assert_eq!(
            ends,
            [
                ("task-back".to_string(), None, "needs 25 GB free on the disk".to_string()),
                ("task-fail".to_string(), Some(false), "exit status: 1".to_string()),
            ]
        );
    }

    #[test]
    fn a_task_goes_out_and_comes_back() {
        let (d, b, w) = start_broker();
        let c = &*b.c;
        let root = d.path().join("job");
        std::fs::create_dir_all(root.join("u")).unwrap();
        std::fs::write(root.join("u/in.bin"), b"input").unwrap();
        // The job's side, from this Mac.
        let job = client::Client::at(w.urls().to_vec(), c.job_token.clone(), "job");
        let offer = task::Offer {
            owner: 42,
            kind: "tail".into(),
            spec: serde_json::json!({ "unit": "6/1/1" }),
            root: root.clone(),
            inputs: [("u/in.bin".to_string(), 5)].into(),
            mem_mb: 800,
            ahead: None,
        };
        let id =
            job.post_json("/task/offer", &serde_json::to_value(&offer).unwrap()).unwrap().1["id"].as_u64().unwrap();
        // A worker that spares too little gets nothing; one that spares enough, the task.
        let native = |mem| Ask {
            worker: "ipad".into(),
            kind: "native".into(),
            can: vec!["tail".into()],
            mem_mb: mem,
            cores: 4,
            ..Default::default()
        };
        let ipad = client::Client::at(w.urls().to_vec(), c.contact.token.clone(), "ipad");
        assert!(ipad.ask(&native(500)).unwrap().is_none());
        let g = ipad.ask(&native(1000)).unwrap().unwrap();
        let Granted::Task { id: tid, .. } = g.work else { panic!() };
        assert_eq!(tid, id);
        assert_eq!(job.post_json(&format!("/task/{id}"), &serde_json::json!({})).unwrap().1["state"], "leased");
        // Its input, then its output.
        assert_eq!(ipad.get_bytes(&format!("/work/in/{}/u/in.bin", g.lease)).unwrap(), b"input");
        assert!(ipad.get_bytes(&format!("/work/in/{}/u/other.bin", g.lease)).is_err());
        ipad.put_bytes(&format!("/work/out/{}/u/out.bin", g.lease), b"output!").unwrap();
        assert_eq!(
            ipad.done(&Done {
                lease: g.lease,
                outputs: vec![task::Output { path: "u/out.bin".into(), size: 7 }],
                secs: 2.0,
                peak_mb: 300,
                ..Default::default()
            })
            .unwrap(),
            client::Handed::Taken
        );
        let st = job.post_json(&format!("/task/{id}"), &serde_json::json!({})).unwrap().1;
        assert_eq!(st["state"], "done");
        let out = PathBuf::from(st["out"].as_str().unwrap());
        assert_eq!(std::fs::read(out.join("u/out.bin")).unwrap(), b"output!");
        // The job took it: its folder goes.
        job.post_json(&format!("/task/{id}/close"), &serde_json::json!({})).unwrap();
        assert!(!out.exists());
        // What a worker measured for the z6 tile replaces the guess, more or less: 300 MB and a tenth.
        let id3 = job
            .post_json("/task/offer", &serde_json::to_value(&task::Offer { mem_mb: 5000, ..offer.clone() }).unwrap())
            .unwrap()
            .1["id"]
            .as_u64()
            .unwrap();
        let phone = client::Client::at(w.urls().to_vec(), c.contact.token.clone(), "phone");
        let g = phone.ask(&Ask { worker: "phone".into(), ..native(500) }).unwrap().unwrap();
        let Granted::Task { id: tid, mem_mb, .. } = g.work else { panic!() };
        assert_eq!((tid, mem_mb), (id3, 330));
        // (Task #1607: a measure of another way of its kind, a resident size's, replaces nothing:
        // the job's figure stands.)
        let old = Cost { peak_mb: 12_258, secs: 60, v: 0, ..Default::default() };
        c.shared.lock().unwrap().costs.insert(task_cost_key("tail", "6/1/2"), old);
        let other = task::Offer { mem_mb: 5000, spec: serde_json::json!({ "unit": "6/1/2" }), ..offer };
        let id4 = job.post_json("/task/offer", &serde_json::to_value(&other).unwrap()).unwrap().1["id"].as_u64();
        let mem_mb = c.shared.lock().unwrap().tasks.by_id.get(&id4.unwrap()).map(|t| t.mem_mb);
        assert_eq!(mem_mb, Some(5000));
    }

    /// A request as `send` makes it, its answer whole (status line, headers, body), with the
    /// usual headers but `X-Worker` (a preflight sends none).
    fn raw(addr: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> String {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        let head: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: x\r\n{head}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        req.extend_from_slice(body);
        s.write_all(&req).unwrap();
        let mut r = Vec::new();
        s.read_to_end(&mut r).unwrap();
        String::from_utf8_lossy(&r).to_string()
    }

    fn status(r: &str) -> u16 {
        r.split(' ').nth(1).unwrap().parse().unwrap()
    }

    fn header_of<'a>(r: &'a str, name: &str) -> Option<&'a str> {
        r.split("\r\n\r\n")
            .next()
            .unwrap()
            .lines()
            .find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()))
    }

    /// `/api/live` (docs/pool.md §10, Live): 503 until the agent gives it a store; then the
    /// store's answer, allowed to a member's page (CORS) once the brokers are told, never elsewhere's.
    #[test]
    fn the_live_store_answers_the_page_and_a_members_with_cors() {
        let (_d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let page = "https://m1.t.ts.net";
        let post = |origin: Option<&str>| {
            let mut h = vec![("Content-Type", "application/json")];
            h.extend(origin.map(|o| ("Origin", o)));
            raw(&addr, "POST", "/api/live", &h, br#"{"range": 60}"#)
        };
        // No store yet: not ready.
        assert_eq!(status(&post(None)), 503);
        let store = crate::agent::live::Store::new(None, "m4");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        store.record(crate::agent::live::LOAD, now, 2.5);
        c.set_live(store);
        let r = post(None);
        assert_eq!(status(&r), 200, "{r}");
        let a: serde_json::Value = serde_json::from_str(r.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!((a["host"].as_str(), a["step"].as_u64()), (Some("m4"), Some(1)));
        assert_eq!(a["series"]["load1"][0][2], 2.5);
        // Another Mac's page: allowed once it's a member's (its brokers told), never elsewhere's.
        assert_eq!(status(&post(Some(page))), 403);
        let own = brokers::Broker { urls: c.contact.urls.clone(), ..Default::default() };
        let m1 = brokers::Peer {
            member: "m-1".into(),
            host: "m1".into(),
            lead: false,
            broker: Some(brokers::Broker {
                urls: vec!["http://100.93.150.29:8090".into(), "http://m1.local:8090".into()],
                https: Some(format!("{page}/")),
                lan: vec!["http://192.168.1.20:8090".into()],
                pages: vec!["https://map.example.net".into()],
            }),
        };
        c.set_brokers(Some(brokers::Brokers::new(vec![m1], &own)));
        // Every address its page is served at (#919): its HTTPS page, its tailnet address, its LAN
        // name and address, MagicDNS's names over HTTP, a proxy's public name.
        for o in [
            page,
            "http://100.93.150.29:8090",
            "http://m1.local:8090",
            "http://192.168.1.20:8090",
            "http://m1.t.ts.net:8090",
            "http://m1:8090",
            "https://map.example.net",
        ] {
            let r = post(Some(o));
            assert_eq!((status(&r), header_of(&r, "access-control-allow-origin")), (200, Some(o)), "{o}: {r}");
        }
        for o in ["https://evil.example", "http://evil.local:8090", "http://m1.local:9999", "http://100.93.150.30:8090"]
        {
            assert_eq!(status(&post(Some(o))), 403, "{o}");
        }
    }

    /// `/api/regions` (docs/pool.md §10, Regions) out of the pool, with no key: 200 with `making`
    /// (never an error) until this Mac's agent made them, then theirs, without the outlines for a
    /// page that has their version's.
    #[test]
    fn the_regions_answer_the_page_once_the_agent_made_them() {
        let (_d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let post = || raw(&addr, "POST", "/api/regions", &[("Content-Type", "application/json")], b"{}");
        let making = |r: &str| -> Option<String> {
            assert_eq!(status(r), 200, "{r}");
            let a: serde_json::Value = serde_json::from_str(r.split("\r\n\r\n").nth(1).unwrap()).unwrap();
            a["making"].as_str().map(str::to_string)
        };
        assert_eq!(making(&post()).as_deref(), Some("this Mac's agent is reading the regions"));
        c.set_regions(Arc::new(serde_json::json!({ "catalog": 4, "regions": [{ "id": "a" }] })));
        let r = post();
        assert_eq!(status(&r), 200, "{r}");
        let a: serde_json::Value = serde_json::from_str(r.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!((a["catalog"].as_u64(), a["regions"][0]["id"].as_str()), (Some(4), Some("a")));
        assert_eq!(making(&r), None);
        // A page with this version's outlines: answered without them; another version's: whole.
        c.set_regions(Arc::new(serde_json::json!({ "version": "v2", "catalog": 5, "regions": [
            { "id": "a", "bytes": 7, "fill": [[0, 0, 1, 0, 1, 1]], "edge": [[0, 0, 1, 0]] }
        ] })));
        let have = |v: &str| {
            let r = raw(&addr, "POST", "/api/regions", &[("Content-Type", "application/json")], v.as_bytes());
            serde_json::from_str::<serde_json::Value>(r.split("\r\n\r\n").nth(1).unwrap()).unwrap()
        };
        let a = have(r#"{"have":"v2"}"#);
        assert_eq!(a, serde_json::json!({ "version": "v2", "catalog": 5, "regions": [{ "id": "a", "bytes": 7 }] }));
        assert_eq!(have(r#"{"have":"v1"}"#)["regions"][0]["fill"], serde_json::json!([[0, 0, 1, 0, 1, 1]]));
        // The steps: asked (so counted from now), `making` until counted, then theirs alone.
        let steps =
            || raw(&addr, "POST", "/api/regions", &[("Content-Type", "application/json")], br#"{"steps":true}"#);
        assert!(!c.region_steps_asked());
        assert_eq!(making(&steps()).as_deref(), Some("this Mac's agent is counting the regions' steps"));
        assert!(c.region_steps_asked());
        c.set_region_steps(Arc::new(serde_json::json!({ "at": 5, "regions": { "a": { "unit": [1, 3] } } })));
        let r = steps();
        let a: serde_json::Value = serde_json::from_str(r.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(a["regions"]["a"]["unit"], serde_json::json!([1, 3]));
    }

    /// `/api/tocome` (docs/pool.md §10, To come), with no key: 200 with `making` until this Mac's
    /// forecast made them, then every Mac's tiles by step.
    #[test]
    fn the_tiles_to_come_answer_the_page_once_a_forecast_made_them() {
        let (_d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let post = || raw(&addr, "POST", "/api/tocome", &[("Content-Type", "application/json")], b"{}");
        let r = post();
        assert_eq!(status(&r), 200, "{r}");
        assert!(r.contains(r#""making":"this Mac has made no forecast yet""#), "{r}");
        let placed = [crate::agent::forecast::Placed {
            lane: 0,
            step: "terrain-hi".into(),
            target: "6/33/20".into(),
            from: 160,
            until: 200,
        }];
        let f = Arc::new(crate::agent::forecast::Forecast { at: 100, ..Default::default() });
        c.hand_forecast(f, Arc::new(crate::agent::forecast::ToCome::of(&placed, &["m4".to_string()], 100)), None);
        let r = post();
        assert_eq!(status(&r), 200, "{r}");
        let a: serde_json::Value = serde_json::from_str(r.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(a["macs"]["m4"]["terrain-hi"], serde_json::json!([["6/33/20", 60]]));
        // The history's epoch its `after` is numbered in, the status's.
        assert!(a["epoch"].as_str().unwrap().starts_with("coordinator "), "{a}");
        assert_eq!(a["after"], serde_json::json!([]));
    }

    /// (Tasks #836, #1487) In the pool, the swarm's forecast is the lead's agent's own as its
    /// coordinator holds it (never run again for the page), and `/api/tocome` that forecast's
    /// tiles: asked with the `at` the page read, that one's (the last or the one before), else the
    /// last; in the history's numbering (the swarm's `epoch`, this coordinator's: task #1160).
    /// None held, none shown, whatever the status's file says.
    #[test]
    fn in_the_pool_the_pages_forecast_and_tiles_to_come_are_the_leads_own() {
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", "");
        let c = Arc::new(c);
        let addr = format!("127.0.0.1:{port}");
        let post = |path: &str, b: serde_json::Value| {
            let r = raw(&addr, "POST", path, &[("Content-Type", "application/json")], b.to_string().as_bytes());
            serde_json::from_str::<serde_json::Value>(r.split("\r\n\r\n").nth(1).unwrap()).unwrap()
        };
        std::fs::write(d.path().join("status.json"), r#"{"host":"m4","forecast":{"at":1}}"#).unwrap();
        let now = unix_now();
        let pv = crate::agent::pageview::PageView::new();
        let lead: Arc<dyn crate::agent::pageview::Lead> = c.clone();
        pv.set_inputs(crate::agent::pageview::Inputs {
            lead: crate::agent::pageview::LeadAt(Some(lead)),
            ..Default::default()
        });
        pv.touch();
        c.set_pageview(pv.clone());
        assert!(pv.tick_lead(now));
        let placed = |target: &str| crate::agent::forecast::Placed {
            lane: 0,
            step: "unit".into(),
            target: target.into(),
            from: now + 60,
            until: now + 120,
        };
        // (As the planner hands them over: the forecast with its tiles to come, under one lock.)
        let hand = |at: u64, target: &str| {
            c.hand_forecast(
                Arc::new(crate::agent::forecast::Forecast { at, ..Default::default() }),
                Arc::new(crate::agent::forecast::ToCome::of(&[placed(target)], &["m4".to_string()], at)),
                None,
            );
        };
        let tiles = |a: &serde_json::Value| a["macs"]["m4"]["unit"][0][0].clone();
        hand(now, "6/1/1");
        let sw = post("/api/swarm", serde_json::json!({}));
        assert_eq!(sw["agent"]["forecast"]["at"].as_u64(), Some(now), "{sw}");
        let a = post("/api/tocome", serde_json::json!({ "at": now }));
        assert_eq!(a["at"].as_u64(), Some(now), "{a}");
        assert!(sw["epoch"].as_str().is_some_and(|e| e.starts_with("coordinator ")), "{sw}");
        assert_eq!(a["epoch"], sw["epoch"]);
        assert_eq!(a["macs"]["m4"]["unit"][0][0], "6/1/1", "{a}");
        // (A forecast 60 s on: the swarm's the new one; the one read before still answered.)
        hand(now + 60, "6/1/2");
        assert_eq!(post("/api/swarm", serde_json::json!({}))["agent"]["forecast"]["at"].as_u64(), Some(now + 60));
        let before = post("/api/tocome", serde_json::json!({ "at": now }));
        assert_eq!((before["at"].as_u64(), tiles(&before)), (Some(now), "6/1/1".into()), "the one before's own tiles");
        let last = post("/api/tocome", serde_json::json!({ "at": now + 60 }));
        assert_eq!((last["at"].as_u64(), tiles(&last)), (Some(now + 60), "6/1/2".into()));
        assert_eq!(post("/api/tocome", serde_json::json!({}))["at"].as_u64(), Some(now + 60));
        // (An `at` of neither, an older forecast's or one not taken in yet: the last.)
        for at in [now - 60, now + 120] {
            let a = post("/api/tocome", serde_json::json!({ "at": at }));
            assert_eq!((a["at"].as_u64(), tiles(&a)), (Some(now + 60), "6/1/2".into()), "{at}");
        }
        // (A third: the first no longer kept.)
        hand(now + 120, "6/1/3");
        assert_eq!(post("/api/tocome", serde_json::json!({ "at": now }))["at"].as_u64(), Some(now + 120));
        assert_eq!(post("/api/tocome", serde_json::json!({ "at": now + 60 }))["at"].as_u64(), Some(now + 60));
        // (The plan's shape changed: none held, none shown, not the status file's.)
        c.drop_page_forecast();
        assert!(post("/api/swarm", serde_json::json!({}))["agent"]["forecast"].is_null());
    }

    /// Task #1160: in the pool, the page's history (`/api/history`, and the swarm's `seq`, `epoch`
    /// and `rates`) is the lead's coordinator's, from its memory: answered with its file
    /// unreadable (a folder in its place) and no NAS on the path at all, each event without its
    /// `data`, the swarm's last number its last; asked with `data` (publishing's times on another
    /// Mac), from the file, none without one.
    #[test]
    fn the_pages_history_is_the_coordinators_memory_with_its_file_unreadable() {
        let d = tempfile::tempdir().unwrap();
        let (c, port) = start_for_test(&d.path().join("coord"), "m4", "");
        let c = Arc::new(c);
        let addr = format!("127.0.0.1:{port}");
        let post = |path: &str, b: serde_json::Value| {
            let r = raw(&addr, "POST", path, &[("Content-Type", "application/json")], b.to_string().as_bytes());
            serde_json::from_str::<serde_json::Value>(r.split("\r\n\r\n").nth(1).unwrap()).unwrap()
        };
        let now = unix_now();
        let pv = crate::agent::pageview::PageView::new();
        let lead: Arc<dyn crate::agent::pageview::Lead> = c.clone();
        pv.set_inputs(crate::agent::pageview::Inputs {
            lead: crate::agent::pageview::LeadAt(Some(lead)),
            ..Default::default()
        });
        pv.touch();
        c.set_pageview(pv.clone());
        assert!(pv.tick_lead(now));
        let cat = c.note(crate::coord::history::Event {
            n: Some(7),
            data: Some(serde_json::json!({ "files": 3 })),
            ..crate::coord::history::Event::new("catalog")
        });
        let done = c.note(crate::coord::history::Event {
            worker: Some("m1".into()),
            step: Some("unit".into()),
            targets: vec!["6/1/1".into()],
            ok: Some(true),
            ..crate::coord::history::Event::new("end")
        });
        let days = d.path().join("coord").join(crate::agent::poolstore::HISTORY);
        let file = crate::agent::poolstore::days(&days, crate::agent::poolstore::JSONL).remove(0).1;
        let kept = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let h = post("/api/history", serde_json::json!({ "since": 0 }));
        let evs = h["events"].as_array().unwrap();
        let kinds: Vec<&str> = evs.iter().map(|e| e["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["agent", "catalog", "end"], "{h}");
        assert_eq!(h["seq"].as_u64(), Some(done));
        assert!(evs.iter().all(|e| e.get("data").is_none()), "the page's events without their data");
        let sw = post("/api/swarm", serde_json::json!({}));
        assert_eq!((sw["seq"].as_u64(), &sw["epoch"]), (Some(done), &h["epoch"]), "{sw}");
        assert_eq!(sw["rates"]["rows"].as_array().map(Vec::len), Some(24));
        assert_eq!(sw["rates"]["rows"][23]["done"]["m1"]["unit"], 1, "the hour's work from memory");
        assert_eq!(post("/api/history", serde_json::json!({ "since": cat }))["events"][0]["kind"], "end");
        // (With `data`: from the file, here unreadable, so none; the file back, the catalogue's.)
        assert!(post("/api/history", serde_json::json!({ "since": 0, "data": true }))["events"]
            .as_array()
            .unwrap()
            .is_empty());
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, kept).unwrap();
        let h = post("/api/history", serde_json::json!({ "since": cat - 1, "data": true }));
        assert_eq!(h["events"][0]["data"]["files"], 3, "{h}");
    }

    /// Task #1160: a lead restarted has its history back from its file, once, as it starts: the
    /// same events under the same numbers and numbering (a page keeps its cursor), its start after.
    #[test]
    fn a_restarted_lead_answers_its_history_in_the_same_numbering() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("coord");
        let (c, _) = start_for_test(&dir, "m4", "");
        let paused =
            c.note(crate::coord::history::Event { note: "x".into(), ..crate::coord::history::Event::new("pause") });
        let before = c.history_answer(0, 100, false);
        c.stop();
        drop(c);
        let (c, _) = start_for_test(&dir, "m4", "");
        let after = c.history_answer(0, 100, false);
        assert_eq!(after["epoch"], before["epoch"]);
        let evs = after["events"].as_array().unwrap();
        assert_eq!(evs[..2], before["events"].as_array().unwrap()[..], "the same events, the same numbers");
        assert_eq!(evs[1]["seq"].as_u64(), Some(paused));
        assert_eq!((evs[2]["kind"].as_str(), evs[2]["seq"].as_u64()), (Some("agent"), Some(paused + 1)));
    }

    /// The pool's members' pages (docs/pool.md §8): a page from another member's address reads this
    /// Mac with CORS, the preflight answered for `Content-Type` (and a private network's ask), every answer allowed to that page; one left open from before pages
    /// stopped helping (#876) is told so with CORS too, so it reads why. Switched off, the same page
    /// is refused as before, its preflight unanswered.
    #[test]
    fn a_members_page_reads_with_cors_is_told_pages_no_longer_help_and_off_is_refused() {
        let (_d, c, w) = start();
        let addr = w.urls()[0].trim_start_matches("http://").to_string();
        let page = "http://100.93.150.29:8090";
        let preflight = |method: &str, headers: &str| {
            raw(
                &addr,
                "OPTIONS",
                "/api/swarm",
                &[
                    ("Origin", page),
                    ("Access-Control-Request-Method", method),
                    ("Access-Control-Request-Headers", headers),
                    ("Access-Control-Request-Private-Network", "true"),
                ],
                b"",
            )
        };
        let ask = serde_json::json!({ "worker": "ipad", "kind": "web", "can": ["tail"], "mem_mb": 1000, "cores": 4 })
            .to_string();
        let post = |path: &str, body: &str| {
            raw(
                &addr,
                "POST",
                path,
                &[("Origin", page), ("Content-Type", "application/json"), ("X-Worker", "ipad")],
                body.as_bytes(),
            )
        };
        // Off: refused, the preflight not answered for it.
        assert_eq!(status(&post("/api/swarm", "{}")), 403);
        assert_eq!(header_of(&preflight("POST", "content-type"), "access-control-allow-origin"), None);
        // On: the members' addresses told (this Mac's own among them).
        let own = brokers::Broker { urls: c.contact.urls.clone(), ..Default::default() };
        let m1 = brokers::Peer {
            member: "m-1".into(),
            host: "m1".into(),
            lead: true,
            broker: Some(brokers::Broker { urls: vec![page.into()], ..Default::default() }),
        };
        c.set_brokers(Some(brokers::Brokers::new(vec![m1], &own)));
        for (method, headers) in [("POST", "content-type"), ("GET", "content-type")] {
            let r = preflight(method, headers);
            assert_eq!(status(&r), 204, "{r}");
            assert_eq!(header_of(&r, "access-control-allow-origin"), Some(page));
            assert_eq!(header_of(&r, "access-control-allow-methods"), Some(brokers::ALLOW_METHODS));
            assert_eq!(header_of(&r, "access-control-allow-headers"), Some(brokers::ALLOW_HEADERS));
            assert_eq!(header_of(&r, "access-control-allow-private-network"), Some("true"));
        }
        // Another page elsewhere: as before.
        let evil = raw(
            &addr,
            "OPTIONS",
            "/api/swarm",
            &[("Origin", "https://evil.example"), ("Access-Control-Request-Method", "POST")],
            b"",
        );
        assert_eq!(header_of(&evil, "access-control-allow-origin"), None);
        assert_eq!(
            status(&raw(
                &addr,
                "POST",
                "/api/swarm",
                &[("Origin", "https://evil.example"), ("Content-Type", "application/json")],
                b"{}"
            )),
            403
        );
        // The build at a glance: allowed to it.
        let r = post("/api/swarm", "{}");
        assert_eq!((status(&r), header_of(&r, "access-control-allow-origin")), (200, Some(page)), "{r}");
        // No one to find work at (pages stopped helping, #876): `/work/where` is gone.
        assert_eq!(status(&post("/work/where", "{}")), 403);
        // A page asking for work: refused, and allowed to read why.
        let r = post("/work/ask", &ask);
        assert_eq!((status(&r), header_of(&r, "access-control-allow-origin")), (403, Some(page)), "{r}");
        // Off again: refused as before.
        c.set_brokers(None);
        assert_eq!(status(&post("/api/swarm", "{}")), 403);
    }

    /// Task #882 step 3: a member's broker runs no phase sharer (the lead's reads the timings log at
    /// once), holds no job lease of an epoch its Mac led (its folder the coordinator's), keeps
    /// nothing in the pool's store, and says epoch 0 with its member: a member asking it as the lead
    /// reads the contact again (`agent::Agent::client`), whatever its app.
    #[test]
    fn a_member_runs_no_phase_sharer() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("coord");
        let ask = Ask { kind: "native".into(), can: vec!["slope-hi".into()], mem_mb: 64_000, ..Default::default() };
        let (lead, _) = start_for_test(&dir, "m4", "");
        lead.add_timings(&jobrt::timings::RunRec::default());
        lead.offer(
            "2026-10-31",
            vec![Offer {
                step: "slope-hi".into(),
                targets: vec![("3/2/2".into(), "k".into(), 100)],
                job: None,
                args: Vec::new(),
            }],
        );
        let w = client::Client::at(lead.contact.urls.clone(), lead.contact.token.clone(), "m1");
        assert!(w.ask(&ask).unwrap().is_some());
        assert_eq!(lead.held("slope-hi").len(), 1);
        store::testkit::eventually("the lead's phase sharer runs", || lead.phase_times().is_some());
        drop(lead);
        // The same Mac, a member now: its broker on the coordinator's folder.
        let (b, port) = broker::start_for_test(&dir, "m4", "");
        b.set_member(Some("m-m4"));
        // (None started: its phases are None from the start, not yet empty.)
        let b = &*b.c;
        assert!(b.phase_times().is_none() && b.phase_shares().is_empty(), "no phase sharer");
        assert!(b.held("slope-hi").is_empty() && b.leases_out() == 0, "the epoch's job lease is the lead's");
        assert!(b.shared.lock().unwrap().keep.store().is_none(), "nothing kept in the pool's store");
        let w = client::Client::at(vec![format!("http://127.0.0.1:{port}")], b.contact.token.clone(), "m1");
        assert!(w.ask(&ask).unwrap().is_none());
        let a = w.answered().expect("answered");
        assert_eq!((a.epoch, a.member.as_deref()), (Some(0), Some("m-m4")));
    }

    /// A recorded forecast's pool (SCENIC_PACK_RECORD: a forecast-input.json) asked once by each Mac
    /// as its last ask said, at the record's time (unset: nothing): each Mac's jobs' growth reserve as
    /// its capacity said and as their grants' memory (`Pick::mem_mb`, the lead's `pack_need`) gives
    /// it, and what each would be granted by each (its capacity's `mem_mb` the room other Macs' draws
    /// read, `Sched::would_take_now`), printed. How task #970 showed the members' reserves on a
    /// frozen copy of the lead's state.
    #[test]
    fn recorded_pool_pack() {
        let Ok(p) = std::env::var("SCENIC_PACK_RECORD") else { return };
        let r = crate::agent::forecast::Record::from_bytes(&std::fs::read(p).unwrap()).unwrap();
        let st = r.input.sched.as_ref().expect("the lead's scheduler's state");
        let clock = sched::Clock { now: Instant::now(), unix: r.input.now };
        let fresh = || {
            let mut s =
                sched::Sched::from_state(crate::agent::seam::for_tests(), st, clock, Duration::from_secs(400 * 86_400));
            s.set_offers(st.offers.clone());
            s
        };
        let s = fresh();
        let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
        // (Each Mac's capacity with its jobs counted at their grants' memory, what they hold
        // together at least: the record's leases are granted again under new numbers, so what each
        // held isn't matched to it.)
        let mut by_grant = st.clone();
        for w in &mut by_grant.workers {
            let Some(c) = w.ask.cap.as_mut() else { continue };
            let mine = s.job_leases(&w.ask.worker, clock.now);
            let mut need = 0;
            for l in &mine {
                let Work::Job { step, targets } = &l.work else { continue };
                let ts: Vec<String> = targets.iter().map(|t| t.0.clone()).collect();
                let m = s.pack_need(step, &ts).m.mem_mb;
                eprintln!("{}: {step} ({} targets): its grant's {}", w.ask.worker, ts.len(), gb(m));
                need += m;
            }
            let need = need.max(c.held_mb);
            eprintln!(
                "{}: reserved {} (capacity said), {} (grants'); for a new job {} -> {}",
                w.ask.worker,
                gb(c.mem_reserved_mb),
                gb(need.saturating_sub(c.held_mb)),
                gb(c.mem_mb),
                gb(c.build_mb.saturating_sub(need))
            );
            (c.mem_reserved_mb, c.mem_mb) = (need.saturating_sub(c.held_mb), c.build_mb.saturating_sub(need));
        }
        for (said, state) in [("capacity said", st), ("grants'", &by_grant)] {
            for w in &state.workers {
                let mut s = sched::Sched::from_state(
                    crate::agent::seam::for_tests(),
                    state,
                    clock,
                    Duration::from_secs(400 * 86_400),
                );
                s.set_offers(state.offers.clone());
                let (picks, why) = s.pack(&w.ask, &state.offers, w.ask.worker == state.lead_name, clock);
                let steps: Vec<String> = picks.iter().map(|p| format!("{} ({})", p.step, p.targets.len())).collect();
                eprintln!(
                    "reserves as {said}: {} granted {} of {} wanted: {}; why: {}",
                    w.ask.worker,
                    picks.len(),
                    w.ask.want,
                    steps.join(", "),
                    why.map(|h| h.words).unwrap_or_default()
                );
            }
        }
    }

    /// The lead's scheduler of each kept forecast input (SCENIC_GRANTS_INPUTS: a forecast inputs'
    /// folder, the lead's `coord/forecast-inputs` or a copy, read only; SCENIC_FORECAST_FROM and
    /// SCENIC_FORECAST_TO, unix s, the span, by default the backtest's to now) asked as the live lead is asked: each
    /// Mac's recorded ask packed in turn against the recorded offers, on one scheduler throughout so
    /// what it keeps between asks is used, again after each change it must see: a granted job ended
    /// with its measure taken, a recorded lease ended (a beat leaving it out), a minute on, the batch
    /// length and the NAS budget's limits set, the steps' uses cleared, the offers changed. Every grant
    /// and refusal printed, a line each (unset: nothing): two builds' lines compared say whether a
    /// change to the scheduler moved a live grant (task #995's caches). `#[ignore]`d, as it reads a
    /// real root (docs/nas-access.md §3, task #1446): `cargo nextest run -p agentcore --run-ignored
    /// only coord::tests::archived_grants`, its variables before it, through tools/app/remote-tests.sh.
    #[test]
    #[ignore]
    fn archived_grants() {
        let Ok(root) = std::env::var("SCENIC_GRANTS_INPUTS") else { return };
        let the_plan = crate::agent::seam::for_tests();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let to: u64 = std::env::var("SCENIC_FORECAST_TO").ok().and_then(|s| s.parse().ok()).unwrap_or(now);
        let from: u64 = std::env::var("SCENIC_FORECAST_FROM")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(to.saturating_sub(crate::agent::fccheck::SPAN_S));
        let (mut n, mut grants) = (0, 0);
        for i in crate::agent::fcinputs::read(std::path::Path::new(&root), from, to) {
            let Ok(r) = i.record() else { continue };
            let Some(st) = r.input.sched.clone() else { continue };
            n += 1;
            let t0 = Instant::now();
            let clock = |k: u64| sched::Clock { now: t0 + Duration::from_secs(60 * k), unix: r.input.now + 60 * k };
            let mut s = sched::Sched::from_state(the_plan, &st, clock(0), Duration::from_secs(400 * 86_400));
            s.set_offers(st.offers.clone());
            let mut lines: Vec<String> = Vec::new();
            let mut ask_all = |s: &mut sched::Sched, k: u64, round: &str, offers: &[Offer]| {
                let mut first = None;
                for w in &st.workers {
                    let (picks, why) = s.pack(&w.ask, offers, w.ask.worker == st.lead_name, clock(k));
                    for p in &picks {
                        first.get_or_insert((p.lease, p.step.clone(), p.targets[0].0.clone(), w.ask.worker.clone()));
                        lines.push(format!("{round} {}: {p:?}", w.ask.worker));
                    }
                    grants += picks.len();
                    lines.push(format!("{round} {}: {} granted, why {why:?}", w.ask.worker, picks.len()));
                }
                first
            };
            let first = ask_all(&mut s, 0, "asked", &st.offers);
            // (A job granted ends, its measure taken, as a hand-off's is (`add_costs`).)
            if let Some((lease, step, t, worker)) = first {
                s.end(lease);
                let v = the_plan.cost_version(&step);
                let c = Cost { secs: 600, peak_mb: 3000, worker: Some(worker), v, ..Default::default() };
                s.costs.insert(cost_key(&step, &t), c);
                s.needs_rev += 1;
            }
            ask_all(&mut s, 1, "ended", &st.offers);
            // (A recorded lease a beat leaves out: ended.)
            let gone = s.leases.live(clock(2).now).find(|l| matches!(l.work, Work::Job { .. })).map(|l| l.id);
            if let Some(id) = gone {
                s.end(id);
            }
            ask_all(&mut s, 2, "beat", &st.offers);
            ask_all(&mut s, 3, "later", &st.offers);
            // (The settings: the batch length, the NAS budget's limits.)
            s.batch_s = if s.batch_s == 0 { 1800 } else { 0 };
            for l in [&mut s.nas, &mut s.nas_own].into_iter().flatten() {
                l.bytes_s /= 2.0;
                l.creates_s /= 2.0;
            }
            ask_all(&mut s, 4, "settings", &st.offers);
            // (The plan's offers again, its first step's left out and the rest reversed.)
            let offers: Vec<Offer> = st.offers.iter().skip(1).rev().cloned().collect();
            s.set_offers(offers.clone());
            ask_all(&mut s, 5, "offers", &offers);
            for l in &lines {
                eprintln!("{} {}: {l}", i.at, i.term);
            }
        }
        eprintln!("{n} inputs, {grants} grants");
    }

    /// A recorded forecast's pool (SCENIC_PACK_RECORD: a forecast-input.json): each step's cold
    /// start as the lead would size it (`Sched::provisional` over its first offered target, else a
    /// target of none), whether it is one there now (its first offered target unmeasured), and each
    /// Mac asked once as its last ask said, at the record's time, with its jobs counted at their
    /// grants' memory (as members count them since task #970): what each is granted, printed (unset:
    /// nothing). How task #979 showed its cold starts sized from measures on a frozen lead state.
    #[test]
    fn recorded_cold_starts() {
        let Ok(p) = std::env::var("SCENIC_PACK_RECORD") else { return };
        let r = crate::agent::forecast::Record::from_bytes(&std::fs::read(p).unwrap()).unwrap();
        let mut st = r.input.sched.clone().expect("the lead's scheduler's state");
        // (Its offers as the plan makes them now (crate::agent's offers): a size only for unit's and
        // pois' extracts and terrain-hi's bound; a record of an older plan's carries the steps
        // table's figures, and the 3D buildings' rows aren't in it.)
        for o in &mut st.offers {
            if !matches!(o.step.as_str(), "unit" | "pois" | "terrain-hi") {
                o.targets.iter_mut().for_each(|t| t.2 = 0);
            }
        }
        let st = &st;
        let clock = sched::Clock { now: Instant::now(), unix: r.input.now };
        let fresh = |st: &sched::State| {
            let mut s =
                sched::Sched::from_state(crate::agent::seam::for_tests(), st, clock, Duration::from_secs(400 * 86_400));
            s.set_offers(st.offers.clone());
            s
        };
        let s = fresh(st);
        let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
        for row in crate::agent::steps::TABLE.iter() {
            let first =
                st.offers.iter().find(|o| o.step == row.name).and_then(|o| o.targets.first()).map(|t| t.0.clone());
            let cold = first.as_ref().is_some_and(|t| s.measured(row.name, t).is_none());
            let ts = vec![first.clone().unwrap_or_else(|| "6/0/0".into())];
            eprintln!(
                "cold start {}: {} ({}{}{})",
                row.name,
                cold_words(&s, row.name, &ts, &gb),
                if first.is_some() { "offered" } else { "not offered" },
                if cold { ", a cold start now" } else { "" },
                if s.never_measured(row.name) { ", never measured: alone" } else { "" },
            );
        }
        // (Each Mac's jobs at their grants' memory, what they hold together at least, as
        // recorded_pool_pack has it.)
        let mut by_grant = st.clone();
        for w in &mut by_grant.workers {
            let Some(c) = w.ask.cap.as_mut() else { continue };
            let need: u64 = s
                .job_leases(&w.ask.worker, clock.now)
                .iter()
                .filter_map(|l| match &l.work {
                    Work::Job { step, targets } => {
                        let ts: Vec<String> = targets.iter().map(|t| t.0.clone()).collect();
                        Some(s.pack_need(step, &ts).m.mem_mb)
                    }
                    Work::Task { .. } => None,
                })
                .sum();
            let need = need.max(c.held_mb);
            (c.mem_reserved_mb, c.mem_mb) = (need.saturating_sub(c.held_mb), c.build_mb.saturating_sub(need));
        }
        for w in &by_grant.workers {
            let mut s = fresh(&by_grant);
            let (picks, why) = s.pack(&w.ask, &by_grant.offers, w.ask.worker == by_grant.lead_name, clock);
            let steps: Vec<String> =
                picks.iter().map(|p| format!("{} ({}, {})", p.step, p.targets.len(), gb(p.mem_mb))).collect();
            eprintln!(
                "pack {}: granted {} of {} wanted, {} free for a new job: {}; why: {}",
                w.ask.worker,
                picks.len(),
                w.ask.want,
                gb(w.ask.cap.as_ref().map_or(0, |c| c.mem_mb)),
                steps.join(", "),
                why.map(|h| h.words).unwrap_or_default()
            );
        }
    }

    /// A cold start of `step` over `ts` as `recorded_cold_starts` prints it: its provisional need,
    /// or none (it runs alone), and where that came from.
    fn cold_words(s: &sched::Sched, step: &str, ts: &[String], gb: &dyn Fn(u64) -> String) -> String {
        let b = s.book();
        let older = ts.iter().filter_map(|t| b.older_mem(step, t)).max();
        match (s.provisional(step, ts), older) {
            (Some(m), Some(o)) => format!("{} (its earlier way's runs: {})", gb(m.mem_mb), gb(o)),
            (Some(m), None) => format!("{} (as offered)", gb(m.mem_mb)),
            (None, _) => "none: it runs alone".to_string(),
        }
    }
}
