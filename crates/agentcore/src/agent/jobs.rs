//! Running one build job (docs/macs.md and docs/building.md §2): a child process in its own process group, at
//! utility priority (`taskpolicy -c utility`), the Mac kept awake while it runs (`caffeinate -i -s
//! -w`: no idle sleep, on battery too, and no sleep on mains power) but not while it's paused
//! (`SIGSTOP` to the group while a condition it needs lapses; `SIGCONT` when it holds again), and
//! stopped as a group.
//!
//! A job outlives its agent (docs/building.md §2, Restarts): its record on disk names all an agent
//! needs to tend it (its spec, threads, log, and the slot's lease as the agent last saved it,
//! `save_hand`), and a shell at the head of its group writes its exit status to a file beside the
//! record (`status_path`), so the agent after it, not its parent, still learns how it ended. An
//! agent that restarts (a newer app, its launcher restarted, a crash) leaves its jobs running, and
//! the next one takes them over (`adopt`).

use jobrt::sys::Signal;

/// A job's name (`JobSpec::id`; not unique: a target runs again after a failure, a pause, a redo,
/// each run under its own jobrt::jobid::JobId): its step (a task's kind for a leased task,
/// crate::agent::steps::TASKS), then what it's for ("unit 6/31/20", "terrain-hi 3/4/2 3/4/3", "osm-pass 2026-10-01", "tail 6/1/1"); a job
/// of no targets its step alone ("gc"). Written by its `Display`, read back by `parse` alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobName<'a> {
    pub step: &'a str,
    pub rest: Option<&'a str>,
}

impl<'a> JobName<'a> {
    pub fn parse(id: &'a str) -> Self {
        match id.split_once(' ') {
            Some((step, rest)) => JobName { step, rest: Some(rest) },
            None => JobName { step: id, rest: None },
        }
    }

    /// What it's for: its rest, or for a job of its step alone, its step again (GC's cost key:
    /// "gc gc").
    pub fn target(&self) -> &'a str {
        self.rest.unwrap_or(self.step)
    }
}

impl std::fmt::Display for JobName<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.rest {
            Some(r) => write!(f, "{} {r}", self.step),
            None => f.write_str(self.step),
        }
    }
}
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Stdio};
use std::time::{Duration, Instant};

// A job's side (its progress lines, its log read back): the runtime crate's (task #916 step 3,
// docs/crates.md), kept at these paths.
use jobrt::jobs::RUN_START;
pub use jobrt::jobs::{
    error_of, now_s, part, parts, progress, report, report_f, run_watched, said, stage, tail, unit_key, within, Said,
};

/// The NAS project folder as a child process's `--root` argument (its spec's): the spawners' one
/// way out of the type (tests/nas_access.rs).
pub fn root_arg(root: &store::nasfs::NasRoot) -> String {
    root.unchecked_path().to_string_lossy().into_owned()
}

/// Notes what a job's run of `target` of `step` cost in its costs file (`SCENIC_COSTS`, as
/// scenic-build's steps do; nothing outside a job): the most memory its processes held (sampled,
/// jobrt::sys::group_peak), `secs`, its step's way (crate::coord::cost_version) and its inputs'
/// measures (buildstore::costin). The clean-up's (crate::agent::gc) and a redo's (crate::agent::redo),
/// run by the `scenic` program.
pub fn note_cost(v: u32, step: &str, target: &str, secs: u64) {
    let Some(p) = std::env::var_os("SCENIC_COSTS") else { return };
    let line = serde_json::json!({
        "unit": crate::coord::cost_key(step, target),
        "peak_mb": jobrt::sys::group_peak() >> 20,
        "secs": secs,
        "v": v,
        "sizes": buildstore::costin::take(),
    });
    let r = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)
        .and_then(|mut f| std::io::Write::write_all(&mut f, format!("{line}\n").as_bytes()));
    if let Err(e) = r {
        eprintln!("{step}: noting what it cost: {e}");
    }
}

/// What a job needs to run: the NAS (every job's: a test's may not). It runs at any charge, at home
/// or away (the owner's choice: docs/pool.md §7.7); a record an older app wrote, with its power and
/// home, reads as this.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Needs {
    #[serde(default)]
    pub nas: bool,
}

/// What a running job is doing now (docs/pool.md §10, Live; task #518), as the agent reads it for
/// its status and its lease's beat: the phase its main thread has open (jobrt::timings, said in its
/// counts file: store::nasio::set_phase) and since when; the target under way (its
/// costs file: crate::agent::memguard::targets) and since when, and how many of its targets ended;
/// its NAS bytes read and written, files made and metadata work (its processes' counts,
/// store::nasio: the lead weighs a job past its predicted time by them, crate::coord::sched's
/// `job_weight`) and its internet bytes in
/// and out (the proxy's count of its tag, jobrt::budget::net), since it began; the CPU time its
/// processes took (the lead counts a job past its first target or its predicted time for the cores
/// it keeps busy by it, crate::coord::sched's `busy_now`); and how long it has run. Each None: not
/// said (a step that times no phases or notes no costs, a job its agent gave no folder or tag, one
/// not sampled yet).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Live {
    /// How long it has run (whole seconds): from its process's start, carried through a take-over
    /// (`Running::elapsed`; set by its agent, not by `read`). The lead takes its lease's job start
    /// from it (crate::coord::lease::Lease::began; task #992) and keeps it off the lease's view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// Unix s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_since: Option<u64>,
    /// Its cost key (crate::coord::cost_key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Unix s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_since: Option<u64>,
    #[serde(default)]
    pub targets_done: usize,
    /// Its targets (0: a job of none of its own).
    #[serde(default)]
    pub targets: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nas_read: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nas_wrote: Option<u64>,
    /// The files it made on the NAS, and its metadata work there (store::nasio's counts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nas_creates: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nas_listed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nas_stats: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nas_deletes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_in: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_out: Option<u64>,
    /// The CPU time its processes took (ms: the memory guard's sampler, every 5 s,
    /// crate::agent::memguard::Sampler::cpu_ns; set by its agent, not by `read`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_ms: Option<u64>,
    /// The time its job has been stopped (ms: frozen by a guard or paused, the sampler's
    /// `Watch::stopped_ns`; set by its agent, not by `read`), left out of the time its CPU is read
    /// over (`cores_since`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_ms: Option<u64>,
    /// Its time left by its progress's pace (whole seconds), as its status says it (its
    /// `JobProgress::eta_s`; set by its agent as it beats, not by `read`): the lead keeps it off
    /// the lease's view as it does `ran_s` (crate::coord::lease::Lease::left_by_progress).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_s: Option<u64>,
}

impl Live {
    /// A job's `Live` from its counts folder (store::nasio::ENV), its costs file, its targets' count
    /// and its internet bytes (in, out).
    pub fn read(counts: &Path, costs: &Path, targets: usize, net: Option<(u64, u64)>) -> Live {
        let phase = store::nasio::phase_in(counts).filter(|p| !p.0.is_empty());
        // (An older process says its phase's class after a tab: left out.)
        let name = phase.as_ref().map(|(t, _)| t.split_once('\t').map_or(t.as_str(), |(n, _)| n).to_string());
        let t = super::memguard::targets(costs);
        let nas = store::nasio::sum_dir(counts);
        let at = |c: store::nasio::Count| nas.map(|n| n[c as usize]);
        Live {
            phase: name,
            phase_since: phase.map(|p| p.1 / 1000),
            target_since: t.on.as_ref().map(|o| o.1),
            target: t.on.map(|o| o.0),
            targets_done: t.ended,
            targets,
            nas_read: at(store::nasio::Count::ReadBytes),
            nas_wrote: at(store::nasio::Count::WroteBytes),
            nas_creates: at(store::nasio::Count::Creates),
            nas_listed: at(store::nasio::Count::Listed),
            nas_stats: at(store::nasio::Count::Stats),
            nas_deletes: at(store::nasio::Count::Deletes),
            net_in: net.map(|n| n.0),
            net_out: net.map(|n| n.1),
            ran_s: None,
            cpu_ms: None,
            stopped_ms: None,
            left_s: None,
        }
    }

    /// Whether its job's work moved from `was` (an earlier view of it): anything it says but its CPU
    /// time, which a job spinning on nothing moves too (crate::coord::lease's stillness), and the
    /// time it was stopped, which a frozen job's grows with no work.
    pub fn moved_from(&self, was: &Live) -> bool {
        let bare = |l: &Live| Live { cpu_ms: None, stopped_ms: None, ..l.clone() };
        bare(self) != bare(was)
    }

    /// The cores its job kept busy over the `secs` since `base` (an earlier beat's view of it): its
    /// CPU time over the time it ran, `secs` less the time it was stopped (`stopped_ms`; an older
    /// agent's beat, which doesn't say it, none left out). None when either doesn't say its CPU
    /// time, or it ran under the sampler's `EVERY` of them (its CPU time lags by that, so a shorter
    /// reading is noise; a job frozen or paused throughout reads nothing, not no cores).
    pub fn cores_since(&self, base: &Live, secs: f64) -> Option<f64> {
        let stopped = self.stopped_ms.zip(base.stopped_ms).map_or(0.0, |(a, b)| a.saturating_sub(b) as f64 / 1000.0);
        let ran = secs - stopped;
        let cpu = self.cpu_ms?.saturating_sub(base.cpu_ms?) as f64 / 1000.0;
        (ran >= super::memguard::EVERY.as_secs_f64()).then(|| cpu / ran)
    }

    /// What its job has moved on the NAS since it began: bytes read and written, files made,
    /// entries listed, files statted and deleted. None unless it says all of them: an older agent's
    /// beat says its bytes alone, and weighing a job by its bytes alone would miss its files made.
    pub fn nas_moved(&self) -> Option<[u64; 5]> {
        Some([
            self.nas_read? + self.nas_wrote?,
            self.nas_creates?,
            self.nas_listed?,
            self.nas_stats?,
            self.nas_deletes?,
        ])
    }

    /// Its job's mean NAS rate (jobrt::budget::nas::Rate) over the `secs` since `base` (an earlier
    /// beat's view of the same job): what it moved over that time; None when either says not all
    /// it moved (`nas_moved`).
    pub fn nas_rate(&self, base: &Live, secs: f64) -> Option<jobrt::budget::nas::Rate> {
        let (now, then) = (self.nas_moved()?, base.nas_moved()?);
        let s = secs.max(1.0);
        let per = |i: usize| now[i].saturating_sub(then[i]) as f64 / s;
        Some(jobrt::budget::nas::Rate {
            bytes_s: per(0),
            creates_s: per(1),
            listed_s: per(2),
            stats_s: per(3),
            deletes_s: per(4),
        })
    }
}

/// One step for some targets, with the key each target will be recorded under.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    /// "terrain", "slope", "unit", "pack", "lo", "catalog".
    pub step: String,
    pub targets: Vec<(String, String)>,
}

/// A job: one step for one unit or pack, or one worldwide step.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct JobSpec {
    /// Stable id ("osm-pass 2026-09-28", "gc", "backup").
    pub id: String,
    /// What it does, in plain words, for the status ("OpenStreetMap pass (planet of 28 September)").
    pub what: String,
    /// The program and its arguments.
    pub cmd: Vec<String>,
    pub needs: Needs,
    /// Restart from scratch after the Mac slept (a stage that touched the NAS may hold dead SMB
    /// handles). Jobs resume from their completion markers, so this only repeats the current stage.
    pub restart_after_sleep: bool,
    /// A build step's targets and keys, recorded in state/build/jobs.json when it succeeds.
    #[serde(default)]
    pub record: Option<Work>,
}

/// A job running (or paused) under the agent.
pub struct Running {
    pub spec: JobSpec,
    /// Its group's head, this process's child; None when an agent before this one started it
    /// (`adopt`): its end is then read from its status file (`status`).
    child: Option<Child>,
    /// Where its group's head writes its exit status as it ends (`status_path`).
    status: PathBuf,
    /// An agent before this one started it (`adopt`).
    pub adopted: bool,
    /// An adopted job's group ended without a status (killed while no agent tended it).
    pub vanished: bool,
    /// It said its end itself while its exit hadn't ended (jobrt::control::ending: NAS calls of its
    /// left in the kernel): what of it still runs is the agent's to stop (`stop`).
    pub said_end: bool,
    caffeinate: Option<store::spawn::Detached>,
    pub pgid: i32,
    /// Its group's head's start time (`process_start`, 0 when unknown): with `started`, what tells
    /// its group from another given the same id once it's gone (`group`, `Group::is_the_jobs`).
    leader_start: u64,
    pub started: u64,
    pub log: PathBuf,
    /// Why it's frozen where it is, while it is.
    pub paused: Option<String>,
    /// Why it's stopping at its next safe point (jobrt::control), while it is.
    pub pausing: Option<String>,
    /// When it started (one taken over: when the agent before this one started it).
    pub(crate) started_at: Instant,
    /// Where its pace is measured from (time, fraction, unit, part): where this kind of progress was
    /// first seen; a taken-over job's first part from its start (agent::pace_base).
    pub progress_base: Option<(Instant, f64, String, Option<usize>)>,
    /// Its parts and the one it's on, as it last said (`part`): kept while a part's own output
    /// pushes that line out of the log's end.
    pub parts: Option<(usize, Vec<String>)>,
    /// Its progress as it last said (`said`), and the part it said it in: kept, as its parts are,
    /// while output since pushes the line out of the log's end.
    pub said: Option<(f64, f64, String, Option<usize>)>,
    /// When its progress last moved on: (the fraction, seconds since the epoch). A job whose
    /// progress hasn't moved in a long while may be stuck.
    pub moved: Option<(f64, u64)>,
    /// The worker threads it was given (RAYON_NUM_THREADS), then as its agent changes them (its
    /// threads file, jobrt::control::THREADS_ENV: docs/pool.md §7.1, Threads controlled live).
    pub threads: usize,
    /// The job watched on the threads its targets run on now, as the agent last saw them
    /// (`Agent::watch_threads`; crate::agent::threads): what it used on them since. None while it
    /// doesn't say them (a job not taking its threads as they change) or is stopped.
    pub watch: Option<crate::agent::threads::Watch>,
    /// Its threads its agent grew it by while nothing waited for its Mac's cores (the next thread's
    /// rule, crate::agent::threads::decide), given back once work waits again.
    pub grown_idle: u32,
}

/// The job record kept on disk while a job runs, so an agent started after a crash can stop an
/// orphaned job before running it again. The group leader's start time tells it from an unrelated
/// process that got the same id after a restart.
#[derive(Serialize, Deserialize)]
struct Record {
    id: String,
    pgid: i32,
    started: u64,
    #[serde(default)]
    leader_start: u64,
    /// Its step's targets and keys, and where it notes those it finished (jobrt::control::done):
    /// what an agent started after a crash records of it.
    #[serde(default)]
    work: Option<Work>,
    #[serde(default)]
    done_file: Option<PathBuf>,
    /// What an agent after this one needs to take it over (`adopt`): its spec, threads and log
    /// (none in a record an older app wrote: such a job is stopped, `stop_orphan`).
    #[serde(default)]
    spec: Option<JobSpec>,
    #[serde(default)]
    threads: usize,
    #[serde(default)]
    log: Option<PathBuf>,
    /// Why it was frozen when the record was last saved (`save_hand`).
    #[serde(default)]
    paused: Option<String>,
    /// Its agent's slot as last saved (the lease, its grant): the agent's to read (`save_hand`).
    #[serde(default)]
    hand: Option<serde_json::Value>,
}

/// Where the job of record `record` has its exit status written as it ends: beside it
/// (`job.json`: `job.status`).
pub fn status_path(record: &Path) -> PathBuf {
    record.with_extension("status")
}

/// The shell at the head of a job's group: runs the job's command (its arguments after the status
/// file's), then writes its exit status to that file (whole: by a temporary name, renamed), and
/// ends as the command did (a signal's end raised again, so its parent sees it as before).
const HEAD: &str = r#"s=$1; shift; "$@"; c=$?; printf '%s\n' "$c" > "$s.tmp" && mv -f "$s.tmp" "$s"; if [ "$c" -gt 128 ]; then kill -"$((c - 128))" $$; fi; exit "$c""#;

use jobrt::sys::{group_members, process_start};

impl Running {
    /// Starts `spec`, run `job` (jobrt::jobid: its lease's, None without one), with `threads` worker
    /// threads (RAYON_NUM_THREADS) and `env`, its output appended to `log` (its run's first line
    /// naming both, `RUN_START`), and records it in `record` (with `done_file`, where it notes the targets
    /// it finishes); under `sandbox`, a profile of `sandbox-exec` (jobrt::budget::SANDBOX: no way
    /// out but through its agent's proxy), when given.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        spec: JobSpec,
        job: Option<jobrt::jobid::JobId>,
        threads: usize,
        env: &[(&str, &str)],
        log: PathBuf,
        record: &Path,
        done_file: Option<&Path>,
        sandbox: Option<&str>,
    ) -> Result<Running> {
        if let Some(d) = log.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut out =
            File::options().create(true).append(true).open(&log).with_context(|| format!("open {}", log.display()))?;
        // (A job's log keeps its earlier runs': this run's begins here, and only what follows is
        // its progress, parts and last lines.)
        let run = job.map_or(String::new(), |j| format!(", job {j}"));
        std::io::Write::write_all(&mut out, format!("{RUN_START}{} ({}{run}) ===\n", spec.id, now_s()).as_bytes())?;
        let err = out.try_clone()?;
        // (In a unit test, `buildstore::out::testing`, every job's command as the agent made it,
        // checked against its program's table: one the program would refuse fails the test.)
        if buildstore::out::testing() {
            if let Some(Err(e)) = crate::cli::check_command(&spec.cmd) {
                panic!("{e}");
            }
        }
        let (prog, args) = spec.cmd.split_first().context("empty command")?;
        // (Its status written by the shell at its group's head, `HEAD`: read by an agent that
        // adopts it, the parent then not this process.)
        let status = status_path(record);
        std::fs::remove_file(&status).ok();
        let mut c = store::spawn::command("/bin/sh");
        c.args(["-c", HEAD, "sh"]).arg(&status);
        // (And the job's, to say its end itself when its exit may not end: jobrt::control::ending.)
        c.env(store::spawn::JOB_STATUS, &status);
        c.args(["/usr/sbin/taskpolicy", "-c", "utility"]);
        if let Some(profile) = sandbox {
            c.args(["/usr/bin/sandbox-exec", "-p", profile]);
        }
        c.arg(prog).args(args);
        // (The Python steps' output reaches the log, and so the status, as they print it: piped, it
        // would wait in their buffers, for minutes. Its threads, rayon's and the numeric libraries'
        // and osmium's alike: jobrt::control::thread_env.)
        c.envs(jobrt::control::thread_env(threads))
            .env("PYTHONUNBUFFERED", "1")
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err);
        // Its own process group, so pausing and stopping reach every process it starts.
        jobrt::sys::own_group(&mut c);
        let child = store::spawn::spawn(&mut c).with_context(|| format!("start {}", spec.id))?;
        let pgid = child.id() as i32;
        if buildstore::out::testing() {
            test_groups::track(pgid);
        }
        let caffeinate = keep_awake(child.id());
        let started = now_s();
        let leader_start = process_start(pgid).unwrap_or(0);
        let rec = Record {
            id: spec.id.clone(),
            pgid,
            started,
            leader_start,
            work: spec.record.clone(),
            done_file: done_file.map(Path::to_path_buf),
            spec: Some(spec.clone()),
            threads,
            log: Some(log.clone()),
            paused: None,
            hand: None,
        };
        std::fs::write(record, serde_json::to_vec(&rec)?)?;
        Ok(Running {
            spec,
            child: Some(child),
            status,
            adopted: false,
            vanished: false,
            said_end: false,
            caffeinate,
            pgid,
            leader_start,
            started,
            log,
            paused: None,
            pausing: None,
            started_at: Instant::now(),
            progress_base: None,
            parts: None,
            said: None,
            moved: None,
            threads,
            watch: None,
            grown_idle: 0,
        })
    }

    /// Pauses the job's whole process group (`why` goes to the status), and lets the Mac sleep.
    pub fn pause(&mut self, why: &str) {
        if self.paused.is_none() {
            jobrt::sys::signal_group(self.pgid, Signal::Stop);
            if let Some(mut c) = self.caffeinate.take() {
                let _ = c.kill();
            }
        }
        self.paused = Some(why.to_string());
    }

    /// While it's paused, SIGSTOP to its group again (the agent's loop, each round): what of it
    /// runs on is stopped. A SIGSTOP misses a member as a SIGKILL can (task #987): a child a fork
    /// makes as the signal goes out, and a member in exec, whose stop is lost as the new program
    /// starts, though it had read stopped (on the M4, load 30-60, a group stopped 0.5 to 3.5 ms
    /// after its shell's fork: 404 of 2,400 ran on 300 ms later; stopped again then, none of 2,400;
    /// stopped again at once until every member read stopped, 89 of 3,200 ran on).
    pub fn keep_paused(&self) {
        if self.paused.is_some() {
            jobrt::sys::signal_group(self.pgid, Signal::Stop);
        }
    }

    pub fn resume(&mut self) {
        if self.paused.take().is_some() {
            jobrt::sys::signal_group(self.pgid, Signal::Cont);
            self.caffeinate = keep_awake(self.pgid as u32);
        }
    }

    /// Its exit status once it has finished: its child's, or the one the job wrote itself while its
    /// exit doesn't end (jobrt::control::ending: `said_end`); an adopted job's from its status file
    /// (`said_end` too while its group is still there), or, its group gone without one (killed while no agent tended it: `vanished`), as killed.
    pub fn poll(&mut self) -> Result<Option<ExitStatus>> {
        if let Some(c) = self.child.as_mut() {
            if let Some(st) = c.try_wait()? {
                return Ok(Some(st));
            }
            let said = read_status(&self.status);
            self.said_end |= said.is_some();
            return Ok(said);
        }
        if let Some(st) = read_status(&self.status) {
            // (Its group still there: the job said its end before its exit ended, stopped as a
            // child's is.)
            self.said_end |= self.group().is_the_jobs();
            return Ok(Some(st));
        }
        if !group_members(self.pgid).is_empty() {
            return Ok(None);
        }
        // (Its status may have been written as the group emptied.)
        Ok(Some(read_status(&self.status).unwrap_or_else(|| {
            self.vanished = true;
            killed()
        })))
    }

    /// Waits for it to finish (the tests': a job that ends by itself), its exit status.
    #[cfg(test)]
    pub fn wait(&mut self) -> Result<ExitStatus> {
        if let Some(c) = self.child.as_mut() {
            return Ok(c.wait()?);
        }
        loop {
            if let Some(st) = self.poll()? {
                return Ok(st);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stops the whole group: SIGTERM (after SIGCONT, so a paused job can handle it), then SIGKILL
    /// after `grace` to whatever of it runs, sent again until none does (`stop_group`). Its head,
    /// this process's child, is reaped only then: till then its pid, and so the group's id, can't
    /// be another process's, so the signals reach the job's processes alone. When some of it
    /// still runs after `KILL_AGAIN` (a member stuck in the kernel, an SMB call that hangs), it's
    /// left to the agent to kill again each round, its head with it (`Outlived::kill_again`).
    /// A head a poll reaped already (it saw the job end: a cancel taken after its end,
    /// `Agent::cancel_slots`) holds nothing: the group is then known as a taken-over job's is
    /// (`Group::is_the_jobs`).
    pub fn stop(&mut self, grace: Duration) -> Option<Outlived> {
        let g = self.group();
        // (An unreaped head, running or ended, is still in its group; a reaped one isn't, and no
        // other process can have its pid while the group has members.)
        let held = self.child.is_some() && group_members(self.pgid).contains(&self.pgid);
        let left = if held {
            stop_group(self.pgid, grace, || !live_members(g.pgid).is_empty())
        } else {
            stop_group(self.pgid, grace, || g.is_the_jobs())
        };
        if let Some(c) = self.caffeinate.as_mut() {
            let _ = c.kill();
        }
        if left {
            eprintln!(
                "agent: {}'s group {} still runs {KILL_AGAIN:?} after its SIGKILL: killed again each round until it's gone",
                g.id, g.pgid
            );
            return Some(Outlived { group: g, head: if held { self.child.take() } else { None } });
        }
        if let Some(c) = self.child.as_mut() {
            let _ = c.wait();
        }
        None
    }

    /// Left running for the agent after this one (`adopt`): its record kept with `hand`, the
    /// agent's slot (`save_hand`); this agent's hold on the Mac's sleep let go (the next keeps it
    /// awake again).
    pub fn hand_over(mut self, record: &Path, hand: serde_json::Value) {
        save_hand(record, &self, hand);
        if let Some(mut c) = self.caffeinate.take() {
            let _ = c.kill();
        }
        // (Its child dropped unwaited: it goes on, reaped by launchd once this process has ended.)
        self.child.take();
    }

    /// Its process group as signals must know it (`Group::is_the_jobs` before each, by a thread
    /// that doesn't hold its child: crate::agent::slots).
    pub fn group(&self) -> Group {
        Group { pgid: self.pgid, leader_start: self.leader_start, started: self.started, id: self.spec.id.clone() }
    }

    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    /// Whether any of its group that runs is stopped (state T: a SIGSTOP, by a pause or a guard),
    /// as a job taken over is read (task #1137: a guard's freeze an agent before this one left
    /// with no word of it).
    pub fn stopped(&self) -> bool {
        self.pgid > 0 && live_members(self.pgid).into_iter().any(jobrt::sys::process_stopped)
    }
}

/// Keeps the Mac awake while process `pid` runs: no idle sleep (on battery too: -i), no system sleep
/// on mains power (-s), ending with it (-w).
/// Started `detached`: it lives as long as the job, so holds nothing of this process's.
fn keep_awake(pid: u32) -> Option<store::spawn::Detached> {
    store::spawn::detached("/usr/bin/caffeinate", &["-i", "-s", "-w", &pid.to_string()]).ok()
}

/// An exit status read from a job's status file (`HEAD`), when there's one that reads: a code past
/// 128 as the signal it says.
fn read_status(p: &Path) -> Option<ExitStatus> {
    let code: i32 = std::fs::read_to_string(p).ok()?.trim().parse().ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        Some(if code > 128 { ExitStatus::from_raw(code - 128) } else { ExitStatus::from_raw((code & 0xff) << 8) })
    }
    #[cfg(not(unix))]
    {
        let _ = code;
        None
    }
}

/// The status of a job killed (SIGKILL) with no word of its end.
fn killed() -> ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(9)
    }
    #[cfg(not(unix))]
    {
        unreachable!("jobs run on macOS")
    }
}

/// Saves slot state `hand` (the agent's: its lease, its grant) and whether `r` is frozen into its
/// record, for an agent after this one to take it over (`adopt`). Written whole.
pub fn save_hand(record: &Path, r: &Running, hand: serde_json::Value) {
    let Ok(b) = std::fs::read(record) else { return };
    let Ok(mut rec) = serde_json::from_slice::<Record>(&b) else { return };
    rec.hand = Some(hand);
    rec.paused = r.paused.clone();
    if let Ok(b) = serde_json::to_vec(&rec) {
        if let Err(e) = store::whole::write(record, &b) {
            eprintln!("agent: saving {}'s record: {e:#}", r.spec.id);
        }
    }
}

/// The slot state saved with the record `record` (`save_hand`), if any.
pub fn saved_hand(record: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice::<Record>(&std::fs::read(record).ok()?).ok()?.hand
}

/// A job an agent before this one left running, taken over from its record `record`: its group
/// still the job's, or ended with its status written (its end then seen at the agent's next look);
/// with the slot state that agent saved (`save_hand`). None when the record names no such job (none
/// there, one an older app wrote, no slot state saved), its group gone without a status, or not the
/// job's: `stop_orphan` then. The record stays.
pub fn adopt(record: &Path) -> Option<(Running, serde_json::Value)> {
    let rec: Record = serde_json::from_slice(&std::fs::read(record).ok()?).ok()?;
    let (spec, hand, log) = (rec.spec?, rec.hand?, rec.log?);
    let status = status_path(record);
    let g = Group { pgid: rec.pgid, leader_start: rec.leader_start, started: rec.started, id: rec.id };
    // (Its group gone, its status written: ended already. Its group id may since be another's:
    // none kept (0), so nothing signals it, nothing keeps the Mac awake by it nor watches it.)
    let ended = !g.is_the_jobs();
    if ended && read_status(&status).is_none() {
        return None;
    }
    let pgid = if ended { 0 } else { rec.pgid };
    let ran = Duration::from_secs(now_s().saturating_sub(rec.started));
    let caffeinate = if rec.paused.is_none() && !ended { keep_awake(pgid as u32) } else { None };
    Some((
        Running {
            spec,
            child: None,
            status,
            adopted: true,
            vanished: false,
            said_end: false,
            caffeinate,
            pgid,
            leader_start: rec.leader_start,
            started: rec.started,
            log,
            paused: rec.paused,
            pausing: None,
            started_at: Instant::now().checked_sub(ran).unwrap_or_else(Instant::now),
            progress_base: None,
            parts: None,
            said: None,
            moved: None,
            threads: rec.threads.max(1),
            watch: None,
            grown_idle: 0,
        },
        hand,
    ))
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(c) = self.caffeinate.as_mut() {
            let _ = c.try_wait();
        }
    }
}

/// The members of group `pgid` that run: an ended one not yet reaped (whose start can't be read)
/// is none.
fn live_members(pgid: i32) -> Vec<i32> {
    group_members(pgid).into_iter().filter(|&p| process_start(p).is_some()).collect()
}

/// How long a stop sends its SIGKILL again while any of the group runs, before leaving it to the
/// agent's rounds (`Outlived`): what a SIGKILL missed (task #987) dies within milliseconds of the
/// next; a member stuck in the kernel can take longer.
pub const KILL_AGAIN: Duration = Duration::from_secs(2);

/// Stops every process of a group: SIGTERM, then SIGKILL after `grace` if any runs, sent again
/// while `still` (some of it runs, and it's still the job's) for `KILL_AGAIN` at most
/// (`kill_until_gone`). Whether any of it still runs.
fn stop_group(pgid: i32, grace: Duration, still: impl FnMut() -> bool) -> bool {
    jobrt::sys::signal_group(pgid, Signal::Cont);
    jobrt::sys::signal_group(pgid, Signal::Term);
    let t = Instant::now();
    while t.elapsed() < grace {
        if live_members(pgid).is_empty() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    kill_until_gone(pgid, KILL_AGAIN, still)
}

/// SIGKILL to group `pgid`, sent again while `still` (some of it runs, and it's still the job's),
/// for `bound` at most (a stop's: `KILL_AGAIN`); whether any of it still runs then. A SIGKILL can miss a member: one
/// a fork under way as it went out makes after it, never signalled (or signalled while still
/// being made, the signal lost: task #987, 56 groups in 12,600 killed as they started, the M4
/// under load). The forking member dies as its fork returns, and the next SIGKILL reaches its
/// child. A group none of whose members runs stays so: a member mid-fork is running, so its
/// child is in the group before it can end.
fn kill_until_gone(pgid: i32, bound: Duration, mut still: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    loop {
        jobrt::sys::signal_group(pgid, Signal::Kill);
        // (bound ok: what was signalled ends meanwhile; the loop's bound is `bound`)
        std::thread::sleep(Duration::from_millis(10));
        if !still() {
            return false;
        }
        if t.elapsed() >= bound {
            return true;
        }
    }
}

/// What `stop_orphan` found of a job an earlier agent left: its step's targets and keys and where
/// it noted those it finished (when it said), and its process group while it can't be shown
/// stopped (some of it outlived the kill): work still running here, until the group is gone.
#[derive(Default)]
pub struct Orphan {
    pub done: Option<(Work, PathBuf)>,
    pub left: Option<Group>,
}

/// A job's process group as its record has it: its id, its leader's start time and the job's own,
/// and the job's id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub pgid: i32,
    pub leader_start: u64,
    pub started: u64,
    pub id: String,
}

impl Group {
    /// Whether the group is still the job's: its leader the process the job started; or, the
    /// leader gone, every member started after the job did (a group id isn't reused while any
    /// member lives, and is once none does). Its members as they run: one ended and not yet reaped
    /// (whose start can't be read) is none, so a group of those alone is gone, and one beside a
    /// running member doesn't hide it (task #987).
    pub fn is_the_jobs(&self) -> bool {
        let members = if self.pgid > 1 { live_members(self.pgid) } else { Vec::new() };
        !members.is_empty()
            && match process_start(self.pgid) {
                Some(t) => self.leader_start != 0 && t == self.leader_start,
                None => members.iter().all(|&p| process_start(p).is_some_and(|t| t + 2 >= self.started)),
            }
    }

    /// SIGKILL to the group again while it's still the job's (an earlier agent's job whose stop
    /// left some of it running: `stop_orphan`; a cancel's, from **jobs**' thread:
    /// crate::agent::slots); whether any of it was left.
    pub fn kill_again(&self) -> bool {
        let left = self.is_the_jobs();
        if left {
            jobrt::sys::signal_group(self.pgid, Signal::Kill);
        }
        left
    }
}

/// A job's group that still ran when its stop gave up (`Running::stop`, `KILL_AGAIN`), with its
/// head when this agent started it and hadn't reaped it: held unreaped, so the group's id can't be
/// another's.
pub struct Outlived {
    pub group: Group,
    head: Option<Child>,
}

impl Outlived {
    /// SIGKILL to the group again while any of it runs (the agent's loop, each round); whether it's
    /// still there. Once none of it runs, its head is reaped. A job taken over from an earlier
    /// agent, or one whose head a poll had reaped, has no head here: its group is known by
    /// `Group::is_the_jobs`.
    pub fn kill_again(&mut self) -> bool {
        let Some(c) = self.head.as_mut() else { return self.group.kill_again() };
        if !live_members(self.group.pgid).is_empty() {
            jobrt::sys::signal_group(self.group.pgid, Signal::Kill);
            return true;
        }
        matches!(c.try_wait(), Ok(None))
    }
}

/// Stops a job left running by an agent that ended without stopping it (a crash, a kill), from its
/// record; removes the record. What it finished, for the agent to record (jobrt::control::done),
/// and whether it's gone (`Orphan`).
pub fn stop_orphan(record: &Path) -> Orphan {
    stop_orphan_within(record, Duration::from_secs(30))
}

/// `stop_orphan`, a SIGTERM given `grace` before the SIGKILL.
fn stop_orphan_within(record: &Path, grace: Duration) -> Orphan {
    let Ok(b) = std::fs::read(record) else { return Orphan::default() };
    let mut found = Orphan::default();
    if let Ok(r) = serde_json::from_slice::<Record>(&b) {
        found.done = r.work.clone().zip(r.done_file.clone());
        let g = Group { pgid: r.pgid, leader_start: r.leader_start, started: r.started, id: r.id };
        if g.is_the_jobs() {
            eprintln!("agent: stopping {} left running by an earlier agent (group {})", g.id, g.pgid);
            found.left = stop_group(g.pgid, grace, || g.is_the_jobs()).then_some(g);
        }
    }
    std::fs::remove_file(record).ok();
    found
}

/// A unit test's (`buildstore::out::testing`): every job group a test starts, killed (by its exact
/// group id) when the test process exits, however its test ended (#654: a panicking test left its
/// job running 16.5 h). Not run if the process is killed outright; the stand-in programs also end
/// when their temp folder is gone. A group still alive then is reported on stderr.
mod test_groups {
    use std::sync::Mutex;

    static STARTED: Mutex<Vec<i32>> = Mutex::new(Vec::new());

    extern "C" fn reap() {
        for &g in STARTED.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            if !jobrt::sys::group_members(g).is_empty() {
                eprintln!("test left job group {g} running: killed");
                jobrt::sys::signal_group(g, jobrt::sys::Signal::Kill);
            }
        }
    }

    pub fn track(pgid: i32) {
        let mut v = STARTED.lock().unwrap_or_else(|e| e.into_inner());
        if v.is_empty() {
            // SAFETY: registers a plain extern "C" fn with no captured state.
            unsafe { libc::atexit(reap) };
        }
        v.push(pgid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(cmd: &[&str]) -> JobSpec {
        JobSpec {
            id: "t".into(),
            what: "test".into(),
            cmd: cmd.iter().map(|s| s.to_string()).collect(),
            needs: Needs::default(),
            restart_after_sleep: false,
            record: None,
        }
    }

    /// What `f` finds of job `r`, once it does: the tests wait for what the job did, not for a
    /// time. A job runs at utility priority, and on a loaded Mac (other builds beside it) its shell
    /// can take seconds to start or to take its next step. Five minutes is a watchdog: then the job
    /// is stopped, and the test fails.
    fn wait_for<T>(r: &mut Running, what: &str, mut f: impl FnMut(&mut Running) -> Option<T>) -> T {
        let t = Instant::now();
        loop {
            if let Some(x) = f(r) {
                return x;
            }
            if t.elapsed() > store::testkit::WATCHDOG {
                r.stop(Duration::from_secs(1));
                panic!("{what}: not within {:?}", store::testkit::WATCHDOG);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn runs_pauses_and_stops() {
        let d = tempfile::tempdir().unwrap();
        let rec = d.path().join("job.json");
        let mut r = Running::start(
            spec(&["/bin/sh", "-c", "echo hello; sleep 3600"]),
            None,
            2,
            &[],
            d.path().join("log"),
            &rec,
            None,
            None,
        )
        .unwrap();
        assert!(rec.exists());
        // Running: what it says reaches its log. Paused, it hasn't ended; stopped, it has, by the
        // stop's signal.
        wait_for(&mut r, "its hello in its log", |r| tail(&r.log, 5).contains("hello").then_some(()));
        r.pause("test");
        assert!(r.poll().unwrap().is_none());
        r.resume();
        assert!(r.stop(store::testkit::WATCHDOG).is_none());
        assert!(r.poll().unwrap().is_some_and(|st| st.code().is_none()), "stopped by a signal");
        assert!(tail(&r.log, 5).contains("hello"));
    }

    #[test]
    fn a_job_asked_to_stop_does_at_its_next_safe_point() {
        // A job that builds its targets in turn, noting each done, and stops at the next safe point
        // once its channel says so (jobrt::control's protocol, as scenic-build's steps). It says
        // which target it's on; its third takes until the ask comes (a minute at most), so the ask
        // comes while it builds that one, whatever the Mac's load: it finishes that one, notes it
        // done, and ends there, starting no other.
        let d = tempfile::tempdir().unwrap();
        let (control, done, on) = (d.path().join("control"), d.path().join("done.txt"), d.path().join("on"));
        jobrt::control::tell(&control, jobrt::control::Say::Run).unwrap();
        let script = r#"for t in 6/1/1 6/1/2 6/1/3 6/1/4 6/1/5 6/1/6 6/1/7 6/1/8; do
            if grep -q drain "$SCENIC_CONTROL"; then exit 75; fi
            echo "$t" > "$ON"
            if [ "$t" = 6/1/3 ]; then
                i=0; until grep -q drain "$SCENIC_CONTROL"; do i=$((i + 1)); [ "$i" -le 6000 ] || exit 1; sleep 0.01; done
            fi
            echo "unit $t" >> "$SCENIC_DONE"
        done"#;
        let env = [
            (jobrt::control::CONTROL_ENV, control.to_str().unwrap()),
            (jobrt::control::DONE_ENV, done.to_str().unwrap()),
            ("ON", on.to_str().unwrap()),
        ];
        let mut r = Running::start(
            spec(&["/bin/sh", "-c", script]),
            None,
            1,
            &env,
            d.path().join("log"),
            &d.path().join("job.json"),
            Some(&done),
            None,
        )
        .unwrap();
        wait_for(&mut r, "on its third target", |_| {
            std::fs::read_to_string(&on).is_ok_and(|s| s.trim() == "6/1/3").then_some(())
        });
        jobrt::control::tell(&control, jobrt::control::Say::Drain).unwrap();
        let st = wait_for(&mut r, "stopped at its next safe point", |r| r.poll().unwrap());
        assert_eq!(st.code(), Some(jobrt::control::PAUSED_EXIT));
        assert_eq!(jobrt::control::read_done(&done, "unit"), ["6/1/1", "6/1/2", "6/1/3"]);
    }

    /// A job under the budgets' sandbox (jobrt::budget::SANDBOX) can't connect out but to this
    /// Mac: a step that goes around the proxy fails at once (denied, not timed out); through the
    /// proxy, its request is metered (a plain HTTP request to a Wikimedia host, answered here).
    #[test]
    fn a_sandboxed_job_reaches_out_only_through_the_proxy() {
        use jobrt::budget::{Budget, Proxy, StepClock};
        use std::sync::Arc;
        let d = tempfile::tempdir().unwrap();
        // (This Mac's own: a listener here, its backlog answering nc's connect; the upstream the
        // proxy is told every host is.)
        let here = store::spawn::listen("127.0.0.1:0").unwrap();
        let port = here.local_addr().unwrap().port();
        let up = store::spawn::listen("127.0.0.1:0").unwrap();
        let up_addr = up.local_addr().unwrap();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            up.set_nonblocking(false).ok();
            // (One request: its head read, an answer, closed.)
            #[allow(clippy::disallowed_methods)]
            let (mut s, _) = up.accept().unwrap();
            let mut b = [0u8; 4096];
            let n = s.read(&mut b).unwrap();
            let first = String::from_utf8_lossy(&b[..n]).lines().next().unwrap_or_default().to_string();
            write!(s, "HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nupstream saw: {first}\n").unwrap();
        });
        // (A lead that gives a token a take.)
        struct Gives;
        impl jobrt::budget::Lead for Gives {
            fn take(&self, _: jobrt::budget::Class) -> Result<jobrt::budget::Given, String> {
                Ok(jobrt::budget::Given::Batch { n: 1, window: 0, for_ms: 60_000 })
            }
            fn hold(&self, _: u64) -> Result<(), String> {
                Ok(())
            }
            fn lease(
                &self,
                _: &str,
                _: jobrt::budget::LeaseOp,
                _: &str,
                _: &str,
            ) -> Result<jobrt::budget::LeaseSaid, String> {
                Err("not this test's".into())
            }
        }
        let budget = Arc::new(Budget::new("m-test", Arc::new(StepClock::at(1_800_000_000_000))).with_ledger());
        budget.set_lead(Some(Arc::new(Gives)));
        let proxy = Proxy::start(budget.clone(), Some(Arc::new(move |_: &str, _: u16| Some(up_addr)))).unwrap();
        let env: Vec<(String, String)> = proxy.env_for("job1");
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let script = format!(
            "/usr/bin/nc -v -z -G 5 192.0.2.1 9; echo \"out=$?\"; /usr/bin/nc -z -G 5 127.0.0.1 {port}; echo \"here=$?\"; /usr/bin/curl -sS -m 120 http://en.wikipedia.org/w/api.php; echo \"curl=$?\""
        );
        let log = d.path().join("log");
        let mut r = Running::start(
            spec(&["/bin/sh", "-c", &script]),
            None,
            1,
            &env,
            log.clone(),
            &d.path().join("job.json"),
            None,
            Some(jobrt::budget::SANDBOX),
        )
        .unwrap();
        let st = r.wait().unwrap();
        assert!(st.success());
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("Operation not permitted") && text.contains("out=1"), "{text}");
        assert!(text.contains("here=0"), "{text}");
        assert!(text.contains("upstream saw: GET /w/api.php HTTP/1.1") && text.contains("curl=0"), "{text}");
        assert_eq!(budget.ledger().len(), 1, "the Wikimedia request metered");
        // (curl sent its tag: its bytes counted as the job's, jobrt::budget::net.)
        let (got, sent) = proxy.net().unwrap().job("job1").unwrap();
        assert!(got > 0 && sent > 0, "{got} {sent}");
        drop(here);
    }

    /// A job's live view: the phase its counts file says (its name), the target under way
    /// and the ended ones its costs file says, its NAS bytes and files made and its internet bytes;
    /// each None when not said.
    #[test]
    fn a_jobs_live_view_reads_its_phase_target_and_bytes() {
        let d = tempfile::tempdir().unwrap();
        let (counts, costs) = (d.path().join("nascounts"), d.path().join("costs.jsonl"));
        assert_eq!(Live::read(&counts, &costs, 0, None), Live::default());
        std::fs::create_dir(&counts).unwrap();
        // (A running process's file, this one's pid: its counts, then its phase.)
        let mut b = vec![0u8; 18 * 8 + 1];
        b[0] = 9;
        b[2 * 8] = 4;
        b[3 * 8] = 3;
        b[10 * 8] = 2;
        b[11 * 8..11 * 8 + 8].copy_from_slice(&5_000u64.to_le_bytes());
        b[12 * 8..12 * 8 + 19].copy_from_slice(b"saving records\tdisk");
        std::fs::write(counts.join(format!("{}-1", std::process::id())), &b).unwrap();
        std::fs::write(&costs, "{\"unit\":\"unit 6/1/1\",\"started\":1}\n{\"unit\":\"unit 6/1/1\",\"peak_mb\":1}\n{\"unit\":\"unit 6/1/2\",\"started\":7}\n").unwrap();
        let l = Live::read(&counts, &costs, 3, Some((10, 2)));
        assert_eq!(
            l,
            Live {
                phase: Some("saving records".into()),
                phase_since: Some(5),
                target: Some("unit 6/1/2".into()),
                target_since: Some(7),
                targets_done: 1,
                targets: 3,
                nas_read: Some(9),
                nas_wrote: Some(4),
                nas_creates: Some(3),
                nas_listed: Some(0),
                nas_stats: Some(0),
                nas_deletes: Some(0),
                net_in: Some(10),
                net_out: Some(2),
                ran_s: None,
                cpu_ms: None,
                stopped_ms: None,
                left_s: None,
            }
        );
    }

    #[test]
    fn exit_status() {
        let d = tempfile::tempdir().unwrap();
        let mut r = Running::start(
            spec(&["/bin/sh", "-c", "exit 3"]),
            None,
            1,
            &[],
            d.path().join("log"),
            &d.path().join("job.json"),
            None,
            None,
        )
        .unwrap();
        let st = loop {
            if let Some(s) = r.poll().unwrap() {
                break s;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(st.code(), Some(3));
    }

    /// Task #393: a job handed over is taken over from its record by the next agent, which reads
    /// its end from its status file (not its child): its code, a pause's 75, and a kill while no
    /// agent tended it (`vanished`); one with no saved slot isn't.
    ///
    /// (The job says it's ready once its shell runs, then blocks reading a fifo: no process of its
    /// group is being started when the kill comes. A kill while its head is still forking may miss
    /// the child it is starting, which then waits on alone, its group never empty; on a loaded Mac,
    /// where a job's shell takes seconds to start, it did.)
    #[test]
    fn a_job_handed_over_is_taken_over_and_its_end_read() {
        let d = tempfile::tempdir().unwrap();
        for (code, want) in [("0", Some(0)), ("75", Some(75)), ("kill", None)] {
            let rec = d.path().join(format!("job-{code}.json"));
            let ready = d.path().join(format!("ready-{code}"));
            let go = d.path().join(format!("go-{code}"));
            let c = std::ffi::CString::new(go.to_str().unwrap()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
            // (Shell builtins only: it starts no process once ready.)
            let script = format!(
                ": > '{}'; read x < '{}'; exit {}",
                ready.display(),
                go.display(),
                if code == "kill" { "0" } else { code }
            );
            let r =
                Running::start(spec(&["/bin/sh", "-c", &script]), None, 2, &[], d.path().join("log"), &rec, None, None)
                    .unwrap();
            let pgid = r.pgid;
            assert!(adopt(&rec).is_none(), "no slot saved yet");
            r.hand_over(&rec, serde_json::json!({"lease": null}));
            let (mut a, hand) = adopt(&rec).expect("taken over");
            assert_eq!(hand, serde_json::json!({"lease": null}));
            assert!(a.adopted && a.pgid == pgid && a.threads == 2 && a.spec.cmd[2] == script);
            assert!(a.poll().unwrap().is_none());
            wait_for(&mut a, "it ready", |_| ready.exists().then_some(()));
            if code == "kill" {
                // (Its status file not written: killed with its head. The head is still this
                // test's child, as it isn't once its agent has ended: reaped here, as launchd would.)
                jobrt::sys::signal_group(pgid, Signal::Kill);
                unsafe { libc::waitpid(pgid, std::ptr::null_mut(), 0) };
            } else {
                // (Opened once it reads, blocked till then: the job is past its `ready`.)
                std::fs::write(&go, "\n").unwrap();
            }
            let st = wait_for(&mut a, "its end", |a| a.poll().unwrap());
            assert_eq!(st.code(), want);
            assert_eq!(a.vanished, code == "kill");
            unsafe { libc::waitpid(pgid, std::ptr::null_mut(), 0) };
            assert!(wait_for(&mut a, "the group empty", |a| group_members(a.pgid).is_empty().then_some(true)));
        }
    }

    /// Task #393 review: a job that ended while no agent tended it, its group gone (its id free to
    /// be another's), is taken over as ended: its status read, no group kept (0), so stopping it
    /// signals nothing.
    #[test]
    fn a_job_ended_before_its_take_over_keeps_no_group() {
        let d = tempfile::tempdir().unwrap();
        let rec = d.path().join("job.json");
        let r =
            Running::start(spec(&["/bin/sh", "-c", "exit 4"]), None, 1, &[], d.path().join("log"), &rec, None, None)
                .unwrap();
        let pgid = r.pgid;
        r.hand_over(&rec, serde_json::json!({"lease": null}));
        unsafe { libc::waitpid(pgid, std::ptr::null_mut(), 0) };
        let (mut a, _) = adopt(&rec).expect("taken over, ended");
        assert_eq!(a.pgid, 0);
        assert!(a.caffeinate.is_none());
        assert_eq!(a.poll().unwrap().and_then(|s| s.code()), Some(4));
        a.stop(Duration::from_secs(1));
    }

    /// Task #1141: a job whose work failed past a NAS deadline says its end itself (as
    /// jobrt::control::ending writes it, to the path its agent gave it) and then never finishes
    /// exiting, as a process whose thread is stuck in an SMB call doesn't: its agent takes the
    /// status it said as its end, at once, and stops what of it still runs.
    #[test]
    fn a_job_that_said_its_end_has_ended_though_its_exit_hasnt() {
        let d = tempfile::tempdir().unwrap();
        // (`exec`: the sleep is the job's process, as a stuck exit leaves the job's own.)
        let cmd = r#"printf '1\n' > "$SCENIC_JOB_STATUS.said.tmp" && mv "$SCENIC_JOB_STATUS.said.tmp" "$SCENIC_JOB_STATUS"; exec /bin/sleep 3600"#;
        let mut r = Running::start(
            spec(&["/bin/sh", "-c", cmd]),
            None,
            1,
            &[],
            d.path().join("log"),
            &d.path().join("job.json"),
            None,
            None,
        )
        .unwrap();
        let t = Instant::now();
        let st = wait_for(&mut r, "its end, as it said it", |r| r.poll().unwrap());
        store::testkit::ended_before(t, Duration::from_secs(3600), "taken at once, not when its exit ends");
        assert_eq!(st.code(), Some(1));
        assert!(r.said_end, "said by the job, its process still there");
        assert!(jobrt::sys::signal_group(r.pgid, Signal::Probe), "the job's process still runs");
        let pgid = r.pgid;
        assert!(r.stop(store::testkit::WATCHDOG).is_none(), "what of it ran, stopped");
        assert!(!jobrt::sys::signal_group(pgid, Signal::Probe));
        // (Review: taken over by a later agent, the same: its end as it said it, what of it still
        // runs stopped.)
        let rec = d.path().join("job2.json");
        let r = Running::start(spec(&["/bin/sh", "-c", cmd]), None, 1, &[], d.path().join("log2"), &rec, None, None)
            .unwrap();
        let status = r.status.clone();
        store::testkit::eventually("its end said", || status.exists());
        r.hand_over(&rec, serde_json::json!({"lease": null}));
        let (mut a, _) = adopt(&rec).expect("taken over");
        assert_eq!(a.poll().unwrap().and_then(|s| s.code()), Some(1));
        assert!(a.said_end, "said by the job, its group still there");
        let pgid = a.pgid;
        assert!(a.stop(store::testkit::WATCHDOG).is_none(), "what of it ran, stopped");
        assert!(!jobrt::sys::signal_group(pgid, Signal::Probe));
    }

    #[test]
    fn orphans_are_stopped() {
        let d = tempfile::tempdir().unwrap();
        let rec = d.path().join("job.json");
        // The shell leaves a sleep behind in its group and exits: an orphan, as after a crash.
        let mut r = Running::start(
            spec(&["/bin/sh", "-c", "/bin/sleep 3600 & echo started"]),
            None,
            1,
            &[],
            d.path().join("log"),
            &rec,
            None,
            None,
        )
        .unwrap();
        while r.poll().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(50));
        }
        let pgid = r.pgid;
        assert!(jobrt::sys::signal_group(pgid, Signal::Probe), "the sleep is still in the group");
        // (Given ten minutes' grace, it's stopped well before: by the SIGTERM, which a sleep
        // doesn't outlive; one that didn't stop it would have it wait the grace out.)
        let t = Instant::now();
        stop_orphan_within(&rec, Duration::from_secs(600));
        assert!(t.elapsed() < Duration::from_secs(600), "stopped by SIGTERM, not after the grace");
        assert!(!jobrt::sys::signal_group(pgid, Signal::Probe));
        assert!(!rec.exists());
    }

    /// A job (its head's shell running `cmd`) in a temporary folder, and the number of its group's
    /// running members that are `sleep`.
    fn sleeper(d: &Path, cmd: &str) -> Running {
        Running::start(spec(&["/bin/sh", "-c", cmd]), None, 1, &[], d.join("log"), &d.join("job.json"), None, None)
            .unwrap()
    }

    fn sleeps(pgid: i32) -> usize {
        live_members(pgid).into_iter().filter_map(jobrt::sys::process).filter(|p| p.exe == "sleep").count()
    }

    /// A `sleep` started into group `pgid` after a signal to it: a member that signal missed, as a
    /// fork under way as it went out makes one (task #987).
    fn late_member(pgid: i32) -> Child {
        use std::os::unix::process::CommandExt;
        let mut c = store::spawn::command("/bin/sleep");
        c.arg("3600").process_group(pgid);
        store::spawn::spawn(&mut c).unwrap()
    }

    fn stopped(pid: u32) -> bool {
        jobrt::sys::process_stopped(pid as i32)
    }

    /// Task #987: a stop's SIGKILL is sent again while any of the group runs: a member the first
    /// missed (started into the group after it) is killed by the next, the head held unreaped
    /// meanwhile, so the group's id stays the job's.
    #[test]
    fn a_stop_kills_again_what_its_sigkill_missed() {
        let d = tempfile::tempdir().unwrap();
        let mut r = sleeper(d.path(), "/bin/sleep 3600 & /bin/sleep 3600; wait");
        let pgid = r.pgid;
        store::testkit::eventually("its two sleeps", || sleeps(pgid) == 2);
        let (mut late, mut looks) = (None, 0);
        // (Bounded by the watchdog, not `KILL_AGAIN`: the late member's start is inside the loop,
        // and a start can take 25 s on a loaded test Mac, #1157.)
        let left = kill_until_gone(pgid, store::testkit::WATCHDOG, || {
            looks += 1;
            if looks == 1 {
                late = Some(late_member(pgid));
            }
            !live_members(pgid).is_empty()
        });
        assert!(!left, "none of the group runs");
        assert!(looks >= 2, "the SIGKILL sent again after the late member came");
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(late.unwrap().wait().unwrap().signal(), Some(libc::SIGKILL));
        // Its head ended, not reaped until the stop: nothing left, its end the SIGKILL's.
        assert!(r.stop(store::testkit::WATCHDOG).is_none());
        assert!(r.poll().unwrap().is_some_and(|st| st.signal() == Some(libc::SIGKILL)));
    }

    /// Task #987: a group still running when its stop gave up is killed again each round while any
    /// of it runs, its head (ended, held unreaped) reaped once none does.
    #[test]
    fn a_group_left_after_its_stop_is_killed_again() {
        // (The job's start as an agent records it, before its head: every member starts after,
        // however long the head takes to fork and end on a loaded Mac, #1157.)
        let started = now_s();
        let mut c = store::spawn::command("/bin/sh");
        c.args(["-c", "/bin/sleep 3600 & exit 0"]);
        jobrt::sys::own_group(&mut c);
        let head = store::spawn::spawn(&mut c).unwrap();
        let pgid = head.id() as i32;
        store::testkit::eventually("its head ended, the sleep left", || {
            process_start(pgid).is_none() && live_members(pgid).len() == 1
        });
        let group = Group { pgid, leader_start: 0, started, id: "left".into() };
        let mut o = Outlived { group, head: Some(head) };
        assert!(o.kill_again());
        assert!(group_members(pgid).contains(&pgid), "its head held unreaped while some of it ran");
        store::testkit::eventually("the sleep gone", || live_members(pgid).is_empty());
        store::testkit::eventually("its head reaped", || !o.kill_again());
        assert!(matches!(o.head.as_mut().unwrap().try_wait(), Ok(Some(_))));
    }

    /// Task #987: a paused job is stopped again each round: a member its SIGSTOP missed (started
    /// into the group after it) is stopped too.
    #[test]
    fn a_paused_job_stopped_again_stops_what_its_sigstop_missed() {
        let d = tempfile::tempdir().unwrap();
        let mut r = sleeper(d.path(), "/bin/sleep 3600");
        let pgid = r.pgid;
        store::testkit::eventually("its sleep", || sleeps(pgid) == 1);
        r.pause("test");
        let mut late = late_member(pgid);
        store::testkit::eventually("the late member running", || process_start(late.id() as i32).is_some());
        assert!(!stopped(late.id()));
        r.keep_paused();
        store::testkit::eventually("the late member stopped", || stopped(late.id()));
        // Resumed: every member goes on, the one stopped again too.
        r.resume();
        store::testkit::eventually("the late member going on", || !stopped(late.id()));
        assert!(r.stop(store::testkit::WATCHDOG).is_none());
        late.wait().unwrap();
    }

    /// Task #987: a job the memory guard froze is stopped again each round (`Sampler::keep_frozen`):
    /// a member its SIGSTOP missed is stopped too; thawed, every member goes on.
    #[test]
    fn a_frozen_job_stopped_again_stops_what_its_sigstop_missed() {
        let d = tempfile::tempdir().unwrap();
        let mut r = sleeper(d.path(), "/bin/sleep 3600");
        let pgid = r.pgid;
        store::testkit::eventually("its sleep", || sleeps(pgid) == 1);
        let s = crate::agent::memguard::Sampler::new(1);
        s.watch(0, crate::agent::memguard::Watch { pgid, ..Default::default() });
        assert!(s.freeze(0));
        let mut late = late_member(pgid);
        store::testkit::eventually("the late member running", || process_start(late.id() as i32).is_some());
        assert!(!stopped(late.id()));
        s.keep_frozen(0);
        store::testkit::eventually("the late member stopped", || stopped(late.id()));
        assert!(s.thaw(0));
        store::testkit::eventually("the late member going on", || !stopped(late.id()));
        assert!(r.stop(store::testkit::WATCHDOG).is_none());
        late.wait().unwrap();
    }

    /// Task #987: a group known by `Group::is_the_jobs` (an earlier agent's job, a cancel's on
    /// **jobs**' thread: crate::agent::slots) is killed again while any of it runs: a member the
    /// last SIGKILL missed (started into the group after it) is killed by the next.
    #[test]
    fn a_group_killed_again_kills_what_its_last_sigkill_missed() {
        // (The job's start as an agent records it, before its head: every member starts after,
        // however long the head takes to fork and end on a loaded Mac, #1157.)
        let started = now_s();
        let mut c = store::spawn::command("/bin/sh");
        c.args(["-c", "/bin/sleep 3600 & exit 0"]);
        jobrt::sys::own_group(&mut c);
        // (Its head ended, held unreaped till the end: the group stays, so a member can join it
        // after the SIGKILL.)
        let mut head = store::spawn::spawn(&mut c).unwrap();
        let pgid = head.id() as i32;
        store::testkit::eventually("its head ended, the sleep left", || {
            process_start(pgid).is_none() && live_members(pgid).len() == 1
        });
        let g = Group { pgid, leader_start: 0, started, id: "left".into() };
        assert!(g.kill_again());
        let mut late = late_member(pgid);
        store::testkit::eventually("the late member running", || process_start(late.id() as i32).is_some());
        assert!(g.kill_again());
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(late.wait().unwrap().signal(), Some(libc::SIGKILL));
        store::testkit::eventually("none of it left", || !g.kill_again());
        head.wait().unwrap();
    }
}
