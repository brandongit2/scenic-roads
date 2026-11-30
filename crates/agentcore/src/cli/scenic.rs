//! `scenic`, the user's command (src/bin/scenic.rs; docs/surface.md, docs/building.md §2).

use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// The build and its pool, from this Mac (docs/surface.md, docs/building.md §2). With no command,
/// `status`.
#[derive(Parser, Debug)]
#[command(name = "scenic", args_conflicts_with_subcommands = true)]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
    // (`scenic` alone: `scenic status`'s.)
    #[command(flatten)]
    pub status: Places,
}

/// The NAS project folder and this Mac's agent's folder.
#[derive(Args, Debug, Default)]
pub struct Places {
    /// The NAS project folder (default: the mounted share)
    #[arg(long, value_name = "DIR")]
    pub root: Option<PathBuf>,
    /// This Mac's agent's folder (default: ~/Library/Application Support/scenic/agent)
    #[arg(long, value_name = "DIR")]
    pub home: Option<PathBuf>,
}

/// `scenic status`'s arguments.
#[derive(Args, Debug, Default)]
pub struct StatusArgs {
    #[command(flatten)]
    pub places: Places,
    /// What needs a look alone, a line each: the lead's flags (a Mac idle while work it could take
    /// waits, a job stuck, a catalogue stale, a hand-off refused again and again), the pool's warnings, and the jobs
    /// failed since `--since` (tools/dev/health.sh's)
    #[arg(long)]
    pub flags: bool,
    /// With --flags: the failures since this time (unix seconds; default: the last 6 hours)
    #[arg(long, value_name = "UNIX_S", requires = "flags")]
    pub since: Option<u64>,
}

/// This Mac's agent's folder.
#[derive(Args, Debug, Default)]
pub struct Home {
    /// This Mac's agent's folder (default: ~/Library/Application Support/scenic/agent)
    #[arg(long, value_name = "DIR")]
    pub home: Option<PathBuf>,
}

/// The NAS project folder.
#[derive(Args, Debug, Default)]
pub struct Root {
    /// The NAS project folder (default: the mounted share)
    #[arg(long, value_name = "DIR")]
    pub root: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// What the lead is doing, what waits and why, the build to the end by stage and step, regions
    Status(StatusArgs),
    /// What the menu bar item (Scenic.app) shows, as JSON, from this Mac's disk alone: its agent's
    /// status, a member's lead's line as last heard, this Mac's asks and hold (agentcore::menu)
    Menu(Home),
    /// The steps table (docs/pipeline.md): every step's title, what it does, its kind, scope, stage
    /// and where it runs
    Steps {
        /// As the build page reads it
        #[arg(long)]
        json: bool,
    },
    /// The build agent (every Mac's login item, a member of the pool, leading or not as the lead's
    /// declaration says)
    Agent {
        /// One loop, then out
        #[arg(long)]
        once: bool,
        /// Plans and says what it would start, starting nothing
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        places: Places,
    },
    /// The pool as it stands (docs/pool.md): the declared lead, the agents; and the owner's asks of
    /// its lead
    Pool(Pool),
    /// A task a member's agent leased, run here (the agent's)
    RunTask {
        /// The task's spec (JSON)
        #[arg(long, value_name = "FILE")]
        spec: PathBuf,
        /// Its lease
        #[arg(long, value_name = "ID")]
        lease: u64,
        /// Its folder (removed when done)
        #[arg(long, value_name = "FOLDER")]
        dir: PathBuf,
        /// Where its result is written
        #[arg(long, value_name = "FILE")]
        result: PathBuf,
        #[command(flatten)]
        root: Root,
    },
    /// Who leads the build (the declared lead, the Mac mini), since when, and each member
    /// (docs/pool.md §11)
    Lead(Lead),
    /// Pause the whole build: every Mac's jobs stop at their next safe point. --here or a member
    /// (host name or id): that Mac alone, its jobs given back at their next safe point, the rest of
    /// the pool going on, until resumed (kept over restarts)
    Pause {
        /// Frozen at once, not at the next safe point (the whole build only)
        #[arg(long, conflicts_with_all = ["here", "member"])]
        now: bool,
        /// This Mac alone
        #[arg(long, conflicts_with = "member")]
        here: bool,
        /// A member alone (its host name or member id)
        member: Option<String>,
        #[command(flatten)]
        home: Home,
    },
    /// Let the build go on after `scenic pause`; --here or a member: that Mac alone
    Resume {
        /// This Mac alone
        #[arg(long, conflicts_with = "member")]
        here: bool,
        /// A member alone (its host name or member id)
        member: Option<String>,
        #[command(flatten)]
        home: Home,
    },
    /// The jobs: a running one cancelled
    #[command(subcommand)]
    Job(Job),
    /// Clear this Mac's build caches now (what later jobs copy back cheaply from the NAS; jobs
    /// running keep what they use), after a y/N: its agent does it, and says what it freed and kept
    Clean {
        /// No y/N
        #[arg(long)]
        yes: bool,
        /// Deeply: also what's costly to make again (the heritage clip while it can be made again,
        /// the Wikidata and Wikipedia answers the NAS has)
        #[arg(long)]
        deep: bool,
        #[command(flatten)]
        home: Home,
    },
    /// This Mac's disk room target: the free space its agent keeps, freeing its caches to it as far
    /// as needed and starting no job that would cross it; with none, how it stands
    Room {
        /// The target in GB, or off
        #[arg(value_name = "GB|off")]
        what: Option<String>,
        #[command(flatten)]
        places: Places,
    },
    /// This Mac's memory floor: keep at least this much memory available, whatever runs on it
    /// (off: its default, an eighth of its memory); with none, how it stands
    Memory {
        /// The floor in GB, or off
        #[arg(value_name = "GB|off")]
        what: Option<String>,
        #[command(flatten)]
        places: Places,
    },
    /// This Mac's in-use share: the cores its agent keeps free of its jobs while its owner uses it
    /// (by default 2); off: the default; with none, how it stands
    InUse {
        /// The cores kept free
        #[arg(long, value_name = "N", conflicts_with = "off")]
        cores: Option<u32>,
        /// The default again
        off: Option<Off>,
        #[command(flatten)]
        places: Places,
    },
    /// The pool's NAS load target: the busiest disk's busy share the NAS budget grants up to (by
    /// default 85, 30 to 95), kept by the lead (`scenic pool set nas-target`); off: the default;
    /// with none, how it stands
    NasTarget {
        /// The target in percent, or off
        #[arg(value_name = "PERCENT|off")]
        what: Option<String>,
        #[command(flatten)]
        home: Home,
    },
    /// The NAS reserve: the free space the NAS keeps past what bld-fetch fetches there, pool-wide,
    /// kept on the NAS; off: none; with none, how it stands
    NasRoom {
        /// The reserve in GB, or off
        #[arg(value_name = "GB|off")]
        what: Option<String>,
        #[command(flatten)]
        root: Root,
    },
    /// Remove what nothing holds from the NAS, by GC's queue on the lead, then the sweeps due (the
    /// lead's agent runs it whenever it has work)
    Gc {
        /// Says what it would remove
        #[arg(long)]
        dry_run: bool,
        /// The depth's current targets (the agent writes them, agent::gc::DepthKeep): its packs
        /// no target names are dropped
        #[arg(long, value_name = "FILE")]
        depth_keep: Option<PathBuf>,
        /// Where the sweeps' passes are kept (the agent's, agent::gc::SWEEPS_FILE): each runs when
        /// due and goes on from the folder it reached. Without it every sweep runs whole
        #[arg(long, value_name = "FILE")]
        sweeps: Option<PathBuf>,
        #[command(flatten)]
        root: Root,
    },
    /// Build finished targets again (docs/pool.md §11): their keys forgotten in the records, through
    /// a job of the lead's, so the plan offers them again. Says what it would clear; --run asks the
    /// lead
    Redo {
        /// The step ("terrain-hi")
        step: String,
        /// Its targets ("6/18/22")
        #[arg(required = true)]
        targets: Vec<String>,
        /// Ask the lead to clear them (without: says what it would clear, changing nothing)
        #[arg(long)]
        run: bool,
        #[command(flatten)]
        root: Root,
    },
    /// Back up the user's folders (the agent runs it daily)
    Backup {
        /// A local folder too
        #[arg(long, value_name = "DIR")]
        local: Option<PathBuf>,
        /// This Mac's app folder: the map server's profiles in it backed up too
        #[arg(long, value_name = "DIR")]
        app: Option<PathBuf>,
        #[command(flatten)]
        root: Root,
    },
    /// The jobs' timings (jobrt::timings): each kind's phases over its last N runs, with their
    /// totals and shares; the build's (its coordinator's log, asked of it from another Mac), or
    /// with --here this Mac's own jobs' alone
    Timings(Timings),
    /// The kept forecasts held to what happened (docs/pool.md §7.9): each job's forecast start
    /// and end against the history's, by step, Mac, horizon and code version (bias, median and
    /// 90th percentile of the absolute error), how often jobs ran in the order and on the Mac and
    /// slot forecast. With --replay, the backtest: the lead's recorded forecast inputs rerun with
    /// the forecast as the code before made it and as it is, both held to the history. Reads the
    /// pool's store (on the lead, or a copy of it: --store), only
    ForecastCheck {
        /// From (UTC): unix seconds, YYYY-MM-DD, YYYY-MM-DDTHH:MM, or back from now (12h, 3d);
        /// default 7d
        #[arg(long, value_name = "TIME")]
        from: Option<String>,
        /// To (the same forms; default now)
        #[arg(long, value_name = "TIME")]
        to: Option<String>,
        /// The backtest: the lead's forecast inputs kept in the span (the store's
        /// forecast-inputs/), rerun old and new
        #[arg(long)]
        replay: bool,
        /// With --replay: the test set's start (the same forms; default a day before the last
        /// input): the inputs from then are scored apart from those before
        #[arg(long, value_name = "TIME", requires = "replay")]
        split: Option<String>,
        /// With --replay: each forecast rerun as the code is also written to FILE, a JSON line
        /// each, as the store keeps the forecasts (each target placed, the finish), to compare one
        /// app's run with another's
        #[arg(long, value_name = "FILE", requires = "replay")]
        entries: Option<PathBuf>,
        /// As JSON
        #[arg(long)]
        json: bool,
        /// The pool's store: the lead's coordinator's folder, or a copy of it holding its history/,
        /// forecasts/ and forecast-inputs/ (default: this Mac's agent's, the lead's store when this
        /// Mac leads)
        #[arg(long, value_name = "DIR")]
        store: Option<PathBuf>,
    },
    /// The build page's Catalogues map as this Mac's agent last kept it (docs/pool.md §10): each
    /// batch of the map's log, its number, time and the map tiles it published, as JSON (what
    /// `/api/catalogs` answers)
    #[command(name = "catalogs")] // the command keeps its old spelling (task #547)
    Catalogues {
        /// Only those after this catalogue
        #[arg(long, value_name = "N")]
        after: Option<u64>,
        #[command(flatten)]
        home: Home,
    },
    /// The input gate (docs/inputs.md §4): every gate unit, its accepted version, its state, what
    /// holds it, its acceptances (those no check raises any more marked stale)
    Inputs(Inputs),
    /// The app's releases the lead keeps (docs/coordinator.md §10): the live one and the one
    /// before; and tools/app/publish.sh's asks of the lead, a release put live or rolled back
    Releases(Releases),
}

#[derive(Args, Debug)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Releases {
    #[command(subcommand)]
    pub cmd: Option<ReleasesCmd>,
    /// As JSON (`{"current": <manifest>, "previous": <manifest>}`, each null when none)
    #[arg(long)]
    pub json: bool,
    /// The NAS project folder, where the lead's contact is (default: the mounted share)
    #[arg(long, value_name = "DIR", global = true)]
    pub root: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
pub enum ReleasesCmd {
    /// A release uploaded and put live from the live version it was checked against: the lead
    /// checks the archive and every file against the manifest (refused: exit 1), and that BASE is
    /// still live (else exit 3, what is live printed as JSON)
    Push {
        /// The release's archive (tools/app/lib.zsh's app_pack)
        archive: PathBuf,
        /// Its manifest (app_manifest)
        manifest: PathBuf,
        /// The live version it was checked against, or none
        #[arg(long)]
        base: String,
    },
    /// The release before made live again, from the two as read (else exit 3, what is live printed
    /// as JSON); publish.sh --rollback checks the floor first
    Rollback {
        /// The live version
        current: String,
        /// The one before it
        previous: String,
    },
}

/// `off`.
#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Off {
    Off,
}

#[derive(Args, Debug)]
pub struct Pool {
    #[command(subcommand)]
    pub cmd: Option<PoolCmd>,
    /// The NAS project folder (default: the mounted share)
    #[arg(long, value_name = "DIR", global = true)]
    pub root: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
pub enum PoolCmd {
    /// How the pool stands (the same as `scenic pool`)
    Status,
    /// The pool's settings, kept by the lead (docs/coordination.md step 5): one set, asked of this
    /// Mac's agent, which sends it to the lead; with none, how they stand as it last had them.
    /// `placement on|off`, `nas-budget <its text>|off`, `nas-target <percent>|off`, `batch-minutes
    /// <minutes>|off` (the measured time a job of a shared step is sized to on its Mac; off: 15),
    /// `overdue-factor <times>|off` (the status flags a job past that many times its sized time),
    /// `hold-catalog on|off` (publishing held for review: the map kept back on the lead's disk),
    /// `near-slope on|off` (a done region's slope and tree cover by the z6 tiles near it), and the
    /// NAS pacing's bounds, each `<number>|off` (jobrt::budget::nas::KNOBS: `nas-step`,
    /// `nas-small`, `nas-decrease`, `nas-floor-hours`, `nas-slow`, `nas-grow-seconds`,
    /// `nas-read-seconds`, `nas-span-seconds`, `nas-cached-ms`, `nas-restore-minutes`,
    /// `nas-lone-most-minutes`, `nas-young-spans`, `nas-track-minutes`), and the needs model's
    /// percentiles and windows,
    /// each `<number>|off` (jobrt::needs::KNOBS: `needs-work-pct`, `needs-high-pct`,
    /// `needs-mem-pct`, `needs-thread-share`, `needs-runs`, `needs-off`, `needs-relearn`), and the
    /// failures' backoff, each `<number>|off` (jobrt::backoff::KNOBS: `backoff-start-hours`,
    /// `backoff-ceiling-hours`: a target that failed on a Mac kept from it that long, doubling with
    /// each failure up to the ceiling; `own-retry-start-minutes`, `own-retry-ceiling-hours`: the
    /// lead's own work's retry after a failure, likewise); the lead takes each at its next reading
    Set {
        /// The setting: placement, nas-budget, nas-target, batch-minutes, overdue-factor,
        /// hold-catalog, near-slope, one of the NAS pacing's bounds, of the needs model's knobs or
        /// of the backoff's
        name: Option<String>,
        /// Its value; off: its default (placement, hold-catalog and near-slope off)
        value: Option<String>,
        #[command(flatten)]
        home: Home,
    },
    /// A member's leases released (that Mac is gone for good: its targets go to others), or with a
    /// job, that job's progress on its Mac given up (the lead runs it wherever it fits from then)
    Release {
        /// The member (its host name; for a job's progress, or its member id)
        member: String,
        /// The job ("osm-pass 2026-10-01")
        job: Option<String>,
    },
    /// The targets' memory floors the lead's coordinator keeps (crate::agent::memguard)
    Floors {
        /// Cleared: all, a step's, or one target's
        #[arg(long)]
        clear: bool,
        /// The step
        step: Option<String>,
        /// The target
        target: Option<String>,
    },
    /// The NAS budget's probe once (jobrt::budget::nas): small files made, a larger one written
    /// and read back, in a folder of its own (made, then removed), printing MB/s and creates/s
    NasProbe {
        /// The probe's folder (default: one under the project folder's state/pool/nas-probe)
        #[arg(long, value_name = "FOLDER")]
        dir: Option<PathBuf>,
    },
    /// Each step's model of what its jobs need (agentcore::needs::model), as the lead's coordinator
    /// holds it now: its sizes' work, waits, NAS bytes and memory per unit, its parallelism, its
    /// memory by place and its runs flagged off their predictions, and where each step's memory
    /// peaks. Reads only
    Needs,
}

#[derive(Args, Debug)]
pub struct Lead {
    /// This Mac's agent's folder (default: ~/Library/Application Support/scenic/agent)
    #[arg(long, value_name = "DIR", global = true)]
    pub home: Option<PathBuf>,
    /// (Taken for the commands' common form; the lead's view is this Mac's agent's.)
    #[arg(long, value_name = "DIR", global = true, hide = true)]
    pub root: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
pub enum Job {
    /// Stop the running job building <target> (on this Mac or, through the lead, another) and give
    /// it back, not failed: no retry delay, nothing kept from its Mac, its scratch for the target
    /// cleared, so it runs again from the start
    Cancel {
        /// The job's target
        target: String,
        /// The job's step, where targets are shared
        #[arg(long, value_name = "STEP")]
        step: Option<String>,
        /// Held until the lead runs a newer app than this one
        #[arg(long)]
        rerun_after_update: bool,
        #[command(flatten)]
        home: Home,
    },
}

#[derive(Args, Debug)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Timings {
    #[command(subcommand)]
    pub cmd: Option<TimingsCmd>,
    /// One kind of job
    pub kind: Option<String>,
    /// Its last N runs
    #[arg(long, value_name = "N", default_value_t = 20)]
    pub last: usize,
    /// One Mac's runs
    #[arg(long, value_name = "MAC")]
    pub host: Option<String>,
    /// This Mac's own jobs alone
    #[arg(long, conflicts_with = "file")]
    pub here: bool,
    /// A timings log
    #[arg(long, value_name = "FILE")]
    pub file: Option<PathBuf>,
    /// As JSON
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub places: Places,
}

#[derive(Subcommand, Debug)]
pub enum TimingsCmd {
    /// Publishing end to end over the last N catalogues: each unit from its job's end to its hand-off
    /// merged, its map tiles planned, leased and packed, the catalogue, each Mac's server adopting it
    /// and its mirror through it; the map tiles each unit made stale, the steps that ran per
    /// catalogue, and the medians
    Publish {
        /// The last N catalogues
        #[arg(long, value_name = "N", default_value_t = 10)]
        last: usize,
        /// A history file (default: the pool's store's history on this Mac when it leads, else the
        /// lead's coordinator's, asked)
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        /// As JSON
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        places: Places,
    },
}

#[derive(Args, Debug)]
pub struct Inputs {
    #[command(subcommand)]
    pub cmd: Option<InputsCmd>,
    /// The NAS project folder (default: the mounted share)
    #[arg(long, value_name = "DIR", global = true)]
    pub root: Option<PathBuf>,
    /// This Mac's agent's folder (default: ~/Library/Application Support/scenic/agent)
    #[arg(long, value_name = "DIR", global = true)]
    pub home: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
pub enum InputsCmd {
    /// Every gate unit (the same as `scenic inputs`)
    List,
    /// The inputs folders listed now: the lead's agent checks what changed
    Check {
        /// One unit (default: every one)
        unit: Option<String>,
        /// Every file hashed
        #[arg(long)]
        full: bool,
    },
    /// A held warning accepted (or all the unit's), written from this Mac; errors can't be
    Accept {
        /// The unit
        unit: String,
        /// The finding
        #[arg(value_name = "FINDING ID")]
        id: Option<String>,
        /// All the unit's
        #[arg(long, conflicts_with = "id", required_unless_present = "id")]
        all: bool,
    },
    /// An acceptance undone (or every stale one)
    Unaccept {
        /// The unit
        unit: String,
        /// The finding
        #[arg(value_name = "FINDING ID")]
        id: Option<String>,
        /// Every stale one
        #[arg(long, conflicts_with = "id", required_unless_present = "id")]
        stale: bool,
    },
    /// The test unit `_gate-test` on the gate, or off it; with neither, how it stands
    Test {
        /// On or off
        state: Option<OnOff>,
        /// Off, its acceptances and records removed too
        #[arg(long)]
        forget: bool,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnOff {
    On,
    Off,
}
