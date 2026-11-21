//! The status's flags (task #953; docs/pool.md §10, Flags): what the lead finds needs a look, worked
//! out once on the lead from its own status and its coordinator, and shown the same by `scenic
//! status`, the build page's alerts, the menu bar (the lead's own status, a member's lead line) and
//! tools/dev/health.sh.
//!
//! - **Idle** (`idle`): a Mac whose last ask for jobs was refused (`Status::packing`: it asked for
//!   more than it got, so a slot of it is free) while work it could take waits. Work offered and free
//!   to take (`Open`: targets not leased, of a step it may run): flagged with the refusal, which
//!   says what in its capacity held the job back (memory and its floor, cores, disk, the NAS budget,
//!   the grants, a cold start). Refused for its room (crate::coord::sched's `Refused`, task #1170),
//!   it names the first target past it (step and tile), what that needs (memory, disk) and what
//!   this Mac is short of, each by how much ("lo 3/6/3 needs 12.7 GB of memory and 35.2 GB of disk:
//!   disk short by 19.2 GB (46 GB free · 16 GB for jobs (30 GB room target))"), then how many of
//!   the other targets offered are held by jobs, done, in backoff after failing or being refused here, or free but
//!   held back otherwise; room held
//!   for that target while this Mac's jobs end is said as the hold ("room held for a job of …").
//!   Each Mac's flag says its own room, so the flags of the Macs together say what each lacks.
//!   None free, but the plan holds work of a step any Mac takes behind
//!   other work (`Status::waiting`'s entries with a step: slope-hi behind terrain-root): flagged
//!   with those waits, and the wait of the step each names where that one waits too, never just
//!   "nothing offered". Nothing left it could take: no flag. A Mac no offer reached the room rule
//!   for says so in its refusal (`Status::packing`, `nothing_words`): the work offered to other
//!   Macs, the plan's waits, else that the plan is complete; never the room left.
//! - **Stuck** (`stuck`): a leased job whose work hasn't moved, by its worker's beats, for longer
//!   than `factor` times its step's usual stillness (`Still`). Its work moved at a beat when
//!   anything of it changed since the one before (crate::coord::lease::Lease::still): its progress
//!   line, the target under way, its targets ended, its phase, its NAS bytes, files made, listed,
//!   statted or deleted (a whole file copied counts its bytes as they come, store::nasfs's
//!   `copy_counter`), its internet bytes. Its step's usual stillness is measured from its jobs that
//!   ended well (crate::coord::history::History::still_p90s): the 90th percentile of each one's
//!   longest stretch between two beats that saw its work move (`Usual`). So a job judged is held to what it
//!   is doing now, not to how long its targets took before: a target fetching for the first time,
//!   copying from a cold cache or writing to a slow NAS moves bytes all the while (6 Nov:
//!   pyramids-fill's first GSI fetches at 19-25 min, bldprep and pack while the NAS was slow,
//!   terrain-hi copying GLO-30 at 4 MB/s, all flagged by their targets' earlier times while
//!   moving), and a job that stopped is found within a few of its step's still stretches (5 Nov:
//!   terrain-hi jobs at 0 tiles and no CPU for 20 min and more). A job slow but moving isn't
//!   flagged stuck (it may be slow): there is no flag of a job's time as a whole. Beats a worker
//!   didn't send say nothing (its being out of touch is a warning of its own, `look`).
//! - **Slow** (`slow`): a leased job whose progress, by its worker's beats, went on over the last
//!   `factor` times its step's usual longest wait for progress (the window) at less than its
//!   step's usual rate divided by `factor` (`Pace`). Its rate is in the unit its progress line says
//!   (tiles, z6 tiles, packs…: crate::coord::lease::Pace), within its part under way (one line's
//!   run on one target): the most the line has said, so a line gone back (work done again) counts
//!   nothing until it passes it, and its job view's bytes never count (a retry sending its bytes
//!   again moves no line). Its step's usual rate in that unit is the 10th percentile of its jobs' that ended well
//!   (each one's progress in the unit over the time its parts in it took: `rates` on its "done" or
//!   "end" event), its usual wait the 90th percentile of their longest stretch without progress
//!   (`gap_s`), both from its jobs that had no more threads than its part under way has had at its
//!   fewest (`threads` on the events: more threads may make a job faster, never slower, so one on
//!   fewer isn't held to runs on more), each from `ENOUGH` jobs at least
//!   (crate::coord::history::Paces::usual): a step with fewer, a part younger than its window,
//!   a job whose threads aren't said, isn't judged. A window that long holds a working
//!   job's progress however bursty its line (terrain-hi says its tiles a few hundred at a time);
//!   one with none in it is at a rate of nothing. A job flagged stuck isn't flagged slow too.
//! - **Stale** (`stale`): the lead's catalogue due (`publish::PublishLine::due_since`: held back,
//!   planned or waiting out its minute) for longer than `factor` times the most the plan holds one
//!   back and waits between two (publish::CATALOGUE_CAP_S and CATALOGUE_EVERY_S), counted from the
//!   last catalogue's going out where that's later, and no catalogue job leased (that one is
//!   stuck by its own stillness): a catalogue that should have gone out and didn't (its job
//!   never started: the lead's slots full, its plan held). A catalogue merely old, nothing new to
//!   list, isn't stale.
//! - **Repeat** (`repeat`): a run of the lead's GC or backup that ended well having done nothing
//!   (its report: `Done::empty`) within `REPEATS`' time of that duty's run before it ending, while
//!   it is that recent: the duty planned again with nothing for it to do (13 Nov: GC granted 192
//!   times in 100 s after a run that removed 1,427 files, each run removing none).
//!
//! - **Refused** (`refused`): targets whose hand-offs the lead's merge refused `REFUSED_AGAIN`
//!   times in a row or more, none taken between (`Status::handoffs_refused`,
//!   crate::coord::Coordinator::merged): work done again and again that never reaches the records
//!   (a write outside its step's write-set, a bad content name), a flag per step, with the latest
//!   refusal's Mac and why. Each refusal from the second in a row holds its targets from the
//!   worker its job ran on as a failure does (the backoff, jobrt::backoff: an hour by default,
//!   doubling with each after up to its ceiling), so the loop slows but doesn't stop by itself (a
//!   first alone may be a one-off, and holds nothing). Flagged until a hand-off of the target is
//!   merged, or the plan offers it no more, a lead's restart included (the history's refusals
//!   counted again: crate::coord's `seed_backoff`).
//! - **Too big** (`too-big`): an offered step's targets whose measure fits no Mac that runs it
//!   even at its best (its memory less its floor; its disk for jobs with what its jobs reserve and
//!   its caches can free; a Mac whose ask bounds no disk, on its memory alone: `Status::too_big`,
//!   crate::coord::Coordinator::too_big): no packing grants them nor holds room for them, so
//!   they'd wait unsaid. One past a busy Mac's room now but within its best waits for it, unflagged.
//!   A flag per offer: how many, the first with its memory and disk, and the Mac with the most
//!   memory for jobs at its best among those that run it, with that room. Flagged until a Mac with
//!   the room asks, or the measure or the plan changes.
//! - **Cost version** (`cost-version`): a step whose targets' reruns of the way it runs now (its
//!   cost version, crate::coord::cost_version, derived from its code versions) took more than the
//!   needs model's `off` (the pool's `needs-off`) times less, or more, memory than their runs
//!   before on as many threads, for `relearn` (`needs-relearn`) targets or more on one side and
//!   most of its reruns whose larger peak is past what a thread of the step adds by its needs model
//!   (`Status::not_raised`, crate::coord::Coordinator::not_raised, crate::coord::Cost::was_mb; task
//!   #1507): its code moved its memory with no version raised (its memory version, the steps
//!   table's `memory_v`, is the one for a change that moves memory and not outputs), so its
//!   targets not run since are still sized by the old code's runs; or their inputs moved as much.
//!   A flag per step and side: how many targets, the one off the most with both peaks, and the
//!   Mac of its run. Flagged until its cost version moves (its costs then of another way) or
//!   those targets run again alike.
//! - **NAS apart** (`nas-apart`): a Mac answering the lead's pacing whose probe on its own ssh to
//!   the NAS is down (crate::coord::Capacity::nas_apart's `down`, crate::agent::apart), with why
//!   (its key's agent not answering among the causes): its probe's figures are missing, and with
//!   the pool's `nas-apart-judges` on its answers are its listings on its jobs' SMB session,
//!   undecidable while its own jobs move (docs/pool.md §7.7). Flagged until the probe answers
//!   again, or the pool's `nas-apart-seconds` is set to 0 (off: no flag).
//! - **Away** (`away`): a member holding its jobs' leases while the lead hasn't heard from it for
//!   `held::AWAY_S` (2 min) or more (`Status::away`, crate::coord::Coordinator::away): "m1: 2 jobs
//!   held, not heard from since 14:02 (25 min)", their targets granted to no other Mac. Flagged
//!   until it's heard again, its leases end by its word or the owner's (`scenic pool release`), or
//!   after `held::AWAY_RELEASE_S` (12 h) unheard, when they're released.
//!
//! `factor` (stuck's, slow's and stale's) is the pool's setting (`overdue-factor`, `scenic pool
//! set` or the build page; crate::coord::asks::OVERDUE_DEFAULT while unset). A step none of whose jobs that ended well
//! measured its stillness (its first runs; every step as the stillness was first recorded) is held
//! to its target's time instead, which no still stretch of a working job outlasts, else to the
//! longest usual stillness of any step (`Usual`); nothing measured at all flags nothing.
//!
//! Nothing is flagged while the build is paused, nor on a Mac paused alone.

use super::{Status, Waiting};
use serde::{Deserialize, Serialize};

/// A flag: its kind ("idle", "stuck", "slow", "stale", "repeat", "refused", "too-big", "away",
/// "cost-version", "nas-apart"), the Mac it's about and what it says.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Flag {
    pub kind: String,
    pub mac: String,
    pub said: String,
}

impl Flag {
    /// Its line, as `scenic status` and the health check print it: "idle: …", "stuck: …", "slow: …",
    /// "stale: …", "repeat: …", "refused: …".
    pub fn line(&self) -> String {
        format!("{}: {}", self.kind, self.said)
    }
}

/// Work offered and free to take: a step's targets not leased (`own`: the lead's own planned job,
/// which no member takes).
#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    pub step: String,
    pub targets: usize,
    pub own: bool,
}

/// A leased job as the lead's coordinator holds it (crate::coord's `Coordinator::runs`): its worker,
/// lease, step, targets (and those done, as its worker's beat last said), threads, how still it is
/// (None: no beat heard yet) and its pace (None: not judged).
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub worker: String,
    pub lease: u64,
    pub step: String,
    pub targets: usize,
    pub done: Option<usize>,
    pub threads: u32,
    pub still: Option<Still>,
    pub pace: Option<Pace>,
}

/// A job's progress rate over its window (`window_s`) in its part under way's unit, and its step's
/// usual rate in that unit from its runs of `threads` threads or fewer (units a second: the
/// module's doc, Slow).
#[derive(Clone, Debug, PartialEq)]
pub struct Pace {
    pub unit: String,
    pub rate: f64,
    pub usual: f64,
    pub window_s: u64,
    pub threads: u32,
}

/// How long a job's work hasn't moved by its worker's beats (s), the usual it is held to (s, and
/// whose; None: nothing measured), and where it is, as its last beat said: the target under way
/// (empty: none, its start) and its phase.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Still {
    pub secs: u64,
    pub usual: Option<(u64, Usual)>,
    pub target: String,
    pub phase: Option<String>,
}

/// Whose usual a job's stillness is held to (crate::coord's `Coordinator::runs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Usual {
    /// Its step's usual stillness (crate::coord::history::History::still_p90s).
    Step,
    /// Its step's not measured yet: its target's time at most as measured (its start's too before
    /// its first target), crate::coord::sched's `Sched::target_most`.
    Target,
    /// Neither: the longest usual stillness of any step.
    Pool,
}

impl Usual {
    /// What the flag calls it.
    fn said(self) -> &'static str {
        match self {
            Usual::Step => "its step's usual still stretch",
            Usual::Target => "its target's usual time (its step's stillness not measured yet)",
            Usual::Pool => "the longest usual still stretch of any step (its step not measured yet)",
        }
    }
}

/// Every flag of the lead's status `st`, at `now`.
pub fn of(
    the_plan: &dyn crate::agent::seam::Plan,
    st: &Status,
    open: &[Open],
    runs: &[Run],
    factor: f64,
    now: u64,
) -> Vec<Flag> {
    if st.pause.is_some() {
        return Vec::new();
    }
    let mut v = idle(the_plan, st, open);
    v.extend(stuck(st, runs, factor));
    // (A job stuck isn't slow too.)
    let moving: Vec<Run> =
        runs.iter().filter(|r| stuck(st, std::slice::from_ref(r), factor).is_empty()).cloned().collect();
    v.extend(slow(st, &moving, factor));
    v.extend(stale(st, runs, factor, now));
    v.extend(repeat(st, now));
    v.extend(refused(st, now));
    v.extend(too_big(st));
    v.extend(not_raised(st));
    v.extend(apart(st));
    v.extend(away(st, now));
    v
}

/// The away flags (the module's doc): one per member of `Status::away`, its last word's time in the
/// lead's local time.
pub fn away(st: &Status, now: u64) -> Vec<Flag> {
    st.away
        .iter()
        .map(|a| Flag {
            kind: "away".into(),
            mac: a.member.clone(),
            said: format!(
                "{}: {} held, not heard from since {} ({}): their targets go to no other Mac until it's heard again or they're released, by the owner (scenic pool release {}) or after {} h unheard",
                a.member,
                if a.jobs == 1 { "1 job".to_string() } else { format!("{} jobs", a.jobs) },
                clock(a.heard),
                span(now.saturating_sub(a.heard)),
                a.member,
                crate::coord::held::AWAY_RELEASE_S / 3600
            ),
        })
        .collect()
}

/// Unix time `t` as this Mac's clock shows it: "14:02".
fn clock(t: u64) -> String {
    let t = t as libc::time_t;
    // SAFETY: `tm` is plain old data, filled in by the call; `t` and `tm` are valid for it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return format!("@{t}");
    }
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

/// The NAS-apart flags (the module's doc): a Mac answering the NAS's pacing whose probe on its own
/// ssh is down (crate::coord::Capacity::nas_apart's `down`).
pub fn apart(st: &Status) -> Vec<Flag> {
    st.capacity
        .iter()
        .filter_map(|(n, c)| {
            let why = c.nas_apart.as_ref()?.down.as_deref().filter(|_| c.nas_ms.is_some())?;
            let mac = crate::paces::mac_of(n);
            Some(Flag {
                kind: "nas-apart".into(),
                mac: mac.to_string(),
                said: format!(
                    "{mac}'s probe on its own ssh to the NAS is down ({why}): its figures are missing, and with nas-apart-judges on its answers are its listings on its jobs' SMB session, undecidable while its own jobs move a step or more"
                ),
            })
        })
        .collect()
}

/// The cost-version flags (the module's doc): one per step and side of `Status::not_raised`.
pub fn not_raised(st: &Status) -> Vec<Flag> {
    let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
    st.not_raised
        .iter()
        .map(|n| Flag {
            kind: "cost-version".into(),
            mac: n.mac.clone(),
            said: format!(
                "{}: {} of its {} reruns of the way it runs now took {} memory than their runs before ({} {} then, {} now): if its code moved its memory, raise its memory version (the steps table's `memory_v`), as its targets not run since are sized by their old runs; or its inputs moved as much",
                n.step,
                n.targets,
                n.reruns,
                if n.lower { "far less" } else { "far more" },
                n.target,
                gb(n.was_mb),
                gb(n.now_mb)
            ),
        })
        .collect()
}

/// The too-big flags (the module's doc): one per offer of `Status::too_big`.
pub fn too_big(st: &Status) -> Vec<Flag> {
    let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
    st.too_big
        .iter()
        .map(|b| {
            let first = if b.target.is_empty() { format!("its job of {}", b.targets) } else { b.target.clone() };
            let n = if b.targets == 1 { "target".to_string() } else { format!("{} targets", b.targets) };
            let disk = b.mac_disk_mb.map_or("no disk bound".to_string(), |d| format!("{} of disk", gb(d)));
            Flag {
                kind: "too-big".into(),
                mac: b.mac.clone(),
                said: format!(
                    "{}: {n} past every Mac that runs it, so none is granted; {first} needs {} of memory and {} of disk, the largest Mac, {}, has {} of memory and {disk} for jobs at its best",
                    b.step,
                    gb(b.mem_mb),
                    gb(b.disk_mb),
                    b.mac,
                    gb(b.mac_mem_mb)
                ),
            }
        })
        .collect()
}

/// How many times in a row a target's hand-offs are refused before it's flagged: once may be a
/// one-off (a member's write the lead's app doesn't know yet); twice, the same work refused again
/// as it came round.
pub const REFUSED_AGAIN: u32 = 2;

/// The refused flags (the module's doc): one per step with targets whose hand-offs were refused
/// `REFUSED_AGAIN` times in a row or more (`Status::handoffs_refused`), the latest refusal's Mac
/// and why.
pub fn refused(st: &Status, now: u64) -> Vec<Flag> {
    const SHOWN: usize = 4;
    let mut by_step: Vec<(&str, Vec<&crate::coord::HandoffRefusal>)> = Vec::new();
    for r in st.handoffs_refused.iter().filter(|r| r.times >= REFUSED_AGAIN) {
        match by_step.iter_mut().find(|(s, _)| *s == r.step) {
            Some((_, v)) => v.push(r),
            None => by_step.push((&r.step, vec![r])),
        }
    }
    by_step
        .into_iter()
        .filter_map(|(step, rs)| {
            let last = rs.iter().max_by_key(|r| r.at)?;
            let mut shown: Vec<String> = rs.iter().take(SHOWN).map(|r| format!("{} ×{}", r.target, r.times)).collect();
            if rs.len() > SHOWN {
                shown.push(format!("and {} more", rs.len() - SHOWN));
            }
            Some(Flag {
                kind: "refused".into(),
                mac: last.mac.clone(),
                said: format!(
                    "{step}: {} {} refused {REFUSED_AGAIN} times in a row or more ({}), the last {} ago, from {}: {}; each held from the Mac it ran on from the second refusal, as a failure is (the pool's backoff-start-hours, doubling with each after up to backoff-ceiling-hours)",
                    rs.len(),
                    if rs.len() == 1 { "target's hand-off" } else { "targets' hand-offs" },
                    shown.join(", "),
                    span(now.saturating_sub(last.at)),
                    last.mac,
                    last.why
                ),
            })
        })
        .collect()
}

/// The lead's duties whose runs say whether they did anything (`Done::empty`), each with how soon
/// after its run before ended one that did nothing and ended is a repeat: GC's queue frees a name
/// its grace after nothing holds it, so a run within that of the last one finds what that one left;
/// the backup is planned a day after its last run that ended well (`Memory::last_ok`, the same
/// second as its `Done::ended`), so the next day's ends a day or more after it.
pub const REPEATS: [(&str, u64); 2] = [("gc", super::gcqueue::GRACE_S), ("backup", super::backup::EVERY_S)];

/// The repeat flags (the module's doc): one per duty of `REPEATS` whose newest run did nothing and
/// ended within its time of the run before's end, while that newest run is within it of `now`.
pub fn repeat(st: &Status, now: u64) -> Vec<Flag> {
    let mut out = Vec::new();
    for (step, within) in REPEATS {
        // (Its runs as the status keeps them, newest first.)
        let runs: Vec<&super::Done> =
            st.recent.iter().filter(|d| !d.cancelled && super::step_of(&d.id).as_deref() == Some(step)).collect();
        let (Some(last), Some(before)) = (runs.first(), runs.get(1)) else { continue };
        let gap = last.ended.saturating_sub(before.ended);
        let ago = now.saturating_sub(last.ended);
        if !last.empty || gap >= within || ago >= within {
            continue;
        }
        let empty = runs.iter().filter(|d| d.empty).count();
        out.push(Flag {
            kind: "repeat".into(),
            mac: st.host.clone(),
            said: format!(
                "{step} ran again and did nothing, ending {} after its run before, the last {} ago ({empty} of its last {} runs did nothing): planned again with nothing for it to do",
                if gap < 60 { format!("{gap} s") } else { span(gap) },
                span(ago),
                runs.len()
            ),
        });
    }
    out
}

/// The stale flag (the module's doc): at most one, the lead's.
pub fn stale(st: &Status, runs: &[Run], factor: f64, now: u64) -> Option<Flag> {
    let due = st.publishing.as_ref()?.due_since?;
    let since = st.catalogue.as_ref().map_or(due, |c| c.at.max(due));
    let most = super::publish::CATALOGUE_CAP_S + super::publish::CATALOGUE_EVERY_S;
    let ran = now.saturating_sub(since);
    if (ran as f64) <= most as f64 * factor
        || runs.iter().any(|r| super::membership::PUBLISHES.contains(&r.step.as_str()))
    {
        return None;
    }
    let last =
        st.catalogue.as_ref().map_or("none yet".to_string(), |c| format!("{} ago", span(now.saturating_sub(c.at))));
    let why = st.publishing.as_ref().map_or("", |p| p.why.as_str());
    Some(Flag {
        kind: "stale".into(),
        mac: st.host.clone(),
        said: format!(
            "a map update due for {} hasn't gone out (past {factor}× the {} the plan holds one at most; the last {last}): {why}",
            span(ran),
            span(most)
        ),
    })
}

/// Whether Mac `mac` is paused alone, as its own status says (the lead's, or a member's).
fn held(st: &Status, mac: &str) -> bool {
    std::iter::once(st).chain(st.members.iter()).any(|s| s.host == mac && s.held.is_some())
}

/// The idle flags (the module's doc): one per Mac refused a job.
pub fn idle(the_plan: &dyn crate::agent::seam::Plan, st: &Status, open: &[Open]) -> Vec<Flag> {
    let mut out: Vec<Flag> = Vec::new();
    for (worker, why) in &st.packing {
        let mac = crate::paces::mac_of(worker).to_string();
        if held(st, &mac) || out.iter().any(|f| f.mac == mac) {
            continue;
        }
        let lead = mac == st.host;
        let free: Vec<&Open> = open.iter().filter(|o| o.targets > 0 && (lead || !o.own)).collect();
        let said = if !free.is_empty() {
            let n: usize = free.iter().map(|o| o.targets).sum();
            let steps: Vec<String> = free.iter().map(|o| format!("{} {}", o.step, o.targets)).collect();
            format!(
                "{mac} has a slot free while {n} target{} it could take wait{} ({}): {why}",
                if n == 1 { "" } else { "s" },
                if n == 1 { "s" } else { "" },
                steps.join(", ")
            )
        } else {
            let waits = held_back(the_plan, &st.waiting, lead);
            if waits.is_empty() {
                continue;
            }
            format!("{mac} has a slot free; the work left it could take waits: {}", waits.join("; "))
        };
        out.push(Flag { kind: "idle".into(), mac, said });
    }
    out
}

/// A Mac's reason for running nothing more when no job offered reached the room rule
/// (`coord::sched::Rule::Empty`, `Rule::Away`): `away`, the coordinator's words of the work offered
/// that isn't this Mac's (`Rule::Away`'s), then the plan's waits (`Status::waiting`, the lead's):
/// work a Mac could take waiting behind other work or an input (`held_back`), named with its wait;
/// on a member, the steps left only the lead runs; and the waits of no step (the records unreadable,
/// the first OpenStreetMap pass, the disk room target), as the verdict says them ("Waiting: …").
/// Only with none of these is the plan complete, as the verdict's "Nothing to build" is. No room
/// figures: nothing was refused for room. Each list cut to its first few.
pub fn nothing_words(
    the_plan: &dyn crate::agent::seam::Plan,
    waiting: &[Waiting],
    lead: bool,
    away: Option<&str>,
) -> String {
    const SHOWN: usize = 4;
    let cut = |mut list: Vec<String>, sep: &str| {
        list.dedup();
        let more = list.len().saturating_sub(SHOWN);
        list.truncate(SHOWN);
        let more = if more > 0 { format!(" and {more} more") } else { String::new() };
        format!("{}{more}", list.join(sep))
    };
    let mut said: Vec<String> = away.map(str::to_string).into_iter().collect();
    let waits = held_back(the_plan, waiting, lead);
    if !waits.is_empty() {
        said.push(format!("the work left waits: {}", cut(waits, "; ")));
    }
    if !lead {
        let mut only: Vec<String> = Vec::new();
        for s in waiting.iter().filter_map(|w| w.step.as_deref()) {
            if super::every::place(the_plan, s) != super::every::Place::Any && !only.iter().any(|o| o == s) {
                only.push(s.to_string());
            }
        }
        if !only.is_empty() {
            said.push(format!("work left only the lead runs: {}", cut(only, ", ")));
        }
    }
    let plain: Vec<String> =
        waiting.iter().filter(|w| w.step.is_none()).map(|w| format!("{}: {}", w.what, w.why)).collect();
    if !plain.is_empty() {
        let who = if lead { "waiting" } else { "the lead waits" };
        said.push(format!("{who}: {}", cut(plain, "; ")));
    }
    if said.is_empty() {
        "the plan is complete: no job is left to offer".to_string()
    } else {
        said.join("; ")
    }
}

/// What a lead with no plan made since the agent started offers: nothing until its first plan is
/// made (the restart into an update: the first took 296 s on the Mac mini, 18 Nov), said so, never
/// as the plan complete (`nothing_words`, task #1445: a job paused for the restart looked dropped).
/// The words' end, `first_plan`'s and a first plan's stall's (crate::agent::plan::Handle::stalled).
pub const FIRST_PLAN_OFFERS: &str = "its work is offered once it's made";

/// The wait of the lead's round while no plan is made since the agent started (`made`: the last
/// plan's number, crate::agent::plan::PlanView's `n`, 0 for none); None once one is. Its caller
/// adds it on the lead with the NAS there (a look without it plans nothing), when the plan isn't
/// stalled (that one's words say the first plan's minutes).
pub fn first_plan(made: u64) -> Option<Waiting> {
    (made == 0).then(|| Waiting {
        step: None,
        what: "The plan".into(),
        why: format!("the first plan since the agent started is being made: {FIRST_PLAN_OFFERS}"),
    })
}

/// The plan's waits of work a Mac could take (any Mac's step; the lead's own too on the lead): each
/// "<step> <why>", and where its wait names another step that waits too, that one's after it.
fn held_back(the_plan: &dyn crate::agent::seam::Plan, waiting: &[Waiting], lead: bool) -> Vec<String> {
    let takes = |s: &str| lead || super::every::place(the_plan, s) == super::every::Place::Any;
    waiting
        .iter()
        .filter_map(|w| w.step.as_deref().filter(|s| takes(s)).map(|s| (s, w)))
        .map(|(s, w)| {
            let behind: Vec<String> = waiting
                .iter()
                .filter_map(|o| o.step.as_deref().filter(|&t| t != s && names(&w.why, t)).map(|t| (t, o)))
                .map(|(t, o)| format!("{t}: {}", o.why))
                .collect();
            let then = if behind.is_empty() { String::new() } else { format!(" ({})", behind.join("; ")) };
            format!("{s}: {}{then}", w.why)
        })
        .collect()
}

/// Whether `text` names step `step` as a word ("terrain-root", not within "terrain-root-x").
fn names(text: &str, step: &str) -> bool {
    text.match_indices(step).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + step.len()..].chars().next();
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_');
        !word(before) && !word(after)
    })
}

/// The stuck flags (the module's doc): one per job still past `factor` times its usual.
pub fn stuck(st: &Status, runs: &[Run], factor: f64) -> Vec<Flag> {
    runs.iter()
        .filter_map(|r| {
            let mac = crate::paces::mac_of(&r.worker).to_string();
            let s = r.still.as_ref()?;
            let (usual, of) = s.usual?;
            if held(st, &mac) || (s.secs as f64) <= usual as f64 * factor {
                return None;
            }
            let at = if s.target.is_empty() { "its start".to_string() } else { s.target.clone() };
            let phase = s.phase.as_ref().map_or(String::new(), |p| format!(", {p}"));
            let said = format!(
                "{} (lease {}) on {mac}: nothing moved for {} ({at}{phase}), past {factor}× {} of {}{}, {}",
                r.step,
                r.lease,
                span(s.secs),
                of.said(),
                span(usual),
                batch(r),
                threads(r)
            );
            Some(Flag { kind: "stuck".into(), mac, said })
        })
        .collect()
}

/// The slow flags (the module's doc): one per job whose progress went on over its window at less
/// than its step's usual rate divided by `factor`.
pub fn slow(st: &Status, runs: &[Run], factor: f64) -> Vec<Flag> {
    runs.iter()
        .filter_map(|r| {
            let mac = crate::paces::mac_of(&r.worker).to_string();
            let p = r.pace.as_ref()?;
            if held(st, &mac) || p.rate >= p.usual / factor {
                return None;
            }
            let at = r.still.as_ref().map_or(String::new(), |s| {
                let t = if s.target.is_empty() { "its start" } else { s.target.as_str() };
                format!(" ({t}{})", s.phase.as_ref().map_or(String::new(), |p| format!(", {p}")))
            });
            let said = format!(
                "{} (lease {}) on {mac}: {} {} a minute over the last {}{at}, under its step's usual {} a minute (the slowest tenth of its jobs at {}) ÷ {factor}{}, {}",
                r.step,
                r.lease,
                per_min(p.rate),
                p.unit,
                span(p.window_s),
                per_min(p.usual),
                if p.threads == 1 { "one thread".to_string() } else { format!("{} threads or fewer", p.threads) },
                batch(r),
                threads(r)
            );
            Some(Flag { kind: "slow".into(), mac, said })
        })
        .collect()
}

/// A rate a second as a number a minute, to three figures or so: "0", "0.042", "1.5", "37".
fn per_min(x: f64) -> String {
    let m = x * 60.0;
    if m <= 0.0 || !m.is_finite() {
        return "0".into();
    }
    let places = match m {
        m if m >= 100.0 => 0,
        m if m >= 10.0 => 1,
        m if m >= 1.0 => 2,
        m if m >= 0.1 => 3,
        _ => 4,
    };
    let s = format!("{m:.places$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// A job's batch as its flags say it: ", 2 of 8 targets done", ", 8 targets", nothing for one.
fn batch(r: &Run) -> String {
    match r.done {
        Some(d) if r.targets > 1 => format!(", {d} of {} targets done", r.targets),
        _ if r.targets > 1 => format!(", {} targets", r.targets),
        _ => String::new(),
    }
}

/// A job's threads in words: "4 threads".
fn threads(r: &Run) -> String {
    format!("{} thread{}", r.threads, if r.threads == 1 { "" } else { "s" })
}

/// What needs a look in the lead's status `st` at `now`, a line each (`scenic status --flags`,
/// tools/dev/health.sh): its flags; the pool's warnings: the pool's `alert` (no lead: crate::agent::lead),
/// the lead or a member out of touch (its beat older than `Status::out_of_touch_s`, or a Mac the
/// lead holds a capacity of with no status heard), the lead's loop stuck (`Status::loop_stuck_s`);
/// and the jobs that failed since `since` (unix s), every Mac's.
pub fn look(st: &Status, alert: Option<&str>, since: u64, now: u64) -> Vec<String> {
    let mut out: Vec<String> = st.flags.iter().map(Flag::line).collect();
    let touch = st.out_of_touch_s;
    if let Some(a) = alert {
        out.push(format!("warning: {a}"));
    }
    if now.saturating_sub(st.beat) > touch {
        out.push(format!("warning: the lead ({}) out of touch for {}", st.host, span(now.saturating_sub(st.beat))));
    }
    if let (Some(age), Some(stuck)) = (st.loop_age_s, st.loop_stuck_s) {
        if age > stuck {
            let phase = st.loop_phase.as_deref().map(|p| format!(" in {p}")).unwrap_or_default();
            out.push(format!("warning: the lead's loop stuck for {}{phase}", span(age)));
        }
    }
    for h in &st.members {
        if now.saturating_sub(h.beat) > touch {
            out.push(format!("warning: {} out of touch for {}", h.host, span(now.saturating_sub(h.beat))));
        }
    }
    let unheard: std::collections::BTreeSet<&str> = st
        .capacity
        .iter()
        .map(|(n, _)| crate::paces::mac_of(n))
        .filter(|m| *m != st.host && !st.members.iter().any(|h| h.host == *m))
        .collect();
    for m in unheard {
        out.push(format!("warning: {m}: its status not heard lately (asleep, away, or its agent down)"));
    }
    for s in std::iter::once(st).chain(st.members.iter()) {
        for d in s.recent.iter().filter(|d| !d.ok && !d.cancelled && d.ended >= since) {
            let why = d.note.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
            out.push(format!("failed: {}: {} ({}), {}", s.host, d.what, d.id, why));
        }
    }
    out
}

/// A span in words: "40 min", "2.5 h".
fn span(s: u64) -> String {
    if s < 5400 {
        format!("{} min", s.div_ceil(60))
    } else {
        format!("{:.1} h", s as f64 / 3600.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(step: &str, why: &str) -> Waiting {
        Waiting { what: step.into(), why: why.into(), step: Some(step.into()) }
    }

    fn lead() -> Status {
        Status { host: "mini".into(), ..Default::default() }
    }

    /// A Mac refused a job while targets it could take wait: flagged with the refusal (its
    /// capacity's reason); the lead's own planned jobs count for the lead alone.
    #[test]
    fn a_refused_mac_with_work_free_is_flagged_with_why() {
        let mut st = lead();
        st.packing.insert("m4 #2".into(), "memory: 1.2 GB for a new job (6.0 GB floor)".into());
        st.packing.insert("m4".into(), "the same Mac's first slot".into());
        let open = [Open { step: "slope-deep".into(), targets: 12, own: false }];
        let f = idle(crate::agent::seam::for_tests(), &st, &open);
        assert_eq!(f.len(), 1, "one per Mac: {f:?}");
        assert_eq!(f[0].mac, "m4");
        assert!(f[0].said.contains("12 targets it could take wait (slope-deep 12)"), "{}", f[0].said);
        assert!(f[0].line().starts_with("idle: m4 has a slot free"), "{}", f[0].line());
        // (The lead's own job is no member's.)
        let own = [Open { step: "osm-pass".into(), targets: 1, own: true }];
        assert!(
            idle(crate::agent::seam::for_tests(), &st, &own).is_empty(),
            "nothing it could take, and nothing held back"
        );
        st.packing.insert("mini".into(), "cores: 0 of 8 left, a job of osm-pass takes 2".into());
        let f = idle(crate::agent::seam::for_tests(), &st, &own);
        assert_eq!((f.len(), f[0].mac.as_str()), (1, "mini"), "{f:?}");
        assert!(f[0].said.contains("cores: 0 of 8 left"), "{}", f[0].said);
    }

    /// Task #1552: a Mac answering whose probe apart is down is flagged with why; one whose probe
    /// answers, is off, or a Mac not answering at all isn't.
    #[test]
    fn a_mac_whose_probe_apart_is_down_is_flagged() {
        use crate::coord::Capacity;
        use jobrt::budget::nas::Apart;
        let mut st = lead();
        let gone = || Some(Apart { every_s: 5, down: Some("its connection ended".into()), ..Default::default() });
        let down = Capacity { nas_ms: Some(80.0), nas_apart: gone(), ..Default::default() };
        let probe = Some(Apart { ms: Some(12.0), floor_ms: Some(6.0), every_s: 5, ..Default::default() });
        let answering = Capacity { nas_ms: Some(12.0), nas_apart: probe, ..Default::default() };
        let quiet = Capacity { nas_apart: gone(), ..Default::default() };
        st.capacity = vec![("m6".into(), down), ("m4".into(), answering), ("m1".into(), quiet)];
        let f = apart(&st);
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!((f[0].kind.as_str(), f[0].mac.as_str()), ("nas-apart", "m6"));
        assert!(f[0].said.contains("down (its connection ended)"), "{}", f[0].said);
        assert!(of(crate::agent::seam::for_tests(), &st, &[], &[], 3.0, 0).iter().any(|f| f.kind == "nas-apart"));
    }

    /// Task #1367: a Mac offered no job says why from the plan's waits, with no room figure: the
    /// plan complete only with no wait at all; work behind other work or an input named with its
    /// wait; steps only the lead runs said as such on a member, the lead's own on the lead; a wait
    /// of no step (the records unreadable) said, never "complete"; work offered to other Macs first.
    #[test]
    fn a_mac_offered_nothing_says_the_plan_is_complete_or_what_waits() {
        let plan = crate::agent::seam::for_tests();
        let complete = "the plan is complete: no job is left to offer";
        assert_eq!(nothing_words(plan, &[], false, None), complete);
        assert_eq!(nothing_words(plan, &[], true, None), complete);
        // (A wait of no step: the plan can't be complete while it waits.)
        let records =
            Waiting { what: "Building".into(), why: "the build's records can't be read now".into(), step: None };
        let w = nothing_words(plan, std::slice::from_ref(&records), true, None);
        assert_eq!(w, "waiting: Building: the build's records can't be read now");
        let w = nothing_words(plan, std::slice::from_ref(&records), false, None);
        assert_eq!(w, "the lead waits: Building: the build's records can't be read now");
        let waits =
            [wait("slope-hi", "wait for terrain-root"), wait("terrain-root", "waits for the lead's NAS budget")];
        assert_eq!(
            nothing_words(plan, &waits, false, None),
            "the work left waits: slope-hi: wait for terrain-root (terrain-root: waits for the lead's NAS budget); work left only the lead runs: terrain-root"
        );
        let lead = nothing_words(plan, &waits, true, None);
        assert!(lead.starts_with("the work left waits: slope-hi: wait for terrain-root ("), "{lead}");
        assert!(
            lead.contains("; terrain-root: waits for the lead's NAS budget") && !lead.contains("only the lead"),
            "{lead}"
        );
        // (Many jobs of one step waiting alike: said once; past four, counted.)
        let many: Vec<Waiting> = ["a", "a", "b", "c", "d", "e", "f"]
            .iter()
            .map(|s| Waiting { what: (*s).into(), why: "x".into(), step: None })
            .collect();
        assert_eq!(nothing_words(plan, &many, true, None), "waiting: a: x; b: x; c: x; d: x and 2 more");
        // (Work offered, none of it this Mac's: the coordinator's words first, the waits after.)
        let away = "2 steps offered are the lead's alone: rail, pack";
        assert_eq!(nothing_words(plan, &[], false, Some(away)), away);
        let w = nothing_words(plan, &waits[..1], false, Some(away));
        assert!(w.starts_with(&format!("{away}; the work left waits: slope-hi")), "{w}");
    }

    /// Task #1445: the lead restarted into an update, its first plan not made yet: its coordinator
    /// offers nothing, said as the plan being made, never as complete (the jobs paused for the
    /// restart go on from that plan); nothing once a plan is made.
    #[test]
    fn a_lead_before_its_first_plan_says_so_not_complete() {
        let plan = crate::agent::seam::for_tests();
        let w = first_plan(0).expect("no plan yet");
        let said = nothing_words(plan, std::slice::from_ref(&w), true, None);
        assert_eq!(
            said,
            "waiting: The plan: the first plan since the agent started is being made: its work is offered once it's made"
        );
        let said = nothing_words(plan, std::slice::from_ref(&w), false, None);
        assert!(said.starts_with("the lead waits: The plan: the first plan"), "{said}");
        assert!(first_plan(1_795_009_103_855).is_none(), "a plan made");
    }

    /// Nothing free, but work of a shared step held behind another step that waits too (4 Nov:
    /// slope-hi behind terrain-root): the flag names both waits, never "nothing offered" alone.
    #[test]
    fn gcs_queue_held_flags_nothing_and_leaves_the_plan_complete() {
        // (Task #1136: what holds GC's queue is a notice, not a wait: the lead's free slot raises
        // no idle flag for it, and its plan with nothing else left is complete.)
        let mut st = lead();
        st.packing.insert(st.host.clone(), "nothing offered".into());
        st.notices = vec![crate::agent::Notice {
            what: crate::agent::gcqueue::HELD.into(),
            why: "3 names queued, none due: held by their hour's grace (all of them)".into(),
        }];
        assert!(idle(crate::agent::seam::for_tests(), &st, &[]).is_empty());
        let words = nothing_words(crate::agent::seam::for_tests(), &st.waiting, true, None);
        assert_eq!(words, "the plan is complete: no job is left to offer");
    }

    #[test]
    fn an_idle_mac_names_the_wait_its_work_is_held_behind() {
        let mut st = lead();
        st.packing.insert("m1".into(), "nothing offered is free to take: 3 held by jobs".into());
        st.waiting = vec![
            wait("slope-hi", "wait for terrain-root: 3 z3 tiles not current"),
            wait("terrain-root", "waits for the lead's NAS budget"),
            Waiting { what: "Building the regions".into(), why: "unreadable".into(), step: None },
        ];
        let f = idle(crate::agent::seam::for_tests(), &st, &[]);
        assert_eq!(f.len(), 1, "{f:?}");
        let s = &f[0].said;
        assert!(s.contains("slope-hi: wait for terrain-root: 3 z3 tiles not current (terrain-root: waits for the lead's NAS budget)"), "{s}");
        assert!(!s.contains("nothing offered"), "{s}");
        // (terrain-root is the lead's alone: its own wait is no member's to take, but it is named
        // as what slope-hi waits behind.)
        assert!(!s.contains("; terrain-root:"), "{s}");
        // Nothing waits at all: the Mac has nothing it could do, no flag.
        st.waiting.clear();
        assert!(idle(crate::agent::seam::for_tests(), &st, &[]).is_empty());
        // A Mac paused alone isn't flagged; nor is any while the build is paused.
        st.waiting = vec![wait("slope-hi", "wait for terrain-root")];
        st.members.push(Status { host: "m1".into(), held: Some(jobrt::control::Hold::new("t")), ..Default::default() });
        assert!(idle(crate::agent::seam::for_tests(), &st, &[]).is_empty());
        st.members.clear();
        st.pause = Some(jobrt::control::Pause::new(jobrt::control::Mode::Drain, "t"));
        assert!(of(crate::agent::seam::for_tests(), &st, &[], &[], 3.0, 0).is_empty());
    }

    fn run(step: &str, secs: u64, usual: Option<u64>) -> Run {
        Run {
            worker: "m1 #2".into(),
            lease: 9,
            step: step.into(),
            targets: 8,
            done: Some(2),
            threads: 4,
            still: Some(Still {
                secs,
                usual: usual.map(|u| (u, Usual::Step)),
                target: "6/55/26".into(),
                phase: Some("sampling glo30".into()),
            }),
            pace: None,
        }
    }

    /// A job moving, at `rate` tiles a second over its window of 30 min, against its step's usual
    /// `usual`.
    fn paced(rate: f64, usual: f64) -> Run {
        let pace = Pace { unit: "tiles".into(), rate, usual, window_s: 1800, threads: 4 };
        Run { pace: Some(pace), ..run("terrain-hi", 60, Some(240)) }
    }

    /// Task #990: a job whose progress goes on at less than its step's usual rate (the slowest tenth
    /// of its jobs) divided by the factor is slow, said in its unit a minute with where it is;
    /// within it, or not judged (no pace), not; a job stuck is flagged stuck alone.
    #[test]
    fn a_job_moving_slower_than_its_steps_slowest_tenth_by_the_factor_is_slow() {
        let st = lead();
        // (A crawl: 0.05 tiles a second, its step's slowest tenth 1.1.)
        let f = of(crate::agent::seam::for_tests(), &st, &[], &[paced(0.05, 1.1)], 3.0, 0);
        assert_eq!(
            f.iter().map(Flag::line).collect::<Vec<_>>(),
            ["slow: terrain-hi (lease 9) on m1: 3 tiles a minute over the last 30 min (6/55/26, sampling glo30), under its step's usual 66 a minute (the slowest tenth of its jobs at 4 threads or fewer) ÷ 3, 2 of 8 targets done, 4 threads"]
        );
        assert!(of(crate::agent::seam::for_tests(), &st, &[], &[paced(0.4, 1.1)], 3.0, 0).is_empty(), "within 3×");
        assert!(
            of(crate::agent::seam::for_tests(), &st, &[], &[paced(0.4, 1.1)], 2.5, 0).len() == 1,
            "a smaller factor set"
        );
        assert!(
            of(crate::agent::seam::for_tests(), &st, &[], &[paced(0.0, 0.0)], 3.0, 0).is_empty(),
            "its step's slowest tenth said none either"
        );
        assert!(
            of(crate::agent::seam::for_tests(), &st, &[], &[run("terrain-hi", 60, Some(240))], 3.0, 0).is_empty(),
            "not judged"
        );
        // (Nothing moved for 20 min against a usual 4: stuck, not slow as well.)
        let still = Run { pace: paced(0.0, 1.1).pace, ..run("terrain-hi", 20 * 60, Some(240)) };
        assert_eq!(
            of(crate::agent::seam::for_tests(), &st, &[], &[still], 3.0, 0)
                .iter()
                .map(|f| f.kind.as_str())
                .collect::<Vec<_>>(),
            ["stuck"]
        );
        assert_eq!((per_min(0.0007), per_min(0.025), per_min(10.0)), ("0.042".into(), "1.5".into(), "600".into()));
    }

    /// A job whose work stopped is stuck past the factor times its step's usual stillness, said
    /// with where it is and its batch's progress; within it, or of a step not measured, or before
    /// its first beat, not.
    #[test]
    fn a_job_still_past_the_factor_is_stuck() {
        let st = lead();
        let at = |r: &Run, f: f64| stuck(&st, std::slice::from_ref(r), f);
        // (5 Nov: terrain-hi jobs at 0 tiles and no CPU, still 20 min against a usual 4 min.)
        let f = at(&run("terrain-hi", 20 * 60, Some(240)), 3.0);
        assert_eq!(
            f.iter().map(Flag::line).collect::<Vec<_>>(),
            ["stuck: terrain-hi (lease 9) on m1: nothing moved for 20 min (6/55/26, sampling glo30), past 3× its step's usual still stretch of 4 min, 2 of 8 targets done, 4 threads"]
        );
        assert!(at(&run("terrain-hi", 3 * 240, Some(240)), 3.0).is_empty(), "at 3× exactly");
        assert!(at(&run("terrain-hi", 20 * 60, Some(240)), 6.0).is_empty(), "a larger factor set");
        assert!(at(&run("terrain-hi", 50 * 3_600, None), 3.0).is_empty(), "its step not measured");
        assert!(at(&Run { still: None, ..run("terrain-hi", 0, Some(240)) }, 3.0).is_empty(), "no beat heard");
        let start = Run {
            still: Some(Still { secs: 900, usual: Some((60, Usual::Target)), ..Default::default() }),
            ..run("pack", 0, None)
        };
        assert_eq!(
            at(&start, 3.0)[0].said,
            "pack (lease 9) on m1: nothing moved for 15 min (its start), past 3× its target's usual time (its step's stillness not measured yet) of 1 min, 2 of 8 targets done, 4 threads"
        );
        // A Mac paused alone isn't flagged.
        let mut st = lead();
        st.members.push(Status { host: "m1".into(), held: Some(jobrt::control::Hold::new("t")), ..Default::default() });
        assert!(stuck(&st, &[run("terrain-hi", 20 * 60, Some(240))], 3.0).is_empty());
    }

    /// The false flags of 6 Nov's health checks: jobs long past their targets' earlier times while
    /// their work moved (a first fetch, a cold copy, a slow NAS) are still a moment at most, so not
    /// stuck, however long their target takes; there is no flag of a job's time as a whole.
    #[test]
    fn a_slow_job_still_moving_is_not_flagged() {
        let st = lead();
        // (pyramids-fill 6/55/26 under way 24 min, its targets' earlier runs 1 min: its last beat
        // saw its fetch's bytes move, so it is still 0 s.)
        let fill = Run {
            still: Some(Still { secs: 0, usual: Some((120, Usual::Step)), ..Default::default() }),
            ..run("pyramids-fill", 0, None)
        };
        assert!(of(crate::agent::seam::for_tests(), &st, &[], &[fill], 3.0, 0).is_empty());
    }

    /// A catalogue due past the factor times the plan's most hold (11 min) and not going out is
    /// stale, counted from the last catalogue where later; while a catalogue job runs, or with
    /// none due (a catalogue merely old), not.
    #[test]
    fn a_catalogue_due_too_long_is_stale() {
        let now = 100_000;
        let mut st = lead();
        st.catalogue = Some(super::super::CatalogueSeen { n: 812, at: now - 6 * 3_600 });
        assert!(stale(&st, &[], 3.0, now).is_none(), "nothing due");
        let due = |since: u64| {
            Some(super::super::publish::PublishLine {
                why: "a map update now: what it would list changed".into(),
                due_since: Some(since),
                ..Default::default()
            })
        };
        st.publishing = due(now - 40 * 60);
        let f = stale(&st, &[], 3.0, now).expect("40 min due");
        assert_eq!(
            f.line(),
            "stale: a map update due for 40 min hasn't gone out (past 3× the 11 min the plan holds one at most; the last 6.0 h ago): a map update now: what it would list changed"
        );
        assert!(stale(&st, &[], 3.0, now - 8 * 60).is_none(), "32 min: within 3× 11 min");
        // (A catalogue went out 10 min ago, another due since: counted from it.)
        st.catalogue = Some(super::super::CatalogueSeen { n: 813, at: now - 600 });
        assert!(stale(&st, &[], 3.0, now).is_none());
        st.catalogue = None;
        let job = Run {
            worker: "mini".into(),
            lease: 3,
            step: "catalog".into(),
            targets: 0,
            done: None,
            threads: 1,
            still: None,
            pace: None,
        };
        assert!(stale(&st, &[job], 3.0, now).is_none(), "its job is under way");
        assert!(stale(&st, &[], 3.0, now).is_some());
    }

    /// Task #1392, the lead's runs of 13 Nov as its status keeps them (newest first): GC's run that
    /// removed 1,427 files at 21:37:45 (10 s), then runs of 0.1-0.3 s a second apart, each doing
    /// nothing. Flagged as a repeat while recent; a run that did something, one an hour after the
    /// last, or one of long ago, isn't.
    #[test]
    fn an_empty_duty_run_soon_after_the_last_is_a_repeat() {
        let now = 1_794_623_970;
        let run = |id: &str, ended: u64, secs: u64, empty: bool| super::super::Done {
            job: None,
            id: id.into(),
            what: id.into(),
            ok: true,
            ended,
            secs,
            note: String::new(),
            cancelled: false,
            empty,
        };
        let mut st = Status { host: "mini".into(), ..Default::default() };
        // (The first run, then 19 empty ones, a second apart: the status keeps 20.)
        st.recent = (0..19).map(|i| run("gc", now - 2 - i, 0, true)).collect();
        st.recent.push(run("gc", now - 21 - 10, 10, false));
        let f = repeat(&st, now);
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(
            f[0].line(),
            "repeat: gc ran again and did nothing, ending 1 s after its run before, the last 1 min ago (19 of its last 20 runs did nothing): planned again with nothing for it to do"
        );
        // (In the lead's flags with the others.)
        let plan = crate::agent::seam::for_tests();
        assert!(of(plan, &st, &[], &[], 3.0, now).iter().any(|f| f.kind == "repeat"));
        // The first run alone, which removed what it found: no flag.
        st.recent = vec![run("gc", now - 31, 10, false)];
        assert!(repeat(&st, now).is_empty());
        // An empty run past GC's grace after the one before: no repeat.
        st.recent = vec![run("gc", now, 0, true), run("gc", now - crate::agent::gcqueue::GRACE_S - 10, 10, false)];
        assert!(repeat(&st, now).is_empty());
        // One within it, flagged while it is recent; not once it is older than that.
        st.recent = vec![run("gc", now - 100, 0, true), run("gc", now - 200, 10, false)];
        assert_eq!(repeat(&st, now).len(), 1);
        assert!(repeat(&st, now + crate::agent::gcqueue::GRACE_S).is_empty());
        // The backup run again the same day, doing nothing (10 Nov: 206 runs in 2 min): a repeat.
        st.recent =
            vec![run("backup", now, 0, true), run("backup", now - 10, 8, false), run("unit 6/1/1", now, 60, false)];
        assert!(repeat(&st, now).iter().any(|f| f.said.starts_with("backup ran again")));
        // The next day's backup with nothing new, planned a day after the last ended (`last_ok`, the
        // second its `ended` says) and so ending a day after it at the soonest: none.
        st.recent = vec![run("backup", now, 7, true), run("backup", now - super::super::backup::EVERY_S, 61, false)];
        assert!(repeat(&st, now).is_empty());
    }

    /// The health check's lines: the flags, the pool's warnings, the failures since the stamp alone.
    #[test]
    fn look_says_flags_warnings_and_failures_since() {
        let now = 100_000;
        let done = |id: &str, ok: bool, ended: u64| super::super::Done {
            job: None,
            id: id.into(),
            what: format!("{id}'s work"),
            ok,
            ended,
            secs: 60,
            note: "reading\nError: the NAS went away\n".into(),
            cancelled: false,
            empty: false,
        };
        let mut st = Status { host: "mini".into(), beat: now - 5, out_of_touch_s: 300, ..Default::default() };
        st.flags.push(Flag { kind: "idle".into(), mac: "m4".into(), said: "m4 has a slot free".into() });
        st.recent = vec![done("slope-deep 10/1/1", false, now - 10), done("pack 6/1/1", false, now - 9_000)];
        st.members.push(Status {
            host: "m4".into(),
            beat: now - 1_000,
            recent: vec![done("unit 6/2/2", true, now)],
            ..Default::default()
        });
        st.capacity.push(("m1 #2".into(), Default::default()));
        st.loop_age_s = Some(900);
        st.loop_stuck_s = Some(600);
        let l = look(&st, Some("No lead for 2 h"), now - 3_600, now);
        assert_eq!(
            l,
            vec![
                "idle: m4 has a slot free",
                "warning: No lead for 2 h",
                "warning: the lead's loop stuck for 15 min",
                "warning: m4 out of touch for 17 min",
                "warning: m1: its status not heard lately (asleep, away, or its agent down)",
                "failed: mini: slope-deep 10/1/1's work (slope-deep 10/1/1), Error: the NAS went away",
            ]
        );
    }

    #[test]
    fn a_step_is_named_as_a_word() {
        assert!(names("wait for terrain-root: 3", "terrain-root"));
        assert!(!names("wait for terrain-roots", "terrain-root"));
        assert!(!names("slope-hi-x", "slope-hi"));
    }
}
