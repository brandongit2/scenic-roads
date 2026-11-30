//! The memory guard (docs/pool.md §7.1–7.2): macOS swaps rather than kills, so a Mac short of
//! memory swaps for as long as it stays short, every job and the owner's own work with it. The
//! guard keeps the Mac's memory floor (crate::agent::memfloor) available, whatever takes the rest.
//!
//! - **Sampled on a thread of its own** (`Sampler`, every `EVERY`, whatever the agent's loop is
//!   waiting on: a share that stalls stalls the loop, not this): each running job's processes'
//!   physical footprints summed (jobrt::sys::footprint_of_group), kept per target as the most the
//!   job held while that target was under way (`Watch::current`); and with them the Mac's memory
//!   (`Reading`): what is available (jobrt::sys::memory_available: what macOS hands out at no
//!   cost, and what it frees by compressing idle memory with its pressure left normal), the swap
//!   grown lately, and the kernel's pressure level.
//! - **Learned:** what a job held while a target was under way is that target's
//!   **floor** (`Floor`: crate::coord's floors), the same kind of figure as a run's own measure (a
//!   job's processes together, sampled), which takes its place.
//! - **Guarded:** while the Mac is below its floor (`Reading::short_mb`: its available memory, the
//!   swap grown lately off, under the floor; or the brake acting, `Reading::acts`), jobs are given back by measure
//!   (`decide_by`, against what the jobs may hold before the Mac is below: `Reading::room_mb`),
//!   and only when that relieves the Mac (`worth_stopping`: the jobs hold what it's short, and the
//!   shortfall is theirs, not the other processes' growth; the floor's drain never gives a running
//!   job back for outside pressure, which holds new work off through admission,
//!   `Reading::held_back`; the brake still freezes running jobs under it, and gives one back past
//!   the drain's grace): when the largest fits
//!   alone, another stops at its next safe point (the newest, then the least progressed, one at a
//!   time while those left still pass); the largest, past it by itself, stops
//!   at once only while the brake is on (`Reading::brake`: the kernel's memory pressure at warning
//!   or worse, or swap grown past what was available above the floor; the thread freezes it then,
//!   at once, the agent's loop stopping it only when that relieves the Mac: `worth_stopping`), else
//!   at its next safe point too. A Mac whose memory can't be read guards nothing.
//! - **Cooled down:** a job given back holds new work off the Mac (`Reading::cooling`) until what's
//!   available is back past the floor and that job's peak, or `COOL_WAIT` has passed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How often the jobs' memory is sampled.
pub const EVERY: Duration = Duration::from_secs(5);

/// How often the top of each job's scratch folder is looked at for the disk it takes (docs/pool.md
/// §7.7: the allocated sizes of the files there, no walk of its tree), and the window a job's disk
/// growth is judged over.
pub const DISK_EVERY: Duration = Duration::from_secs(60);

/// The window the swap grown is judged over (`Reading`). Recent, so the owner's own use growing
/// swap hours ago doesn't leave the Mac below its floor for good.
pub const SWAP_WINDOW: Duration = Duration::from_secs(300);

/// The span a sample of the rest of the Mac is averaged over (`Reading`): a minute, twelve of the
/// sampler's readings, the time the guard keeps a job frozen before it decides on it (crate::agent's
/// `PRESSURE_HOLD`, this figure), so a decision on a frozen job reads only the samples since the
/// freeze. A peak shorter than that, which the guard wouldn't act on, neither grants a job nor
/// sets the least the other processes' growth is read from: the M1's available swung between 0.05
/// and 2.5 GB within 10 s on 19 Nov, its jobs holding next to nothing (task #1492). A fall shows at
/// once.
pub const MEAN_OVER: Duration = Duration::from_secs(EVERY.as_secs() * 12);

/// The longest a give-back's cool-down holds new work off the Mac (`Reading::cooling`): the swap
/// window, so the swap a give-back's shortage grew has left the reading new work is let in by. It
/// outlasts most outside swings: on the M4's live series (the 10 s ring, the 7.8 h of 4 Nov since
/// the available was recorded), other processes' rises of 2 GB or more fell back within 60 s at
/// the median and 190 s at the 90th percentile (docs/pool.md §7.1).
pub const COOL_WAIT: Duration = SWAP_WINDOW;

/// The Mac's memory as the sampler reads it (MB), against its floor (crate::agent::memfloor), with
/// the jobs' memory sampled beside it: what the guard gives back by, and the asks' room
/// (docs/pool.md §7.1). The jobs' own memory is read as each sample has it, the rest of the Mac's
/// rises by their mean over the last `MEAN_OVER`: what's available is what the jobs and it hold,
/// together, averaged, less what the jobs hold now (a job's growth takes from the one what it adds
/// to the other, so it shows at once), and never more than the sample has (a fall shows at once:
/// only a peak is averaged away).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Reading {
    /// The memory available (jobrt::sys::memory_available; at most the sample's, a rise of the rest
    /// of the Mac's averaged over `MEAN_OVER`), and the jobs' memory together.
    pub avail_mb: u64,
    pub held_mb: u64,
    /// Of `avail_mb`, what macOS frees by compressing idle memory with its pressure left normal
    /// (jobrt::sys::Available's `compressible`).
    pub compress_mb: u64,
    /// The floor in force.
    pub floor_mb: u64,
    /// The swap grown within `SWAP_WINDOW`: its use now less the least in the window.
    pub swap_grown_mb: u64,
    /// How much less of `avail_mb` there was at its least within `SWAP_WINDOW` (MB): the lowest of
    /// the window's means (over `MEAN_OVER`) of what's available and what the jobs hold, the sample
    /// now among them, under `avail_mb` and what the jobs hold; 0 on a steady Mac, and during a
    /// fall. Admission goes by that low (`admit_mb`, `held_back`, `cooling`): a job granted at a
    /// peak of the rest of the Mac's swing is below the floor at its next trough.
    pub dip_mb: u64,
    /// What the Mac's other processes (not the jobs) took more within `SWAP_WINDOW`: the memory in
    /// use and the swap, less what the jobs hold, as this reading has it (the more of the sample's
    /// and its mean over `MEAN_OVER`, as `avail_mb` is the less), over the least of those means in
    /// the window (the series `dip_mb` reads): a peak averaged away is no growth, and a trough
    /// they make, the shortfall it brings, theirs. A stop weighs
    /// it (`worth_stopping`): a shortfall the rest of the Mac made isn't the jobs' doing. A
    /// difference, not whose memory it is: what the jobs cause outside their process groups (the
    /// kernel's and SMB's buffers for their reads, services over XPC) and the swing of
    /// `compress_mb` as the compressor's ratio moves read as the others'; weighed against the
    /// Mac's whole deficit, which bounds that.
    pub others_grown_mb: u64,
    /// The kernel's memory pressure level (1 normal, 2 warning, 4 critical; 0 unknown).
    pub pressure: u32,
    /// A give-back's cool-down (crate::agent's `mem_cool`): the memory available it waits for (MB:
    /// the floor and the given-back job's peak) and when it ends at the latest (unix s); 0, none.
    pub cool_mb: u64,
    pub cool_until: u64,
}

/// The brake's first test, the kernel's pressure (1 normal, 2 warning, 4 critical; 0 unknown) at
/// warning or critical: why, in words; None below. `Reading::brake`'s, and the NAS import's before
/// each source (crate::agent::nasimport).
pub fn pressure_brake(pressure: u32) -> Option<String> {
    match pressure {
        p if p >= 4 => Some("macOS's memory pressure is critical".into()),
        p if p >= 2 => Some("macOS's memory pressure is at warning".into()),
        _ => None,
    }
}

impl Reading {
    /// The memory available less the swap grown lately (MB): what was pushed to swap in the window
    /// is memory the Mac didn't have.
    pub fn usable_mb(&self) -> u64 {
        self.avail_mb.saturating_sub(self.swap_grown_mb)
    }

    /// The usable memory at its least within `SWAP_WINDOW` (MB: `usable_mb` less `dip_mb`), the jobs
    /// counted at what they hold now: what admission goes by.
    pub fn low_usable_mb(&self) -> u64 {
        self.usable_mb().saturating_sub(self.dip_mb)
    }

    /// The emergency brake: the kernel's pressure at warning or critical, or swap grown past what
    /// was available above the floor (`usable_mb` below it for the swap). While it's on no job
    /// starts, whatever the number says; it freezes jobs only with evidence (`acts`). Why, in
    /// words; None when it's off.
    pub fn brake(&self) -> Option<String> {
        let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
        if let Some(why) = pressure_brake(self.pressure) {
            return Some(why);
        }
        (self.swap_grown_mb > 0 && self.usable_mb() < self.floor_mb).then(|| {
            format!(
                "swap grew {} in the last {} min, past the {} available above the floor",
                gb(self.swap_grown_mb),
                SWAP_WINDOW.as_secs() / 60,
                gb(self.avail_mb.saturating_sub(self.floor_mb))
            )
        })
    }

    /// Whether the brake acts on the running jobs (freezes one at once, gives it back if the Mac
    /// isn't back: the agent's `pressure`): the kernel's pressure critical, or the brake on with
    /// the Mac below its floor by the numbers (its usable memory under it: the swap grown among
    /// them). The pressure at warning alone only holds new work: macOS sits at warning for long
    /// stretches while it compresses, and a job frozen for it, then given back each minute, would
    /// lose work the Mac had room for.
    pub fn acts(&self) -> bool {
        self.pressure >= 4 || (self.brake().is_some() && self.usable_mb() < self.floor_mb)
    }

    /// How far the Mac's usable memory is below its floor (MB); 0 at or above it.
    pub fn short_mb(&self) -> u64 {
        self.floor_mb.saturating_sub(self.usable_mb())
    }

    /// What the jobs may hold together before the Mac is below its floor (MB): what they hold and
    /// what's available, less the swap grown lately and the floor (the swap off the sum, not off
    /// what's available alone: what's available stops at nothing, the swap goes on growing); the
    /// guard gives back past it (`decide_by`). The brake acting (`acts`), a megabyte less than they
    /// hold: below the floor whatever the number says.
    pub fn room_mb(&self) -> u64 {
        let room = (self.avail_mb + self.held_mb).saturating_sub(self.swap_grown_mb + self.floor_mb);
        if self.acts() {
            room.min(self.held_mb.saturating_sub(1))
        } else {
            room
        }
    }

    /// What the jobs may hold together for a job to start (MB): `room_mb` at the window's low
    /// (`dip_mb` off: a job is granted for its run, not for the sample it was asked at), 0 while no
    /// job may start whatever it needs (`held_back`: the brake, the Mac under its floor, a
    /// give-back's cool-down). A job starts where this, less every running job's expected peak (or what it
    /// holds, the larger), fits its own expected peak: available − the running jobs' growth to
    /// come − its peak ≥ the floor (crate::coord::sched's `pack`). The floor is the only figure:
    /// the jobs' growth is reserved before a new job, and nothing past it.
    pub fn admit_mb(&self) -> u64 {
        if self.held_back().is_some() {
            return 0;
        }
        self.room_mb().saturating_sub(self.dip_mb)
    }

    /// Whether a give-back's cool-down holds new work off the Mac: one began (`cool_mb`), what's
    /// available (the swap grown off, at its least in the window: `low_usable_mb`) still short of
    /// the floor and the given-back job's peak, and `cool_until` not passed. A job given back
    /// because the Mac fell below its floor isn't followed at once by a smaller one the same fall
    /// would give back too.
    pub fn cooling(&self) -> bool {
        self.cool_mb > 0 && self.low_usable_mb() < self.cool_mb && crate::agent::jobs::now_s() < self.cool_until
    }

    /// Why the Mac is below its floor, in words: "the memory brake is on (…)", else "this Mac has
    /// 4.1 GB available (swap grew 1.0 GB), below its 6.0 GB floor".
    pub fn short_words(&self) -> String {
        let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
        match self.brake() {
            Some(b) => format!("the memory brake is on ({b})"),
            None => format!(
                "this Mac has {} available{}, below its {} floor",
                gb(self.usable_mb()),
                if self.swap_grown_mb > 0 { format!(" (swap grew {})", gb(self.swap_grown_mb)) } else { String::new() },
                gb(self.floor_mb)
            ),
        }
    }

    /// Why no job starts here whatever it needs, in words: the brake, the usable memory under the
    /// floor at its least in the window (`low_usable_mb`), or a give-back's cool-down (`cooling`);
    /// None when one may.
    pub fn held_back(&self) -> Option<String> {
        let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
        if let Some(b) = self.brake() {
            return Some(format!("the memory brake: {b}"));
        }
        if self.low_usable_mb() < self.floor_mb {
            return Some(format!(
                "{} of memory available{}{}, under the {} floor",
                gb(self.low_usable_mb()),
                if self.dip_mb > 0 {
                    format!(
                        " at its least in the last {} min ({} now)",
                        SWAP_WINDOW.as_secs() / 60,
                        gb(self.usable_mb())
                    )
                } else {
                    String::new()
                },
                if self.swap_grown_mb > 0 { format!(" (swap grew {})", gb(self.swap_grown_mb)) } else { String::new() },
                gb(self.floor_mb)
            ));
        }
        self.cooling().then(|| {
            let left = self.cool_until.saturating_sub(crate::agent::jobs::now_s());
            format!(
                "a job was given back: no new job until {} is available (the {} floor and its {} peak; {} now), or for {} min more",
                gb(self.cool_mb),
                gb(self.floor_mb),
                gb(self.cool_mb.saturating_sub(self.floor_mb)),
                gb(self.low_usable_mb()),
                left.div_ceil(60)
            )
        })
    }
}

/// What the guard does about the jobs in a Mac's slots, by what each holds now (MB; None: no job in
/// that slot, or its memory unknown).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Nothing: the jobs fit the room together (the Mac at or above its floor).
    Nothing,
    /// Slot k's job stops at its next safe point: the job beside it fits the room alone.
    Drain(usize),
    /// Slot k's job holds more than the room by itself.
    Over(usize),
}

/// The guard's decision (`Act`), by measure alone, for any number of jobs: nothing while the jobs
/// together fit `room` (what they may hold before the Mac is below its floor, `Reading::room_mb`);
/// else the largest when it alone passes it; else, it fitting alone, one other drained at a time:
/// the one ranked highest (`rank`: the agent ranks the newest job highest, then the least
/// progressed: the work lost least), not draining yet, and only while the jobs not draining (what's
/// left once those draining reach their safe points) still pass the room. A job that `yields`
/// (started beside one that waited on a worker, which then went on) is the one drained, larger or
/// not, and while it drains no other is: the job it was started beside isn't stopped for it.
pub fn decide_by(held: &[Option<u64>], room: u64, draining: &[bool], yields: &[bool], rank: &[u64]) -> Act {
    let total: u64 = held.iter().flatten().sum();
    if total <= room {
        return Act::Nothing;
    }
    let Some((big, mb)) =
        held.iter().enumerate().filter_map(|(k, m)| m.map(|m| (k, m))).max_by_key(|&(k, m)| (m, std::cmp::Reverse(k)))
    else {
        return Act::Nothing;
    };
    if mb > room {
        return Act::Over(big);
    }
    let yielding = |k: usize| yields.get(k).copied().unwrap_or(false) && held[k].is_some();
    if let Some(k) = (0..held.len()).find(|&k| yielding(k)) {
        return if draining.get(k).copied().unwrap_or(false) { Act::Nothing } else { Act::Drain(k) };
    }
    let drains = |k: usize| draining.get(k).copied().unwrap_or(false);
    // (What stays once the jobs draining stop: within the room, nothing more drains.)
    let staying: u64 = held.iter().enumerate().filter(|&(k, _)| !drains(k)).filter_map(|(_, m)| *m).sum();
    if staying <= room {
        return Act::Nothing;
    }
    match held
        .iter()
        .enumerate()
        .filter(|&(k, m)| k != big && m.is_some() && !drains(k))
        .max_by_key(|&(k, _)| (rank.get(k).copied().unwrap_or(0), std::cmp::Reverse(k)))
    {
        Some((k, _)) => Act::Drain(k),
        None => Act::Nothing,
    }
}

/// Which of the jobs to give back, by what each holds now (`jobs`: each job's slot and what it
/// holds, MB; None: its footprint unread). The one rule for both of the memory guard's give-backs:
/// the brake's frozen jobs (task #1485, crate::agent's `pressure`: those returned are stopped) and
/// the floor's drain (task #1490, crate::agent's `guard`: every sampled job passed, and a job
/// drained, `decide_by`'s choice, only when some are returned). Giving a job back frees what it
/// holds and loses its work, so it's done only when that relieves the Mac:
/// - the Mac short of its floor (`Reading::short_mb`; at critical pressure any megabyte freed
///   counts, the numbers aside);
/// - a job whose footprint can't be read returned then (failing toward the stop: what it holds may
///   be what the Mac is short);
/// - not by what its other processes took within the swap window (`Reading::others_grown_mb`, at
///   least the Mac's deficit: its floor and the swap grown less what's available, not capped at
///   the floor as `short_mb` is, so a job's own swap growth isn't explained away by a smaller
///   growth beside it; had they not grown, the Mac wouldn't be short). Skipped at critical
///   pressure: the Mac's danger stands whoever made it;
/// - the jobs holding what it's short: largest first until that's covered, those returned and the
///   rest kept (of 0.4 and 0.3 GB with 0.35 GB short, the 0.4 alone; a job holding nothing never:
///   the M1's "0.0 GB, more than the jobs here may hold above the floor (0.0 GB)" of 19 Nov). At
///   critical pressure, every job holding anything when together they don't cover it; else, not
///   covering it, none: giving them back wouldn't bring the Mac back.
///
/// Else why none is, in words: the jobs kept hold no new grant back that admission doesn't already
/// (`Reading::held_back`: the Mac under its floor, or the brake on); frozen ones go on once the
/// Mac is back or are given back once frozen the drain's grace (crate::agent's `pressure`).
pub fn worth_stopping(r: &Reading, jobs: &[(usize, Option<u64>)]) -> Result<Vec<usize>, String> {
    let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
    let critical = r.pressure >= 4;
    let need = if critical { r.short_mb().max(1) } else { r.short_mb() };
    if need == 0 {
        return Err("the Mac not short of its floor by the numbers".into());
    }
    let unread: Vec<usize> = jobs.iter().filter(|(_, m)| m.is_none()).map(|&(k, _)| k).collect();
    if !unread.is_empty() {
        return Ok(unread);
    }
    let deficit = (r.floor_mb + r.swap_grown_mb).saturating_sub(r.avail_mb);
    if !critical && r.others_grown_mb >= deficit {
        return Err(format!(
            "the Mac's other processes took {} more in the last {} min, past the {} it is short: not its jobs' doing",
            gb(r.others_grown_mb),
            SWAP_WINDOW.as_secs() / 60,
            gb(deficit)
        ));
    }
    let mut by: Vec<(usize, u64)> = jobs.iter().filter_map(|&(k, m)| m.filter(|&m| m > 0).map(|m| (k, m))).collect();
    by.sort_by_key(|&(k, m)| (std::cmp::Reverse(m), k));
    let all: u64 = by.iter().map(|&(_, m)| m).sum();
    if by.is_empty() || (!critical && all < need) {
        return Err(format!(
            "giving them back would free {} (what the jobs hold) of the {} the Mac is short: it wouldn't bring it back",
            gb(all),
            gb(need)
        ));
    }
    let mut freed = 0;
    Ok(by
        .into_iter()
        .take_while(|&(_, m)| {
            let more = freed < need;
            freed += m;
            more
        })
        .map(|(k, _)| k)
        .collect())
}

/// The target a job is on, as its costs file says (`SCENIC_COSTS`: a `started` line as each target
/// begins, a `peak_mb` line as it ends): the last begun and not ended, by its cost key
/// (crate::coord::cost_key); None when the file says none (a step that notes no costs, or between
/// targets).
pub fn current(costs: &Path) -> Option<String> {
    targets(costs).on.map(|o| o.0)
}

/// A job's targets as its costs file says (`current`): the one under way and when it began (unix
/// s), and how many ended (each a `peak_mb` line after the `started` line of its target: the
/// step's own per-target completion, the one notion of a target done for the batch's percent, its
/// time left and the flags' count); and the threads the last to begin runs on, where its `started`
/// line says (a target run on its job's threads as it began, jobrt::control::on_grant: docs/pool.md
/// §7.1, Threads controlled live), and whether it says it is live (jobrt::control::on_grant_live:
/// on its threads file's threads as they change, `threads` those it began on). And, for its end:
/// the targets its end said it failed on (`failed`, a `failed` line each: scenic-build's
/// `note_failed`), those that failed as it went on (`also`, a `failed` line saying `also`:
/// `note_also`), and those under way (`open`: begun, neither ended nor failed, nor landing beside
/// the next's work, scenic-build's `note_landing`), by cost key, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Targets {
    pub on: Option<(String, u64)>,
    pub ended: usize,
    pub threads: Option<u32>,
    pub live: bool,
    pub failed: Vec<String>,
    pub also: Vec<String>,
    /// Of `also`, the z6 tiles set aside (a `failed` line saying `aside`: a server giving no
    /// answer, not the Mac's fault).
    pub aside: Vec<String>,
    pub open: Vec<String>,
}

/// Costs file `costs`'s `Targets` (none when it can't be read). A target's `peak_mb` line ends it
/// whichever target is under way: a step that lands a target's uploads beside the next target's
/// work (scenic-build's `Landing`: terrain-hi, slope-hi, pack, bldtiles, terrain-deep) writes its
/// line after the next's `started` one, and counted only against the target under way it never
/// ended any (a batch of 13 tiles read 0 done with 9 made, 5 Nov).
pub fn targets(costs: &Path) -> Targets {
    let mut t = Targets::default();
    let Ok(s) = std::fs::read_to_string(costs) else { return t };
    let mut begun: Vec<String> = Vec::new();
    let mut landing: Vec<String> = Vec::new();
    for l in s.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else { continue };
        let Some(key) = v["unit"].as_str() else { continue };
        if v["failed"] == true {
            let into = if v["also"] == true { &mut t.also } else { &mut t.failed };
            if !into.iter().any(|f| f == key) {
                into.push(key.to_string());
            }
            if v["aside"] == true && !t.aside.iter().any(|f| f == key) {
                t.aside.push(key.to_string());
            }
        } else if v["landing"] == true {
            landing.push(key.to_string());
        } else if let Some(at) = v.get("started") {
            t.on = Some((key.to_string(), at.as_u64().unwrap_or(0)));
            begun.push(key.to_string());
            // (A drop's line, run outside its grant, says none: the last said stands.)
            if let Some(n) = v["threads"].as_u64() {
                t.threads = Some(n as u32);
                t.live = v["live"].as_bool().unwrap_or(false);
            }
        } else if v.get("peak_mb").is_some() {
            if let Some(i) = begun.iter().position(|b| b == key) {
                begun.swap_remove(i);
                t.ended += 1;
                if t.on.as_ref().is_some_and(|o| o.0 == key) {
                    t.on = None;
                }
            }
        } else if v["live"] == false {
            // (Its live part ended: the rest of its target, its landing and packing, on the threads it
            // began on, as a target not live: scenic-build's `note_live_ended`.)
            t.live = false;
        }
    }
    t.open =
        begun.into_iter().filter(|b| !landing.contains(b) && !t.failed.contains(b) && !t.also.contains(b)).collect();
    t
}

/// What a target takes at least (crate::coord's floors): the most a job held while it was under way
/// (MB); whether that job held it alone (one target: a batch's caches, filled over its earlier
/// targets, aren't the last's, so only a floor learned alone holds a target off a Mac); and the way
/// its step ran then (crate::coord::cost_version).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(from = "FloorRead")]
pub struct Floor {
    pub mb: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alone: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub v: u32,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

/// A floor as read: as written now, or a bare MB (a build before floors said more), learned in a
/// batch the way its step ran first.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum FloorRead {
    Mb(u64),
    Full {
        mb: u64,
        #[serde(default)]
        alone: bool,
        #[serde(default)]
        v: u32,
    },
}

impl From<FloorRead> for Floor {
    fn from(r: FloorRead) -> Floor {
        match r {
            FloorRead::Mb(mb) => Floor { mb, alone: false, v: 0 },
            FloorRead::Full { mb, alone, v } => Floor { mb, alone, v },
        }
    }
}

/// The step of a cost key (crate::coord::CostKey): a z6 tile's is its target alone.
pub fn step_of_key(key: &str) -> &str {
    crate::coord::CostKey::parse(key).step
}

/// A running job as the guard watches it.
#[derive(Clone, Debug, Default)]
pub struct Watch {
    pub pgid: i32,
    /// Its costs file (`SCENIC_COSTS`) and where it notes its targets done (`SCENIC_DONE`).
    pub costs: PathBuf,
    pub done: PathBuf,
    pub step: String,
    pub targets: Vec<String>,
    /// The cost key of a job of no targets of its own (the OSM pass: `osm-pass <date>`), else None.
    pub own_key: Option<String>,
    /// The most it held while each target was under way (MB, by cost key), and what it holds now.
    pub seen: BTreeMap<String, u64>,
    pub held: Option<u64>,
    /// Whether the guard froze it (the brake on with it past the jobs' room alone: the agent's loop
    /// stops it).
    pub frozen: bool,
    /// Where its accessors keep the bytes they've added to the caches (store::cachefile's
    /// `WRITTEN_ENV`), and its scratch folder (its top looked at every `DISK_EVERY`).
    pub written: PathBuf,
    pub scratch: Option<PathBuf>,
    /// The folder its processes count their NAS traffic in (store::nasio::ENV), for the live store.
    pub nas_counts: PathBuf,
    /// The disk it takes now, by those counts (bytes): what its accessors wrote, and the files at
    /// the top of its scratch folder as last looked at.
    pub disk_now: u64,
    /// The most it took on the disk while each target was under way (bytes, by cost key): its
    /// scratch folder's top and what its accessors wrote since that target began.
    pub disk_seen: BTreeMap<String, u64>,
    /// The disk's free space as it began (bytes; None: unknown), and whether it has run alone so far.
    pub free_start: Option<u64>,
    pub alone: bool,
    /// The disk guard froze it (the Mac short of room, it growing fastest: the agent's loop makes
    /// room, then lets it go on or gives it back).
    pub disk_frozen: bool,
    /// The most it took on the disk over its whole run, by its counts (bytes): a batch's, for the
    /// next jobs of its step (crate::coord's `job_disks`).
    pub disk_peak: u64,
    /// The most the disk's free space fell while it ran alone (bytes): a weaker signal, logged
    /// beside its counts, never a floor.
    pub disk_fell: u64,
    /// Its disk counts over the last `DISK_EVERY` (when, bytes), for how fast it grows.
    pub disk_hist: std::collections::VecDeque<(std::time::Instant, u64)>,
    /// The target under way as its disk was last counted, and what its accessors had written and the
    /// disk had free as it began.
    pub disk_key: Option<(String, u64, Option<u64>)>,
    /// The top of its scratch folder as last looked at (bytes), and when.
    pub scratch_top: u64,
    pub looked: Option<std::time::Instant>,
    /// When it last used a core-minute more (`BUSY_CPU`), its CPU time (ns) and the time it had
    /// been stopped (ns, `stopped_ns`) then (the first sample, or a sum that fell as a process
    /// ended, starts it again): how long it has been idle,
    /// for an update's wait (crate::agent's `update_due`), whatever its progress lines say.
    pub cpu_mark: Option<(std::time::Instant, u64, u64)>,
    /// Its CPU time (ns) as sampled: each sample's rise over the last summed, so it never falls
    /// (its processes' sum falls as one ends, its time taken with it: the time it took since the
    /// sample before is missed). What its threads used, for its live thread control (crate::agent::
    /// threads), and the cores it keeps busy as its lead counts it (crate::agent::jobs::Live::cpu_ms).
    pub cpu_ns: Option<u64>,
    /// Its processes' summed CPU time at the last sample (ns): what the next one's rise is from.
    pub cpu_sum: Option<u64>,
    /// Whether the agent paused it (SIGSTOP for its conditions: `Sampler::set_paused`).
    pub paused: bool,
    /// The time it has been stopped (ns): frozen by either guard or paused, counted whole to the
    /// moment it goes on (`mark_stopped`), the stop under way not yet in it (`stopped_ns` adds it).
    /// What a reading of its CPU over its wall time leaves out, as the records' `paused_ms` does
    /// (buildstore::costin::stopped_ms): a stopped minute is no idle one.
    pub stopped_total: u64,
    pub stopped_since: Option<std::time::Instant>,
}

/// The CPU time (ns) a job uses for its sampler to call it busy again: a core-minute.
pub const BUSY_CPU: u64 = 60_000_000_000;

/// The allocated bytes of the files at the top of folder `dir` (not its subfolders': no walk of its
/// tree; Planetiler's and osmium's outputs, the largest a job makes, are there).
pub fn top_bytes(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                m.blocks() * 512
            }
            #[cfg(not(unix))]
            m.len()
        })
        .sum()
}

/// The disk each target of a job took, as its costs file notes it (`disk_mb` on a target's end:
/// what its accessors wrote meanwhile), by cost key (MB).
pub fn noted_disks(costs: &Path) -> Vec<(String, u64)> {
    let Ok(s) = std::fs::read_to_string(costs) else { return Vec::new() };
    s.lines()
        .filter_map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).ok()?;
            Some((v["unit"].as_str()?.to_string(), v["disk_mb"].as_u64()?))
        })
        .collect()
}

impl Watch {
    /// Its stops brought up to date, after its `frozen`, `disk_frozen` or `paused` changed: a stop
    /// begun is timed, one ended counted. The one place stopped time is kept, whoever stopped it.
    fn mark_stopped(&mut self) {
        let stopped = self.frozen || self.disk_frozen || self.paused;
        match (stopped, self.stopped_since) {
            (true, None) => self.stopped_since = Some(std::time::Instant::now()),
            (false, Some(t)) => {
                self.stopped_total += t.elapsed().as_nanos() as u64;
                self.stopped_since = None;
            }
            _ => {}
        }
    }

    /// The time it has been stopped (ns), the stop under way included.
    pub fn stopped_ns(&self) -> u64 {
        self.stopped_total + self.stopped_since.map_or(0, |t| t.elapsed().as_nanos() as u64)
    }

    /// Its processes' summed CPU time `sum` (ns) sampled: `cpu_ns` rises by what it rose since the
    /// last sample, never falls (a process ending takes its time out of the sum).
    pub fn note_cpu(&mut self, sum: u64) {
        let rise = self.cpu_sum.map_or(sum, |was| sum.saturating_sub(was));
        self.cpu_ns = Some(self.cpu_ns.unwrap_or(0) + rise);
        self.cpu_sum = Some(sum);
    }

    /// The cost key of the target it's on: the last its costs file says began and hasn't ended;
    /// else the first of its targets it hasn't noted done; else its own (`own_key`).
    pub fn current(&self) -> Option<String> {
        if let Some(k) = current(&self.costs) {
            return Some(k);
        }
        if !self.targets.is_empty() {
            let done = jobrt::control::read_done(&self.done, &self.step);
            return self.targets.iter().find(|t| !done.contains(*t)).map(|t| crate::coord::cost_key(&self.step, t));
        }
        self.own_key.clone()
    }

    /// The floors its run teaches (cost key → floor), from what it held while each target was under
    /// way, but for the targets its run measured itself (`measured`: a measure takes a floor's place).
    pub fn floors(&self, the_plan: &dyn crate::agent::seam::Plan, measured: &[String]) -> Vec<(String, Floor)> {
        let alone = self.targets.len() <= 1;
        let v = the_plan.cost_version(&self.step);
        self.seen
            .iter()
            .filter(|(k, mb)| !measured.contains(k) && **mb > 0)
            .map(|(k, mb)| (k.clone(), Floor { mb: *mb, alone, v }))
            .collect()
    }

    /// The disk floors its run teaches (cost key → MB): the most it was seen to take while each
    /// target was under way (`disk_seen`), or what its costs file notes its accessors wrote for it,
    /// the larger.
    pub fn disk_floors(&self) -> Vec<(String, u64)> {
        let mut d: BTreeMap<String, u64> = self.disk_seen.iter().map(|(k, b)| (k.clone(), b >> 20)).collect();
        for (k, mb) in noted_disks(&self.costs) {
            let e = d.entry(k).or_insert(0);
            *e = (*e).max(mb);
        }
        // (A target that took nothing keeps its 0: its own measure, not its step's prior.)
        d.into_iter().collect()
    }

    /// The most it took on the disk over its run (MB).
    pub fn job_disk_mb(&self) -> u64 {
        self.disk_peak >> 20
    }

    /// How fast it grows on the disk: its count now less its count `DISK_EVERY` ago (or at the first
    /// count within that).
    pub fn disk_growth(&self) -> u64 {
        match (self.disk_hist.front(), self.disk_hist.back()) {
            (Some((_, a)), Some((_, b))) => b.saturating_sub(*a),
            _ => 0,
        }
    }
}

/// What the sampler's thread and the agent's loop share.
#[derive(Default)]
struct Inner {
    watches: Vec<Option<Watch>>,
    /// The floor and the Mac's memory (MB; 0 unknown: the guard then guards nothing), as the
    /// agent's loop last set them.
    floor_mb: u64,
    total_mb: u64,
    /// As a test sets them: what each slot's job holds (MB), and whether the Mac is in trouble (the
    /// kernel's pressure at warning, else normal).
    held_set: Option<Vec<Option<u64>>>,
    trouble_set: Option<bool>,
    /// As a test sets them: the memory available and the swap in use (MB); or what a test's Mac has
    /// available with no job running, less what its jobs hold (the agent's `test_idle_mb`). Either
    /// available set, the swap is `swap_set`'s alone (none unset), never this Mac's.
    avail_set: Option<u64>,
    swap_set: Option<u64>,
    idle_set: Option<u64>,
    /// As a test sets it: when each slot's job was last busy (`Watch::cpu_mark`).
    busy_set: Option<Vec<Option<std::time::Instant>>>,
    /// As a test sets it: the time the next sample of the Mac's memory is taken at (a series
    /// replayed at its own pace).
    at_set: Option<std::time::Instant>,
    /// What the thread did last (unix seconds, in words), for the agent's loop to say.
    froze: Vec<(u64, String)>,
    /// The swap in use (MB) as each sample read it over the last `SWAP_WINDOW`; and the latest
    /// sample's `Reading` (None: the Mac's memory unknown).
    swap: std::collections::VecDeque<(std::time::Instant, u64)>,
    /// What's available and what the jobs hold, together, and what the Mac's other processes held
    /// (MB: the memory in use and the swap, less the jobs'), as each sample read them over the last
    /// `MEAN_OVER`; and their means over it at each sample, over the last `SWAP_WINDOW`
    /// (`Reading::dip_mb`, `others_grown_mb`).
    recent: std::collections::VecDeque<(std::time::Instant, u64, u64)>,
    means: std::collections::VecDeque<(std::time::Instant, u64, u64)>,
    reading: Option<Reading>,
    /// A give-back's cool-down as the agent's loop last set it (`Reading::cool_mb`, `cool_until`).
    cool: (u64, u64),
    /// Where each sample is written (`Live`: the agent's folder's `memory.json`), for the status to
    /// show the latest whatever the agent's loop waits on.
    file: Option<PathBuf>,
    /// The disk guard: whether it freezes a job when the Mac runs short (the agent's switch), the
    /// free space short of which it does (the owner's room target, room::Target: `floor`), and the
    /// folder whose disk it watches.
    disk_on: bool,
    floor: u64,
    disk_at: Option<PathBuf>,
    /// As a test sets them: the disk's free space, and what each slot's job's disk counts (bytes).
    free_set: Option<u64>,
    disk_set: Option<Vec<Option<u64>>>,
    /// The disk's free space as last read (bytes).
    free: Option<u64>,
}

/// The guard's latest sample, written each time by its thread (`LIVE` in the agent's folder): when
/// (unix seconds), whether it guards (the Mac's memory known), the Mac's memory against its floor
/// (`Reading`), what each slot's job holds (MB) and whether the thread froze it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Live {
    pub at: u64,
    pub on: bool,
    pub reading: Option<Reading>,
    pub held_mb: Vec<Option<u64>>,
    pub frozen: Vec<bool>,
}

/// How far below the owner's room target the disk guard freezes (its hysteresis): a thirtieth of
/// it, 1 GB of a 30 GB target. A job starts with the target free past its own room, so at the
/// target it may be one just let in: frozen there, it would be given back before it ran. The thaw
/// is at the target, so a frozen job doesn't flap; a thirtieth is small beside the room kept.
pub fn disk_slack(floor: u64) -> u64 {
    floor / 30
}

/// The free space short of which the disk guard freezes a job, for the owner's room target
/// `floor`: the target less its slack (`disk_slack`). No target (0): only a full disk (no byte
/// free), no other floor.
pub fn disk_short_of(floor: u64) -> u64 {
    floor.saturating_sub(disk_slack(floor)).max(1)
}

/// The guard's latest sample's file, in the agent's folder.
pub const LIVE: &str = "memory.json";

/// The guard's latest sample in the agent's folder `home`, when there's one.
pub fn live(home: &Path) -> Option<Live> {
    std::fs::read(home.join(LIVE)).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

/// The guard's sampler: a thread sampling the watched jobs every `EVERY` (`spawn`; a test calls
/// `tick` itself), freezing one past the jobs' room alone while the brake is on.
#[derive(Clone, Default)]
pub struct Sampler {
    inner: Arc<Mutex<Inner>>,
}

impl Sampler {
    pub fn new(slots: usize) -> Sampler {
        Sampler { inner: Arc::new(Mutex::new(Inner { watches: vec![None; slots], ..Default::default() })) }
    }

    /// Writes each sample to `file` (the agent's folder's `LIVE`).
    pub fn write_to(&self, file: PathBuf) {
        if let Ok(mut g) = self.inner.lock() {
            g.file = Some(file);
        }
    }

    /// Starts its thread (once a process: the agent's).
    pub fn spawn(&self) {
        let me = self.clone();
        std::thread::Builder::new()
            .name("memory-guard".into())
            .spawn(move || loop {
                me.tick();
                std::thread::sleep(EVERY);
            })
            .ok();
    }

    /// Watches slot `k`'s job, from its start.
    pub fn watch(&self, k: usize, mut w: Watch) {
        if let Ok(mut g) = self.inner.lock() {
            // (Alone so far when no other job runs; the disk's free space as it begins.)
            w.alone = g.watches.iter().enumerate().all(|(j, o)| j == k || o.is_none());
            w.free_start = g
                .free_set
                .or_else(|| g.disk_at.as_ref().and_then(|d| crate::agent::room::disk_free(d).ok()))
                .or(w.free_start);
            // (A slot past those watched so far, a member's packed jobs: watched from now.)
            if g.watches.len() <= k {
                g.watches.resize(k + 1, None);
            }
            g.watches[k] = Some(w);
        }
    }

    /// Stops watching slot `k`'s job (it ended): what it saw.
    pub fn unwatch(&self, k: usize) -> Option<Watch> {
        self.inner.lock().ok()?.watches.get_mut(k)?.take()
    }

    /// The disk guard: on or off (the agent's switch), the free space short of which it freezes the
    /// job growing fastest (bytes: the owner's room target, 0 none), and the folder on the disk it
    /// watches (the agent's).
    pub fn set_disk(&self, on: bool, floor: u64, at: &Path) {
        if let Ok(mut g) = self.inner.lock() {
            (g.disk_on, g.floor, g.disk_at) = (on, floor, Some(at.to_path_buf()));
        }
    }

    /// A test's disk: its free space, and what each slot's job's disk counts (bytes).
    pub fn set_test_disk(&self, free: Option<u64>, counts: Option<Vec<Option<u64>>>) {
        if let Ok(mut g) = self.inner.lock() {
            (g.free_set, g.disk_set) = (free, counts);
        }
    }

    /// The disk's free space as the last sample read it (bytes).
    pub fn free(&self) -> Option<u64> {
        self.inner.lock().ok()?.free
    }

    /// Whether the disk guard froze slot `k`'s job.
    pub fn disk_frozen(&self, k: usize) -> bool {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.watches.get(k).and_then(|w| w.as_ref().map(|w| w.disk_frozen)))
            .unwrap_or(false)
    }

    /// What slot `k`'s job takes on the disk now, by its counts (bytes).
    pub fn disk_now(&self, k: usize) -> Option<u64> {
        self.inner.lock().ok()?.watches.get(k)?.as_ref().map(|w| w.disk_now)
    }

    /// Lets slot `k`'s job go on, if the disk guard froze it (room made, or the guard off); true when
    /// it did.
    pub fn thaw_disk(&self, k: usize) -> bool {
        let Ok(mut g) = self.inner.lock() else { return false };
        let real = g.held_set.is_none() && g.disk_set.is_none();
        let Some(w) = g.watches.get_mut(k).and_then(Option::as_mut).filter(|w| w.disk_frozen) else { return false };
        w.disk_frozen = false;
        w.mark_stopped();
        w.disk_hist.clear();
        // (Still frozen for its memory: it stays so.)
        if w.frozen || !real {
            return true;
        }
        jobrt::sys::signal_group(w.pgid, jobrt::sys::Signal::Cont)
    }

    /// This Mac's floor (crate::agent::memfloor) and memory (MB; 0: unknown, the guard guards
    /// nothing), as the agent's loop read them.
    pub fn set(&self, floor_mb: u64, total_mb: u64) {
        if let Ok(mut g) = self.inner.lock() {
            (g.floor_mb, g.total_mb) = (floor_mb, total_mb);
        }
    }

    /// A give-back's cool-down (`Reading::cool_mb`, `cool_until`; (0, 0) none), as the agent's loop
    /// keeps it, for each sample's reading.
    pub fn set_cool(&self, cool_mb: u64, until: u64) {
        if let Ok(mut g) = self.inner.lock() {
            g.cool = (cool_mb, until);
        }
    }

    /// A test's figures: what each slot's job holds (MB), and whether the Mac is in trouble (the
    /// kernel's pressure at warning; not: normal).
    pub fn set_test(&self, held: Option<Vec<Option<u64>>>, trouble: Option<bool>) {
        if let Ok(mut g) = self.inner.lock() {
            (g.held_set, g.trouble_set) = (held, trouble);
        }
    }

    /// A test's memory: what's available and the swap in use (MB).
    pub fn set_test_mem(&self, avail_mb: Option<u64>, swap_mb: Option<u64>) {
        if let Ok(mut g) = self.inner.lock() {
            (g.avail_set, g.swap_set) = (avail_mb, swap_mb);
        }
    }

    /// A test's clock: the time the next sample of the Mac's memory is taken at (None: now).
    pub fn set_test_at(&self, at: Option<std::time::Instant>) {
        if let Ok(mut g) = self.inner.lock() {
            g.at_set = at;
        }
    }

    /// A test's Mac: what it has available with no job running (MB), less what its jobs hold.
    pub fn set_test_idle(&self, idle_mb: Option<u64>) {
        if let Ok(mut g) = self.inner.lock() {
            g.idle_set = idle_mb;
        }
    }

    /// The Mac's memory against its floor, as the last sample read it (None: its memory unknown,
    /// or not sampled yet).
    pub fn reading(&self) -> Option<Reading> {
        self.inner.lock().ok()?.reading
    }

    /// How long slot `k`'s job has used under a core-minute of CPU (`Watch::cpu_mark`), the time it
    /// was stopped in it left out (`Watch::stopped_ns`): a frozen or paused job is not idle, and
    /// one let go on is idle only for the time it ran. None: not sampled yet, or unreadable.
    pub fn idle_for(&self, k: usize) -> Option<std::time::Duration> {
        let g = self.inner.lock().ok()?;
        if let Some(v) = &g.busy_set {
            return v.get(k).copied().flatten().map(|t| t.elapsed());
        }
        let w = g.watches.get(k)?.as_ref()?;
        let (at, _, stopped) = w.cpu_mark?;
        Some(at.elapsed().saturating_sub(std::time::Duration::from_nanos(w.stopped_ns().saturating_sub(stopped))))
    }

    /// The time slot `k`'s job has been stopped (ns, `Watch::stopped_ns`); None: not watched.
    pub fn stopped_ns(&self, k: usize) -> Option<u64> {
        Some(self.inner.lock().ok()?.watches.get(k)?.as_ref()?.stopped_ns())
    }

    /// Slot `k`'s job paused or let go on by the agent (`Running::pause`, `resume`): its stops timed
    /// with the guards' (`Watch::mark_stopped`).
    pub fn set_paused(&self, k: usize, paused: bool) {
        let Ok(mut g) = self.inner.lock() else { return };
        if let Some(w) = g.watches.get_mut(k).and_then(Option::as_mut).filter(|w| w.paused != paused) {
            w.paused = paused;
            w.mark_stopped();
        }
    }

    /// As a test sets it: slot `k`'s job stopped for `d` more.
    pub fn add_test_stopped(&self, k: usize, d: std::time::Duration) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(w) = g.watches.get_mut(k).and_then(Option::as_mut) {
                w.stopped_total += d.as_nanos() as u64;
            }
        }
    }

    /// Slot `k`'s job's CPU time as last sampled (ns, `Watch::cpu_ns`); None: not sampled yet, or
    /// unreadable.
    pub fn cpu_ns(&self, k: usize) -> Option<u64> {
        self.inner.lock().ok()?.watches.get(k)?.as_ref()?.cpu_ns
    }

    /// As a test sets it: when each slot's job was last busy.
    pub fn set_test_busy(&self, busy: Option<Vec<Option<std::time::Instant>>>) {
        if let Ok(mut g) = self.inner.lock() {
            g.busy_set = busy;
        }
    }

    /// The jobs watched now: each one's slot, process group and the folder its NAS counts are in
    /// (the live store's, crate::agent::live).
    pub fn jobs(&self) -> Vec<(usize, i32, PathBuf)> {
        let Ok(g) = self.inner.lock() else { return Vec::new() };
        g.watches
            .iter()
            .enumerate()
            .filter_map(|(k, w)| w.as_ref().map(|w| (k, w.pgid, w.nas_counts.clone())))
            .collect()
    }

    /// What slot `k`'s job holds now (MB), as last sampled.
    pub fn held(&self, k: usize) -> Option<u64> {
        self.inner.lock().ok()?.watches.get(k)?.as_ref()?.held
    }

    /// Whether the thread froze slot `k`'s job.
    pub fn frozen(&self, k: usize) -> bool {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.watches.get(k).and_then(|w| w.as_ref().map(|w| w.frozen)))
            .unwrap_or(false)
    }

    /// Freezes slot `k`'s job (SIGSTOP to its group; a test's figures: marked alone), as the thread
    /// freezes one past the room alone: the agent's loop, the brake on with the jobs
    /// together past the room. True when it froze it now.
    pub fn freeze(&self, k: usize) -> bool {
        let Ok(mut g) = self.inner.lock() else { return false };
        let real = g.held_set.is_none();
        let Some(w) = g.watches.get_mut(k).and_then(Option::as_mut).filter(|w| !w.frozen) else { return false };
        if real {
            jobrt::sys::signal_group(w.pgid, jobrt::sys::Signal::Stop);
        }
        w.frozen = true;
        w.mark_stopped();
        true
    }

    /// Holds slot `k`'s job frozen as a guard of the agent before this one left it (task #1137:
    /// crate::agent's `adopt_jobs`), for its memory, the disk, or both: marked so, and SIGSTOP to
    /// its group again (its record may say so of a group someone let go on since). Each guard lets
    /// it go on under its own rule (`thaw`, `thaw_disk`), as it does a job it froze itself.
    pub fn hold_frozen(&self, k: usize, memory: bool, disk: bool) {
        let Ok(mut g) = self.inner.lock() else { return };
        let real = g.held_set.is_none() && g.disk_set.is_none();
        let Some(w) = g.watches.get_mut(k).and_then(Option::as_mut) else { return };
        w.frozen |= memory;
        w.disk_frozen |= disk;
        w.mark_stopped();
        if real && (w.frozen || w.disk_frozen) {
            jobrt::sys::signal_group(w.pgid, jobrt::sys::Signal::Stop);
        }
    }

    /// While slot `k`'s job is frozen (for its memory or the disk), SIGSTOP to its group again (the
    /// agent's loop, each round): what of it a SIGSTOP missed is stopped (jobs::Running::keep_paused).
    pub fn keep_frozen(&self, k: usize) {
        let Ok(g) = self.inner.lock() else { return };
        let Some(w) = g.watches.get(k).and_then(Option::as_ref) else { return };
        if (w.frozen && g.held_set.is_none()) || (w.disk_frozen && g.held_set.is_none() && g.disk_set.is_none()) {
            jobrt::sys::signal_group(w.pgid, jobrt::sys::Signal::Stop);
        }
    }

    /// Lets slot `k`'s job go on, if the thread froze it (the guard turned off since).
    pub fn thaw(&self, k: usize) -> bool {
        let Ok(mut g) = self.inner.lock() else { return false };
        let Some(w) = g.watches.get_mut(k).and_then(Option::as_mut).filter(|w| w.frozen) else { return false };
        w.frozen = false;
        w.mark_stopped();
        // (Still frozen for the disk: it stays so.)
        if w.disk_frozen {
            return true;
        }
        jobrt::sys::signal_group(w.pgid, jobrt::sys::Signal::Cont)
    }

    /// Whether the brake acts now (`Reading::acts`), as the last sample read it.
    pub fn acting(&self) -> bool {
        self.inner.lock().ok().and_then(|g| g.reading).is_some_and(|r| r.acts())
    }

    /// Whether the Mac is in trouble now: the memory brake on (`Reading::brake`), as the last sample
    /// read it (a test's figure, as it set it: its pressure at warning, a test Mac's reading's).
    pub fn in_trouble(&self) -> bool {
        let Ok(g) = self.inner.lock() else { return false };
        match g.trouble_set {
            Some(t) => t,
            None => g.reading.is_some_and(|r| r.brake().is_some()),
        }
    }

    /// The Mac's memory now against its floor, the jobs holding `held_mb` together (`Reading`): the
    /// memory available (what compressing frees among it; the jobs holding `anon_mb` of it resident
    /// and not compressed, jobrt::sys::anon_of_group), the swap's samples kept over `SWAP_WINDOW`
    /// for the swap grown. None (and nothing kept) while its memory or the available can't be read.
    fn read_memory(g: &mut Inner, held_mb: u64, anon_mb: u64) -> Option<Reading> {
        if g.total_mb == 0 {
            return None;
        }
        let set = g.avail_set.or(g.idle_set.map(|i| i.saturating_sub(held_mb)));
        // (A test's Mac, its memory available set: its swap the test's too, none unless set, as the
        // agent's own reading of it counts none (crate::agent's `mem_reading`). This Mac's swap
        // growing meanwhile, on a loaded Mac, had put the brake on for a test's figures, #1110.)
        let (avail_mb, compress_mb, swap) = match set {
            Some(mb) => (mb, 0, g.swap_set),
            None => {
                let a = jobrt::sys::memory_available(anon_mb << 20)?;
                (a.total() >> 20, a.compressible >> 20, g.swap_set.or_else(|| jobrt::sys::swap_used().map(|b| b >> 20)))
            }
        };
        let now = g.at_set.unwrap_or_else(std::time::Instant::now);
        if let Some(n) = swap {
            g.swap.push_back((now, n));
        }
        while g.swap.front().is_some_and(|(t, _)| now.duration_since(*t) > SWAP_WINDOW) {
            g.swap.pop_front();
        }
        let low = g.swap.iter().map(|(_, n)| *n).min();
        // (What's available and what the jobs hold, and the other processes' share, averaged over
        // `MEAN_OVER`; those means kept over the window for their least. The sample itself bounds
        // both from above: a fall shows at once, only a rise is averaged in.)
        let (raw_mb, raw_both) = (avail_mb, avail_mb + held_mb);
        let others = (g.total_mb + swap.unwrap_or(0)).saturating_sub(raw_both);
        g.recent.push_back((now, raw_both, others));
        while g.recent.front().is_some_and(|(t, _, _)| now.duration_since(*t) > MEAN_OVER) {
            g.recent.pop_front();
        }
        let n = g.recent.len() as u64;
        let (both, others) = g.recent.iter().fold((0, 0), |(b, o), &(_, x, y)| (b + x, o + y));
        let (both, others) = (both / n, others / n);
        g.means.push_back((now, both, others));
        while g.means.front().is_some_and(|(t, _, _)| now.duration_since(*t) > SWAP_WINDOW) {
            g.means.pop_front();
        }
        let both_low = g.means.iter().map(|m| m.1).min().unwrap_or(both).min(raw_both);
        let others_low = g.means.iter().map(|m| m.2).min().unwrap_or(others);
        let pressure = match g.trouble_set {
            Some(true) => 2,
            Some(false) => 1,
            None => jobrt::sys::memory_pressure().unwrap_or(0),
        };
        // (Never more than the sample has: a footprint unread, or a job's memory not yet back a
        // sample after its end, takes from what the jobs hold what what's available hasn't got.)
        let avail_mb = both.saturating_sub(held_mb).min(raw_mb);
        Some(Reading {
            avail_mb,
            held_mb,
            compress_mb: compress_mb.min(avail_mb),
            floor_mb: g.floor_mb,
            swap_grown_mb: match (swap, low) {
                (Some(n), Some(l)) => n.saturating_sub(l),
                _ => 0,
            },
            dip_mb: (avail_mb + held_mb).saturating_sub(both_low),
            // (What they hold as this reading has it, the sample's when that's more, over the least
            // of their means: a trough is theirs, as the shortfall it makes is read.)
            others_grown_mb: (g.total_mb + swap.unwrap_or(0))
                .saturating_sub(avail_mb + held_mb)
                .saturating_sub(others_low),
            pressure,
            cool_mb: g.cool.0,
            cool_until: g.cool.1,
        })
    }

    /// What the thread did since the last call, for the agent's loop to note.
    pub fn take_froze(&self) -> Vec<(u64, String)> {
        self.inner.lock().map(|mut g| std::mem::take(&mut g.froze)).unwrap_or_default()
    }

    /// One sample: each watched job's memory, kept against its target under way, and the Mac's
    /// against its floor (`reading`); a job past the jobs' room alone (`Reading::room_mb`), while
    /// the brake is on, frozen at once (the agent's loop stops it).
    pub fn tick(&self) {
        let watches: Vec<(usize, i32)> = match self.inner.lock() {
            Ok(g) => g.watches.iter().enumerate().filter_map(|(k, w)| w.as_ref().map(|w| (k, w.pgid))).collect(),
            Err(_) => return,
        };
        let set = self.inner.lock().ok().and_then(|g| g.held_set.clone());
        // (Read outside the lock: the footprints and the files take time.)
        let mut got: Vec<(usize, i32, Option<u64>, Option<String>)> = Vec::new();
        // (Each job's memory resident and not compressed: a test's, what it holds.)
        let mut anon: Vec<(usize, i32, u64)> = Vec::new();
        let mut cpu: Vec<(usize, i32, Option<u64>)> = Vec::new();
        for (k, pgid) in watches {
            let held = match &set {
                Some(v) => v.get(k).copied().flatten(),
                None => jobrt::sys::footprint_of_group(pgid).map(|b| b >> 20),
            };
            let key =
                self.inner.lock().ok().and_then(|g| g.watches.get(k).and_then(|w| w.clone())).and_then(|w| w.current());
            let a = match &set {
                Some(_) => held,
                None => jobrt::sys::anon_of_group(pgid).map(|b| b >> 20),
            };
            anon.push((k, pgid, a.unwrap_or(0)));
            got.push((k, pgid, held, key));
            cpu.push((k, pgid, jobrt::sys::cpu_of_group(pgid)));
        }
        let live: Option<(PathBuf, Live)>;
        let over: Vec<usize> = {
            let Ok(mut g) = self.inner.lock() else { return };
            for (k, pgid, held, key) in &got {
                // (Only the job read: another started in its slot meanwhile takes none of it.)
                let Some(w) = g.watches.get_mut(*k).and_then(Option::as_mut).filter(|w| w.pgid == *pgid) else {
                    continue;
                };
                w.held = *held;
                if let (Some(mb), Some(key)) = (held, key) {
                    let e = w.seen.entry(key.clone()).or_insert(0);
                    *e = (*e).max(*mb);
                }
            }
            let now = std::time::Instant::now();
            for (k, pgid, ns) in &cpu {
                let Some(w) = g.watches.get_mut(*k).and_then(Option::as_mut).filter(|w| w.pgid == *pgid) else {
                    continue;
                };
                if let Some(ns) = *ns {
                    w.note_cpu(ns);
                    match w.cpu_mark {
                        Some((_, m, _)) if ns >= m && ns - m < BUSY_CPU => {}
                        _ => w.cpu_mark = Some((now, ns, w.stopped_ns())),
                    }
                }
            }
            let held_mb: u64 = g.watches.iter().flatten().filter_map(|w| w.held).sum();
            let anon_mb: u64 = anon
                .iter()
                .filter(|(k, pgid, _)| g.watches.get(*k).and_then(Option::as_ref).is_some_and(|w| w.pgid == *pgid))
                .map(|(_, _, mb)| mb)
                .sum();
            let reading = Self::read_memory(&mut g, held_mb, anon_mb);
            g.reading = reading;
            // (Written once the lock is let go: the agent's loop doesn't wait on the write.)
            live = g.file.clone().map(|f| {
                (
                    f,
                    Live {
                        at: crate::agent::jobs::now_s(),
                        on: reading.is_some(),
                        reading,
                        held_mb: g.watches.iter().map(|w| w.as_ref().and_then(|w| w.held)).collect(),
                        frozen: g.watches.iter().map(|w| w.as_ref().is_some_and(|w| w.frozen)).collect(),
                    },
                )
            });
            match reading {
                Some(r) => {
                    let room = r.room_mb();
                    g.watches
                        .iter()
                        .enumerate()
                        .filter_map(|(k, w)| {
                            w.as_ref().filter(|w| !w.frozen && w.held.is_some_and(|m| m > room)).map(|_| k)
                        })
                        .collect()
                }
                None => Vec::new(),
            }
        };
        if let Some((f, l)) = live {
            if let Ok(b) = serde_json::to_vec(&l) {
                store::whole::write(&f, &b).ok();
            }
        }
        self.tick_disk();
        for k in over {
            if !self.acting() {
                continue;
            }
            let Ok(mut g) = self.inner.lock() else { return };
            let (reading, real) = (g.reading.unwrap_or_default(), g.held_set.is_none());
            let Some(w) = g.watches.get_mut(k).and_then(Option::as_mut) else { continue };
            if real {
                jobrt::sys::signal_group(w.pgid, jobrt::sys::Signal::Stop);
            }
            w.frozen = true;
            w.mark_stopped();
            let what = format!(
                "froze slot {k}'s job: it held {:.1} GB with {:.1} GB available against this Mac's {:.1} GB floor, the memory brake on ({})",
                w.held.unwrap_or(0) as f64 / 1024.0,
                reading.avail_mb as f64 / 1024.0,
                reading.floor_mb as f64 / 1024.0,
                reading.brake().unwrap_or_default()
            );
            eprintln!("agent: memory guard {what}");
            g.froze.push((crate::agent::jobs::now_s(), what));
        }
    }
}

impl Sampler {
    /// The disk's part of a sample (docs/pool.md §7.7): each job's disk counted (what its accessors
    /// wrote, `WRITTEN_ENV`'s file; the top of its scratch folder, every `DISK_EVERY`), kept against
    /// its target under way (the disk's fall while it runs alone kept apart, logged, not a floor); and, the disk guard on and the
    /// disk's free space short of the owner's room target, the job growing fastest frozen at once (the agent's
    /// loop makes room from what no job holds, then lets it go on, or gives it back).
    pub fn tick_disk(&self) {
        let (at, free_set, set) = match self.inner.lock() {
            Ok(g) => (g.disk_at.clone(), g.free_set, g.disk_set.clone()),
            Err(_) => return,
        };
        let free = free_set.or_else(|| at.as_ref().and_then(|d| crate::agent::room::disk_free(d).ok()));
        let now = std::time::Instant::now();
        // (Read outside the lock: the files take time.)
        let jobs: Vec<(usize, i32, PathBuf, Option<PathBuf>, bool)> = match self.inner.lock() {
            Ok(g) => g
                .watches
                .iter()
                .enumerate()
                .filter_map(|(k, w)| {
                    w.as_ref().map(|w| {
                        (
                            k,
                            w.pgid,
                            w.written.clone(),
                            w.scratch.clone(),
                            w.looked.is_none_or(|t| now.duration_since(t) >= DISK_EVERY),
                        )
                    })
                })
                .collect(),
            Err(_) => return,
        };
        let mut got: Vec<(usize, i32, u64, Option<u64>, Option<String>)> = Vec::new();
        for (k, pgid, written, scratch, look) in jobs {
            let w = match &set {
                Some(v) => v.get(k).copied().flatten().unwrap_or(0),
                None => store::cachefile::read_written(&written),
            };
            let top = if set.is_some() { Some(0) } else { scratch.filter(|_| look).map(|d| top_bytes(&d)) };
            let key =
                self.inner.lock().ok().and_then(|g| g.watches.get(k).and_then(|w| w.clone())).and_then(|w| w.current());
            got.push((k, pgid, w, top, key));
        }
        let Ok(mut g) = self.inner.lock() else { return };
        g.free = free;
        let n = g.watches.iter().filter(|w| w.is_some()).count();
        for (k, pgid, written, top, key) in got {
            let Some(w) = g.watches.get_mut(k).and_then(Option::as_mut).filter(|w| w.pgid == pgid) else { continue };
            if let Some(t) = top {
                (w.scratch_top, w.looked) = (t, Some(now));
            }
            w.alone &= n <= 1;
            w.disk_now = written + w.scratch_top;
            w.disk_peak = w.disk_peak.max(w.disk_now);
            w.disk_hist.push_back((now, w.disk_now));
            while w.disk_hist.len() > 1 && w.disk_hist.front().is_some_and(|(t, _)| now.duration_since(*t) > DISK_EVERY)
            {
                w.disk_hist.pop_front();
            }
            let Some(key) = key else { continue };
            // (What its accessors had written, and the disk's free space, as the target began: the
            // first as the job did.)
            let (since, free_then) = match &w.disk_key {
                Some((k2, at, f)) if *k2 == key => (*at, *f),
                last => {
                    let (at, f) = if last.is_none() { (0, w.free_start) } else { (written, free) };
                    w.disk_key = Some((key.clone(), at, f));
                    (at, f)
                }
            };
            let fell = match (w.alone, free_then, free) {
                (true, Some(a), Some(b)) => a.saturating_sub(b),
                _ => 0,
            };
            // (The disk's fall kept apart, a weaker signal: other programs on the Mac move it too,
            // and one outlier would hold the target, and its step's prior, to it.)
            w.disk_fell = w.disk_fell.max(fell);
            let took = w.scratch_top + written.saturating_sub(since);
            let e = w.disk_seen.entry(key).or_insert(0);
            *e = (*e).max(took);
        }
        // The disk guard: short of the owner's room target, none frozen for it yet: the job growing
        // fastest (else the largest) frozen at once.
        // (Below the target by `disk_slack` at least: a job let in at the target, its first
        // bytes written, isn't frozen at once; the agent lets one go on at the target again. No
        // target: at a full disk alone, `disk_short_of`.)
        let short = g.disk_on && free.is_some_and(|f| f < disk_short_of(g.floor));
        if !short {
            return;
        }
        // One frozen already, the disk still falling past half the target (the other job filling
        // it meanwhile; no target: the disk full): the others frozen too, until room is made.
        if g.watches.iter().flatten().any(|w| w.disk_frozen) {
            if free.is_some_and(|f| f < (g.floor / 2).max(1)) {
                let real = g.held_set.is_none() && g.disk_set.is_none();
                let (mut said, floor) = (Vec::new(), g.floor);
                for (k, w) in g.watches.iter_mut().enumerate() {
                    let Some(w) = w.as_mut().filter(|w| !w.disk_frozen) else { continue };
                    if real && !w.frozen {
                        jobrt::sys::signal_group(w.pgid, jobrt::sys::Signal::Stop);
                    }
                    w.disk_frozen = true;
                    w.mark_stopped();
                    said.push(format!("froze slot {k}'s job too: the disk has {:.1} GB free, under half the {} GB room target, while another job is frozen for it", free.unwrap_or(0) as f64 / (1u64 << 30) as f64, floor >> 30));
                }
                for what in said {
                    eprintln!("agent: disk guard {what}");
                    g.froze.push((crate::agent::jobs::now_s(), what));
                }
            }
            return;
        }
        let Some(k) = g
            .watches
            .iter()
            .enumerate()
            .filter_map(|(k, w)| w.as_ref().map(|w| (k, w.disk_growth(), w.disk_now)))
            .max_by_key(|&(k, grew, now)| (grew, now, std::cmp::Reverse(k)))
            .map(|(k, _, _)| k)
        else {
            return;
        };
        let real = g.held_set.is_none() && g.disk_set.is_none();
        let floor = g.floor;
        let Some(w) = g.watches.get_mut(k).and_then(Option::as_mut) else { return };
        if real && !w.frozen {
            jobrt::sys::signal_group(w.pgid, jobrt::sys::Signal::Stop);
        }
        w.disk_frozen = true;
        w.mark_stopped();
        let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
        let what = format!("froze slot {k}'s job: the disk has {:.1} GB free, short of the {} GB room target, and it grew fastest ({:.1} GB in the last minute, {:.1} GB in all)", gb(free.unwrap_or(0)), floor >> 30, gb(w.disk_growth()), gb(w.disk_now));
        eprintln!("agent: disk guard {what}");
        g.froze.push((crate::agent::jobs::now_s(), what));
    }
}

/// The guard in the status (the build page, the menu bar, `scenic status`): whether it guards (the
/// Mac's memory known; else why not), the Mac's memory against its floor (`Reading`: available,
/// what compressing frees among it, the floor, the swap grown, the pressure), whether the floor is the owner's or the
/// default, what the jobs hold and what's reserved for their growth to come (each running job's
/// expected peak less what it holds), why no job starts here now (`Reading::held_back`: the brake,
/// the floor, a give-back's cool-down), what it last did (when, unix seconds, and in words: a job given back and why), and
/// all that in a line (`words`) the menu bar prints as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct View {
    pub on: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading: Option<Reading>,
    pub floor_set: bool,
    pub held_mb: u64,
    pub reserved_mb: u64,
    /// What a new job's expected peak may be here now (MB): `Reading::admit_mb` less each running
    /// job's expected peak or what it holds, the larger (crate::coord::Capacity's `mem_mb`); None
    /// where the running jobs' peaks aren't known (a sample alone, `Live::words`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_mb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brake: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_back: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why_off: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<(u64, String)>,
    pub said: String,
}

impl Live {
    /// The sample in a line (`words`, from the sample alone: nothing reserved said), a job frozen
    /// said: "Memory: 9.3 GB available, floor 6.0 GB (default); the jobs hold 12.1 GB; a job
    /// frozen". `floor_set`: whether the floor is the owner's.
    pub fn words(&self, floor_set: bool) -> String {
        let r = self.reading;
        let v = View {
            on: self.on,
            reading: r,
            floor_set,
            held_mb: self.held_mb.iter().flatten().sum(),
            brake: r.and_then(|r| r.brake()),
            held_back: r.and_then(|r| r.held_back()),
            why_off: (!self.on).then(|| "this Mac's memory can't be read".into()),
            ..Default::default()
        };
        let frozen = self.frozen.iter().filter(|f| **f).count();
        match frozen {
            0 => words(&v),
            1 => format!("{}; a job frozen", words(&v)),
            n => format!("{}; {n} jobs frozen", words(&v)),
        }
    }
}

/// The memory in a line: "Memory: 9.3 GB available (3.4 GB by compressing), floor 6.0 GB
/// (default); the jobs hold 12.1 GB, 3.0 GB more reserved for their growth" and, when no job
/// starts here, why
/// ("; no new job: …"); the brake first when it's on ("Memory brake: …"). Unknown memory: why.
pub fn words(v: &View) -> String {
    let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
    let Some(r) = v.reading.filter(|_| v.on) else {
        return format!("Memory: not guarded ({})", v.why_off.as_deref().unwrap_or("not sampled yet"));
    };
    let mut s = format!(
        "Memory: {} available{}, floor {}{}",
        gb(r.avail_mb),
        if r.compress_mb > 0 { format!(" ({} by compressing)", gb(r.compress_mb)) } else { String::new() },
        gb(r.floor_mb),
        if v.floor_set { "" } else { " (default)" }
    );
    if v.held_mb > 0 || v.reserved_mb > 0 {
        s += &format!("; the jobs hold {}", gb(v.held_mb));
        if v.reserved_mb > 0 {
            s += &format!(", {} more reserved for their growth", gb(v.reserved_mb));
        }
    }
    match (&v.brake, &v.held_back) {
        (Some(b), _) => format!("Memory brake: {b}. {s}"),
        (None, Some(h)) => format!("{s}; no new job: {h}"),
        (None, None) => match v.new_mb {
            Some(n) => format!("{s}; {} for a new job", gb(n)),
            None => s,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `decide_by` with each slot's rank its order: of two, the one beside the largest drains.
    fn decide(held: &[Option<u64>], room: u64, draining: &[bool], yields: &[bool]) -> Act {
        let rank: Vec<u64> = (0..held.len()).map(|k| u64::MAX - k as u64).collect();
        decide_by(held, room, draining, yields, &rank)
    }

    const GB: u64 = 1 << 10;

    /// A reading of the M4 (48 GB): `avail` GB available, its jobs holding `held` GB, a 6 GB floor.
    fn m4(avail: u64, held: u64) -> Reading {
        Reading { avail_mb: avail * GB, held_mb: held * GB, floor_mb: 6 * GB, pressure: 1, ..Default::default() }
    }

    /// The jobs' room is what they hold and what's available, less the floor: below the floor, the
    /// jobs past it. New work by the floor alone (task #945: no margin): a job starts once its peak
    /// and the running jobs' growth fit above it, never under the brake.
    #[test]
    fn the_room_is_the_available_and_the_held_less_the_floor() {
        let r = m4(10, 20);
        assert_eq!((r.room_mb(), r.admit_mb(), r.short_mb() > 0, r.brake()), (24 * GB, 24 * GB, false, None));
        assert_eq!(r.held_back(), None);
        // (Other apps grew: 4 GB available, below the 6 GB floor: the jobs past their room by 2 GB,
        // and no new job.)
        let r = m4(4, 20);
        assert!(r.short_mb() > 0 && r.room_mb() == 18 * GB && r.admit_mb() == 0);
        assert_eq!(r.held_back().as_deref(), Some("4.0 GB of memory available, under the 6.0 GB floor"));
        // (At the floor: new work, as much as is above it; the floor taken as set, nothing past it.)
        let r = m4(6, 20);
        assert_eq!((r.held_back(), r.admit_mb(), r.short_mb() > 0), (None, 20 * GB, false));
        // (The swap grown lately comes off what's available.)
        let r = Reading { swap_grown_mb: 3 * GB, ..m4(8, 20) };
        assert_eq!((r.usable_mb(), r.room_mb()), (5 * GB, 19 * GB));
        // (Nothing held, nothing available: no room, nothing given back.)
        assert_eq!(m4(0, 0).room_mb(), 0);
    }

    /// A give-back's cool-down (task #945): no new work until what's available is back past the
    /// floor and the given-back job's peak, or `COOL_WAIT` has passed, whichever comes first; it
    /// gives nothing back itself.
    #[test]
    fn a_give_back_cools_the_mac_down_until_its_peak_is_back_or_the_wait_is_over() {
        let now = crate::agent::jobs::now_s();
        let cool = |avail: u64, until: u64| Reading { cool_mb: 6 * GB + 7 * GB, cool_until: until, ..m4(avail, 10) };
        // (A 7 GB job given back with a 6 GB floor: 10 GB available is above the floor, but short
        // of 13: held.)
        let r = cool(10, now + COOL_WAIT.as_secs());
        assert!(r.cooling() && r.short_mb() == 0 && r.admit_mb() == 0);
        assert_eq!(
            r.held_back().as_deref(),
            Some("a job was given back: no new job until 13.0 GB is available (the 6.0 GB floor and its 7.0 GB peak; 10.0 GB now), or for 5 min more")
        );
        // (Back past the floor and its peak: over.)
        let r = cool(13, now + COOL_WAIT.as_secs());
        assert!(!r.cooling() && r.held_back().is_none() && r.admit_mb() == 17 * GB);
        // (The wait over, short of it still: over too.)
        let r = cool(10, now);
        assert!(!r.cooling() && r.admit_mb() == 14 * GB);
        // (The swap grown counts off what's available for it too.)
        assert!(Reading { swap_grown_mb: GB, ..cool(13, now + 60) }.cooling());
        assert_eq!(COOL_WAIT, SWAP_WINDOW);
    }

    /// The brake (the kernel's pressure at warning or critical, or swap grown past what was
    /// available above the floor) holds new work whatever the number says; it acts on the running
    /// jobs (the room a megabyte under what they hold) only with evidence: the pressure critical,
    /// or the Mac below its floor by the numbers. Warning alone, with room, freezes nothing (task
    /// #932 review: macOS sits at warning for long stretches while it compresses).
    #[test]
    fn the_brake_holds_new_work_and_acts_on_jobs_only_with_evidence() {
        let r = Reading { pressure: 2, ..m4(20, 10) };
        assert_eq!(r.brake().as_deref(), Some("macOS's memory pressure is at warning"));
        assert!(!r.acts() && r.short_mb() == 0 && r.room_mb() == 24 * GB && r.admit_mb() == 0);
        assert_eq!(r.held_back().as_deref(), Some("the memory brake: macOS's memory pressure is at warning"));
        // (Warning with the Mac below its floor by the numbers: it acts.)
        let r = Reading { pressure: 2, ..m4(4, 10) };
        assert!(r.acts() && r.short_mb() > 0 && r.room_mb() == 8 * GB);
        let r = Reading { pressure: 2, ..m4(4, 20) };
        assert!(r.acts() && r.room_mb() == 18 * GB);
        // (Critical: it acts whatever the number says.)
        let r = Reading { pressure: 4, ..m4(20, 10) };
        assert_eq!(r.brake().as_deref(), Some("macOS's memory pressure is critical"));
        assert!(r.acts() && r.short_mb() == 0 && r.room_mb() == 10 * GB - 1 && r.admit_mb() == 0);
        // (Swap grew 3 GB with 8 available: 5 usable, under the floor, so the brake; 1 GB grown
        // with 8 available: 7 usable, above it, no brake.)
        let r = Reading { swap_grown_mb: 3 * GB, ..m4(8, 10) };
        assert_eq!(
            r.brake().as_deref(),
            Some("swap grew 3.0 GB in the last 5 min, past the 2.0 GB available above the floor")
        );
        assert!(r.acts(), "swap grown past the floor's room is below it by the numbers");
        assert_eq!(Reading { swap_grown_mb: GB, ..m4(8, 10) }.brake(), None);
        // (Below the floor by the number alone, no swap grown: given back at safe points, no brake.)
        assert_eq!(m4(4, 10).brake(), None);
        // (No job: the room is nothing, and nothing to give back.)
        assert_eq!(Reading { pressure: 4, ..m4(20, 0) }.room_mb(), 0);
    }

    /// Task #1485 (the M1, 19 Nov: 39 of its last 40 failures jobs of 0.0-0.4 GB stopped by the
    /// brake, its 1.0 GB floor short by the load beside the pool): a frozen job is stopped only when
    /// that brings the Mac back, for a shortfall that is the jobs' own; at critical pressure, as
    /// much as the frozen jobs can free.
    #[test]
    fn a_frozen_job_is_stopped_only_when_that_relieves_the_mac() {
        // (The M1: 0.4 GB available against its 1.0 GB floor, at warning.)
        let m1 = |held: u64, others_grown: u64| Reading {
            avail_mb: 400,
            held_mb: held,
            floor_mb: GB,
            pressure: 2,
            others_grown_mb: others_grown,
            ..Default::default()
        };
        // A job holding nothing, under the other processes' pressure (they took 0.7 GB lately):
        // kept, whichever way it's read.
        let r = m1(0, 700);
        assert!(r.acts() && r.short_mb() == 624);
        let why = worth_stopping(&r, &[(0, Some(0))]).unwrap_err();
        assert!(why.contains("other processes took 0.7 GB") && why.contains("not its jobs' doing"), "{why}");
        // (Nothing grown beside it, the load old: stopping 0.0 or 0.4 GB doesn't bring the Mac back.)
        assert!(worth_stopping(&m1(0, 0), &[(0, Some(0))]).unwrap_err().contains("wouldn't bring it back"));
        let why = worth_stopping(&m1(400, 0), &[(0, Some(400))]).unwrap_err();
        assert!(why.contains("free 0.4 GB") && why.contains("of the 0.6 GB the Mac is short"), "{why}");
        // A job whose own growth drives the pressure (3 GB, the others steady): stopped.
        assert_eq!(worth_stopping(&m1(3 * GB, 20), &[(0, Some(3 * GB))]), Ok(vec![0]));
        // Mixed: the one that grew stopped, the one holding nothing beside it kept frozen; of two
        // that cover it together, both, the largest first; of two where the largest covers it, that
        // one alone (0.4 GB for 0.35 short); the others' share under the shortfall (0.3 of 0.6 GB)
        // still leaves it the jobs'.
        assert_eq!(worth_stopping(&m1(3 * GB, 300), &[(0, Some(0)), (2, Some(3 * GB))]), Ok(vec![2]));
        assert_eq!(worth_stopping(&m1(700, 0), &[(0, Some(300)), (1, Some(400)), (2, Some(0))]), Ok(vec![1, 0]));
        let r = Reading { avail_mb: GB - 350, ..m1(700, 0) };
        assert_eq!(worth_stopping(&r, &[(0, Some(300)), (1, Some(400))]), Ok(vec![1]));
        // (A big job beside an outside spike past what the Mac is short: kept frozen while it
        // lasts; once the window holds no growth of theirs, stopped.)
        assert!(worth_stopping(&m1(8 * GB, 2 * GB), &[(0, Some(8 * GB))]).is_err());
        assert_eq!(worth_stopping(&m1(8 * GB, 0), &[(0, Some(8 * GB))]), Ok(vec![0]));
        // The job and the others both growing: the job's 10 GB swapped, Chrome 1.1 GB. The usable
        // memory stops at nothing (1.0 GB short, the whole floor), but the deficit (10.6 GB) is
        // what the others' growth is weighed against: the job's, stopped.
        let r = Reading { swap_grown_mb: 10 * GB, ..m1(12 * GB, 1126) };
        assert_eq!(r.short_mb(), GB);
        assert_eq!(worth_stopping(&r, &[(0, Some(12 * GB))]), Ok(vec![0]));
        // A frozen job whose footprint can't be read, the Mac short: stopped (failing toward the
        // stop); not short, kept.
        assert_eq!(worth_stopping(&m1(0, 2 * GB), &[(0, None), (1, Some(0))]), Ok(vec![0]));
        assert!(worth_stopping(&Reading { pressure: 2, ..m4(20, 10) }, &[(0, None)]).is_err());
        // (Not short by the numbers, warning alone: none.)
        let r = Reading { pressure: 2, ..m4(20, 10) };
        assert!(worth_stopping(&r, &[(0, Some(10 * GB))]).unwrap_err().contains("not short"));
        // Critical: the Mac's danger whoever made it; a job holding nothing still frees nothing.
        let r = Reading { pressure: 4, others_grown_mb: 5 * GB, ..m4(20, 10) };
        assert_eq!(worth_stopping(&r, &[(0, Some(10 * GB)), (1, Some(0))]), Ok(vec![0]));
        assert!(worth_stopping(&r, &[(1, Some(0))]).is_err());
        // Critical, the frozen jobs holding less than the shortfall (5 GB of 6 on the M4, and
        // 5 GB of 5 GB and a megabyte): every one holding anything stopped, the largest first.
        let r = Reading { pressure: 4, ..m4(0, 5) };
        assert_eq!(r.short_mb(), 6 * GB);
        assert_eq!(worth_stopping(&r, &[(0, Some(2 * GB)), (1, Some(0)), (2, Some(3 * GB))]), Ok(vec![2, 0]));
        let r = Reading { pressure: 4, avail_mb: GB - 1, ..m4(0, 5) };
        assert_eq!(r.short_mb(), 5 * GB + 1);
        assert_eq!(worth_stopping(&r, &[(0, Some(2 * GB)), (2, Some(3 * GB))]), Ok(vec![2, 0]));
    }

    /// Task #1485: the M1's 15 stops by the brake of 18 Nov 23:00Z to 19 Nov 08:00Z (the lead's
    /// history), each read as the M1's live series had the Mac at its stop (150 s buckets, 20 s for
    /// the last three: what was available, the swap grown and the other processes' growth over
    /// the five minutes before; its 1.0 GB floor) and what the job held (its note), decided again:
    /// one is a stop (0.4 GB held, 0.1 GB short); nine would free nothing near what the Mac was
    /// short, four were the other processes' growth, one wasn't short by the numbers. The series'
    /// buckets are coarser than the guard's 5 s readings: the figures are as the series had them.
    #[test]
    fn the_m1s_stops_of_19_november_replayed() {
        // (When, held, available, swap grown, the others' growth, GB; whether it's a stop now.)
        let stops: [(&str, f64, f64, f64, f64, bool); 15] = [
            ("23:41", 0.0, 0.92, 0.32, 0.00, false),
            ("23:47", 0.3, 0.21, 0.30, 1.16, false),
            ("03:01", 0.0, 0.44, 0.03, 0.09, false),
            ("03:38", 0.0, 0.36, 0.25, 0.29, false),
            ("03:38", 0.0, 0.36, 0.25, 0.29, false),
            ("03:52", 0.3, 0.20, 0.00, 0.41, false),
            ("04:11", 0.0, 1.12, 0.35, 0.00, false),
            ("04:31", 0.3, 0.16, 0.00, 1.45, false),
            ("05:02", 0.4, 0.89, 0.00, 0.09, true),
            ("06:26", 0.0, 0.53, 0.00, 0.28, false),
            ("06:26", 0.0, 0.53, 0.00, 0.28, false),
            ("06:27", 0.0, 0.76, 0.13, 0.24, false),
            ("06:42", 0.3, 1.42, 0.21, 0.00, false),
            ("07:08", 0.4, 0.28, 0.22, 1.01, false),
            ("07:15", 0.4, 0.29, 2.00, 3.13, false),
        ];
        let mb = |gb: f64| (gb * 1024.0).round() as u64;
        let mut why = BTreeMap::new();
        for (at, held, avail, swap, others, stop) in stops {
            let r = Reading {
                avail_mb: mb(avail),
                held_mb: mb(held),
                floor_mb: GB,
                swap_grown_mb: mb(swap),
                others_grown_mb: mb(others),
                pressure: 2,
                ..Default::default()
            };
            let got = worth_stopping(&r, &[(0, Some(mb(held)))]);
            assert_eq!(got.is_ok(), stop, "{at}: {got:?}");
            let kind = match got {
                Ok(_) => "stop",
                Err(w) if w.contains("not short") => "not short",
                Err(w) if w.contains("other processes") => "others",
                Err(_) => "frees too little",
            };
            *why.entry(kind).or_insert(0) += 1;
        }
        assert_eq!(why, BTreeMap::from([("frees too little", 9), ("not short", 1), ("others", 4), ("stop", 1)]));
    }

    /// Task #1490: the M1's 12 drains by the floor of 19 Nov 09:07Z to 10:18Z (after #1485 went
    /// live), each as its own log had it at the drain (what the job held, or the jobs together for
    /// the one drained beside a larger, and the memory available, rounded to 0.1 GB; its 1.0 GB
    /// floor, no swap grown) and the M1's live series beside it (the other processes' growth over
    /// the five minutes before, 10 s buckets, at the first after the job's lease with the available
    /// down to the log's figure), decided again: none is a give-back. All 12 were the other
    /// processes' growth (their rise over the five minutes at least what the Mac was short), and 8
    /// of the jobs held less than it was short anyway. The jobs had run 51-397 s each, 2,012 s
    /// together, all of it lost.
    #[test]
    fn the_m1s_drains_of_19_november_replayed() {
        // (When, held, available, the others' growth, GB.)
        let drains: [(&str, f64, f64, f64); 12] = [
            ("09:14", 0.2, 0.4, 0.73),
            ("09:17", 0.2, 0.5, 0.78),
            ("09:18", 0.1, 0.6, 0.99),
            ("09:31", 0.1, 0.4, 1.55),
            ("09:32", 0.4, 0.8, 1.03),
            ("09:38", 0.0, 0.9, 1.08),
            ("09:47", 0.3, 0.9, 1.66),
            ("10:00", 0.7, 0.8, 0.38),
            ("10:01", 0.3, 0.4, 0.77),
            ("10:03", 0.0, 0.1, 3.08),
            ("10:08", 0.4, 0.8, 1.01),
            ("10:13", 0.4, 0.2, 1.69),
        ];
        let mb = |gb: f64| (gb * 1024.0).round() as u64;
        let mut why = BTreeMap::new();
        for (at, held, avail, others) in drains {
            let r = Reading {
                avail_mb: mb(avail),
                held_mb: mb(held),
                floor_mb: GB,
                others_grown_mb: mb(others),
                pressure: 1,
                ..Default::default()
            };
            assert!(r.short_mb() > 0 && !r.acts(), "{at}: below its floor, the brake off");
            let got = worth_stopping(&r, &[(0, Some(mb(held)))]);
            assert!(got.as_ref().is_err_and(|w| w.contains("other processes")), "{at}: {got:?}");
            *why.entry("others").or_insert(0) += 1;
            // (The others steady, it would still free too little.)
            if worth_stopping(&Reading { others_grown_mb: 0, ..r }, &[(0, Some(mb(held)))]).is_err() {
                *why.entry("frees too little").or_insert(0) += 1;
            }
        }
        assert_eq!(why, BTreeMap::from([("frees too little", 8), ("others", 12)]));
        // (The same Mac, a job's own growth taking it below: 1.5 GB held of which 0.6 GB short,
        // the others steady: given back.)
        let r = Reading { avail_mb: 400, held_mb: 1536, floor_mb: GB, pressure: 1, ..Default::default() };
        assert_eq!(worth_stopping(&r, &[(0, Some(1536)), (1, Some(0))]), Ok(vec![0]));
    }

    /// The sampler, its clock stepped by `every` from `t0` at each sample: what's available and what
    /// the jobs hold (MB) fed in turn, the swap steady. The reading after each.
    fn replay(s: &Sampler, t0: std::time::Instant, series: &[(u64, u64, u64)]) -> Vec<Reading> {
        series
            .iter()
            .map(|&(at_s, avail, held)| {
                s.set_test(Some(vec![Some(held)]), Some(false));
                s.set_test_mem(Some(avail), Some(8 * GB));
                s.set_test_at(Some(t0 + Duration::from_secs(at_s)));
                s.tick();
                s.reading().unwrap()
            })
            .collect()
    }

    /// Task #1492: a Mac whose other processes swing (the M1 of 19 Nov, its available between 0.05
    /// and 2.5 GB within 10 s) is granted by the window's low, not one sample at a peak. Its 10 s
    /// ring before bldtiles 6/22/34's grant at 09:14:28Z (what was available and what the jobs
    /// held, each point's mean; the ring's gaps as it has them), fed to the sampler at those times:
    /// at the grant one sample had 1.46 GB, 0.46 above the 1.0 GB floor, room for its 0.3 GB (the
    /// median peak the M1's log gives bldtiles); the minute means had fallen to 1.0 GB within the
    /// five minutes before, so none is granted. The job, granted, was below the floor 40 s later
    /// (0.53 GB available) and drained at 09:16:42 with nothing done.
    #[test]
    fn a_swinging_mac_is_not_granted_at_a_peak() {
        // (Seconds from the ring's first point; available, held, GB.)
        let ring: [(u64, f64, f64); 19] = [
            (0, 1.28, 0.0),
            (20, 1.12, 0.0),
            (40, 1.24, 0.0),
            (60, 1.19, 0.15),
            (90, 0.83, 0.13),
            (110, 0.86, 0.0),
            (120, 1.0, 0.0),
            (140, 1.52, 0.0),
            (150, 1.39, 0.0),
            (160, 0.59, 0.0),
            (180, 0.67, 0.0),
            (200, 0.7, 0.0),
            (220, 0.93, 0.0),
            (240, 0.95, 0.0),
            (260, 0.77, 0.0),
            (280, 0.95, 0.0),
            (300, 0.95, 0.0),
            (320, 0.64, 0.0),
            (340, 1.46, 0.0),
        ];
        let mb = |gb: f64| (gb * 1024.0).round() as u64;
        let series: Vec<(u64, u64, u64)> = ring.iter().map(|&(t, a, h)| (t, mb(a), mb(h))).collect();
        let s = Sampler::new(1);
        s.watch(0, Watch { pgid: 999_999, ..Default::default() });
        s.set(GB, 16 * GB);
        let r = *replay(&s, std::time::Instant::now(), &series).last().unwrap();
        // (One sample, as the reading was before: room for the job.)
        let one = Reading { avail_mb: mb(1.46), floor_mb: GB, pressure: 1, ..Default::default() };
        assert!(one.admit_mb() >= mb(0.3), "{one:?}");
        // The window's low: under the floor, nothing granted, and said so.
        assert!(r.dip_mb > 0 && r.low_usable_mb() < GB && r.admit_mb() == 0, "{r:?}");
        let why = r.held_back().unwrap();
        assert!(why.contains("at its least in the last 5 min") && why.contains("under the 1.0 GB floor"), "{why}");
        // (What's available, the minute's mean, not the peak: 1.0 GB.)
        assert!(r.avail_mb.abs_diff(GB) < 64, "{r:?}");
    }

    /// Task #1492: a steady Mac (the rest of it not moving) is granted as one sample has it: the
    /// window's low is the latest, whatever its jobs do. A job growing 4 GB into what's available
    /// shows at once (what's available and what the jobs hold move together), as one given back.
    #[test]
    fn a_steady_mac_is_granted_as_before() {
        let s = Sampler::new(1);
        s.watch(0, Watch { pgid: 999_999, ..Default::default() });
        s.set(4 * GB, 48 * GB);
        let t0 = std::time::Instant::now();
        let mut series: Vec<(u64, u64, u64)> = (0..70).map(|k| (k * EVERY.as_secs(), 20 * GB, 3 * GB)).collect();
        let at = |k: u64| k * EVERY.as_secs();
        series.push((at(70), 16 * GB, 7 * GB));
        series.push((at(71), 23 * GB, 0));
        let got = replay(&s, t0, &series);
        let one = |avail: u64, held: u64| Reading {
            avail_mb: avail,
            held_mb: held,
            floor_mb: 4 * GB,
            pressure: 1,
            ..Default::default()
        };
        for (r, &(_, avail, held)) in got.iter().zip(&series) {
            assert_eq!((r.dip_mb, r.others_grown_mb, r.avail_mb, r.held_mb), (0, 0, avail, held), "{r:?}");
            assert_eq!(r.admit_mb(), one(avail, held).admit_mb());
        }
        assert_eq!(got[70].admit_mb(), 19 * GB);
    }

    /// Task #1492: the other processes' growth (`others_grown_mb`) read from the minute means, the
    /// series admission reads: a swing averaged away is no growth (what's available swinging 2.4 GB
    /// each 5 s for five minutes, as the M1's did: the least and the most of the samples, which a
    /// stop had weighed as the others' growth, 2.4 GB apart), while their real growth shows in full
    /// a minute on, the swing going on beneath it.
    #[test]
    fn the_others_growth_is_not_read_from_noise() {
        let s = Sampler::new(1);
        s.watch(0, Watch { pgid: 999_999, ..Default::default() });
        s.set(GB, 16 * GB);
        let at = |k: u64| k * EVERY.as_secs();
        let swing = |k: u64, low: u64| if k % 2 == 0 { low } else { low + 2458 };
        let mut series: Vec<(u64, u64, u64)> = (0..60).map(|k| (at(k), swing(k, 1100), 300)).collect();
        // (Then they take 1 GB more and keep it.)
        series.extend((60..80).map(|k| (at(k), swing(k, 1100 - GB), 300)));
        let got = replay(&s, std::time::Instant::now(), &series);
        let noisy = &got[59];
        // (Thirteen samples a minute: the mean moves by a thirteenth of the swing.)
        assert!(noisy.others_grown_mb <= 2458 / 13 + 1, "{noisy:?}");
        // (What's available, the minute's mean of the swing, 2.3 GB: above the floor, not short.)
        assert!(noisy.avail_mb > 2 * GB && noisy.short_mb() == 0, "{noisy:?}");
        // A minute after their growth, its gigabyte, give or take that thirteenth.
        let grown = &got[73];
        assert!(grown.others_grown_mb.abs_diff(GB) <= 2458 / 13 + 1, "{grown:?}");
    }

    /// Task #1492: the reading never has more than the sample. A fall the rest of the Mac makes
    /// shows at once, in admission as in the guard (4 GB in one sample: what's available and what
    /// may be granted as one sample has them, then and at the next); a footprint unread for a
    /// sample, or a job's memory not yet back a sample after its end, adds nothing to what's
    /// available (a mean of the jobs' and the available would have read 11/12 of it as there).
    #[test]
    fn the_reading_never_has_more_than_the_sample() {
        let s = Sampler::new(1);
        s.watch(0, Watch { pgid: 999_999, ..Default::default() });
        s.set(4 * GB, 48 * GB);
        let t0 = std::time::Instant::now();
        let at = |k: u64| k * EVERY.as_secs();
        let one = |avail: u64, held: u64| Reading {
            avail_mb: avail,
            held_mb: held,
            floor_mb: 4 * GB,
            pressure: 1,
            ..Default::default()
        };
        // A fall of 4 GB in one sample, after two minutes steady.
        let mut series: Vec<(u64, u64, u64)> = (0..24).map(|k| (at(k), 20 * GB, 3 * GB)).collect();
        series.push((at(24), 16 * GB, 3 * GB));
        series.push((at(25), 16 * GB, 3 * GB));
        let got = replay(&s, t0, &series);
        for r in &got[24..] {
            assert_eq!((r.avail_mb, r.dip_mb, r.admit_mb()), (16 * GB, 0, one(16 * GB, 3 * GB).admit_mb()), "{r:?}");
        }
        // A 10 GB job, its footprint unread for a sample: nothing more available than the sample's.
        let s = Sampler::new(1);
        s.watch(0, Watch { pgid: 999_999, ..Default::default() });
        s.set(4 * GB, 48 * GB);
        let mut k = 0;
        let mut tick = |avail: u64, held: Option<u64>| {
            s.set_test(Some(vec![held]), Some(false));
            s.set_test_mem(Some(avail), Some(0));
            s.set_test_at(Some(t0 + Duration::from_secs(at(k))));
            k += 1;
            s.tick();
            s.reading().unwrap()
        };
        for _ in 0..24 {
            tick(10 * GB, Some(10 * GB));
        }
        let r = tick(10 * GB, None);
        assert_eq!((r.avail_mb, r.held_mb, r.admit_mb()), (10 * GB, 0, 6 * GB), "{r:?}");
        // (Read again: the unread sample in the minute's mean, less than before; once its mean has
        // left the window, as before.)
        assert!(tick(10 * GB, Some(10 * GB)).admit_mb() < 16 * GB);
        for _ in 0..(SWAP_WINDOW + MEAN_OVER).as_secs() / EVERY.as_secs() {
            tick(10 * GB, Some(10 * GB));
        }
        assert_eq!(tick(10 * GB, Some(10 * GB)).admit_mb(), 16 * GB);
        // Its job ends, its memory back a sample later: none more available meanwhile; then what
        // came back, at once (a job's end isn't a peak of the rest of the Mac).
        let r = tick(10 * GB, Some(0));
        assert_eq!((r.avail_mb, r.admit_mb()), (10 * GB, 6 * GB), "{r:?}");
        let r = tick(20 * GB, Some(0));
        assert!(r.avail_mb > 10 * GB && r.avail_mb <= 20 * GB, "{r:?}");
    }

    /// Task #1492, the smoothing end to end: a Mac whose other processes swing 1.4 GB each 5 s
    /// (the M1's 1.0 GB floor, 16 GB, a job holding 0.5 GB), read by the sampler over seven
    /// minutes. At a peak, what's available is the minute's mean, not the peak, and what may be
    /// granted the window's least; at a trough, the sample's, below the floor, and the trough read
    /// as the other processes' (the job not given back for it). The job's own growth, the swing
    /// going on, shows at once and is its own: stopping it relieves the Mac.
    #[test]
    fn the_smoothing_end_to_end() {
        let s = Sampler::new(1);
        s.watch(0, Watch { pgid: 999_999, ..Default::default() });
        s.set(GB, 16 * GB);
        let at = |k: u64| k * EVERY.as_secs();
        let swing = |k: u64| if k % 2 == 0 { 600 } else { 2000 };
        let mut series: Vec<(u64, u64, u64)> = (0..80).map(|k| (at(k), swing(k), 512)).collect();
        // (Then the job grows 1.5 GB into what's available.)
        series.extend((80..82).map(|k| (at(k), swing(k).saturating_sub(1536), 2048)));
        let got = replay(&s, std::time::Instant::now(), &series);
        let (peak, trough) = (&got[79], &got[78]);
        // The peak: 2.0 GB sampled, the mean 1.3 GB; granted by the window's least mean (0.7 GB
        // of room with the job's 0.5, where one sample had 1.5).
        assert!(peak.avail_mb.abs_diff(1300) <= 60 && peak.short_mb() == 0, "{peak:?}");
        let one = Reading { avail_mb: 2000, held_mb: 512, floor_mb: GB, pressure: 1, ..Default::default() };
        assert!(one.admit_mb() >= 1400 && peak.admit_mb() > 0 && peak.admit_mb() < 800, "{peak:?}");
        // The trough: below the floor by the sample, the others' doing.
        assert_eq!((trough.avail_mb, trough.short_mb()), (600, 424), "{trough:?}");
        let why = worth_stopping(trough, &[(0, Some(512))]).unwrap_err();
        assert!(why.contains("other processes took"), "{why}");
        // The job grown, at the trough: 1.5 GB more held at once, the Mac short what it grew; its own.
        let r = &got[80];
        assert_eq!(r.held_mb, 2048, "{r:?}");
        assert_eq!(worth_stopping(r, &[(0, Some(2048))]), Ok(vec![0]), "{r:?}");
    }

    /// Task #1492: the M1's grants of bldtiles 6/22/34 on 19 Nov, granted and given back over and
    /// over (the lead's history), and the Mac mini's terrain-deep grants the window's low holds
    /// back, each as its Mac's 10 s ring had it at the grant (the one sample: the point's highest
    /// available, the jobs' memory, the swap grown; the minute means' available and its dip, GB).
    /// Replayed over every grant of the rings' day (the M1 18 Nov 11:29Z to 19 Nov 11:29Z, the
    /// mini from 17 Nov 11:35Z, the M4 the same day as the M1), each job at its step's median peak
    /// in the M1's log (bldtiles 0.3 GB, terrain-deep 4.3, …, 0.5 others): the M1's 794 grants,
    /// 100 held back by the low, among them 17 of the 64 it gave back and 470 of the 2,420 s its
    /// jobs ran below the floor; the three drains the reading would still give back (of 49, none
    /// on one sample's) were all such grants. The mini's 2,385, 7 held back (terrain-deep, the
    /// room a median 0.7 GB under one sample's, of 7.4; each waiting 20-470 s, a median 190 s, for
    /// the low to cover it), none given back or below the floor among them; the M4's 9, none.
    #[test]
    fn the_grants_of_19_november_replayed() {
        // (When; one sample's available, held, swap grown; the means' available and its dip.)
        let m1: [(&str, f64, f64, f64, f64, f64); 9] = [
            ("07:13", 1.63, 0.01, 0.20, 1.01, 0.67),
            ("08:15", 1.54, 0.04, 0.00, 1.03, 0.79),
            ("09:14", 1.94, 0.00, 0.00, 1.00, 0.28),
            ("09:32", 1.50, 0.12, 0.00, 1.17, 0.19),
            ("09:38", 1.50, 0.02, 0.00, 1.23, 0.23),
            ("09:54", 1.62, 0.14, 0.00, 1.64, 0.09),
            ("10:03", 1.71, 0.00, 0.00, 1.13, 0.00),
            ("10:13", 1.58, 0.09, 0.00, 1.58, 0.07),
            ("10:22", 1.59, 0.03, 0.00, 1.33, 0.07),
        ];
        let mini: [(&str, f64, f64, f64, f64, f64); 4] = [
            ("06:42", 8.27, 0.86, 0.0, 7.16, 2.91),
            ("08:02", 6.09, 0.10, 0.0, 5.66, 0.65),
            ("08:58", 5.81, 1.26, 0.0, 5.95, 1.97),
            ("10:38", 8.77, 2.01, 0.0, 7.45, 4.50),
        ];
        let mb = |gb: f64| (gb * 1024.0).round() as u64;
        let grants = |rows: &[(&str, f64, f64, f64, f64, f64)], need: f64| -> Vec<String> {
            rows.iter()
                .filter(|&&(at, one, held, swap, avail, dip)| {
                    let r = |avail: f64, dip: f64| Reading {
                        avail_mb: mb(avail),
                        held_mb: mb(held),
                        floor_mb: GB,
                        swap_grown_mb: mb(swap),
                        dip_mb: mb(dip),
                        pressure: 1,
                        ..Default::default()
                    };
                    assert!(r(one, 0.0).admit_mb() >= mb(need), "{at}: one sample had room");
                    r(avail, dip).admit_mb() >= mb(need)
                })
                .map(|row| row.0.to_string())
                .collect()
        };
        assert_eq!(grants(&m1, 0.3), ["09:54", "10:13"]);
        assert!(grants(&mini, 4.3).is_empty());
    }

    /// The M4's night of 4 Nov replayed under the floor alone and the available as it is reckoned
    /// now (tasks #945, #1244). Recorded (the 10 s ring): at 00:07:30 one terrain-deep job held 3.2
    /// GB, the kernel's level 75 % and its compressor 4.4 GB (40.4 GB not wired); four more started
    /// at 00:07:40 under the old jobs cap, the compressor reached two fifths of the unwired at
    /// 00:10:05 and the pressure warning at 00:10:30; at 01:10 five held 37 GB, the compressor 23.1
    /// GB of 39.8, the swap growing 3.6 GB in 90 s. The pages between those figures are a model
    /// (Docker's VM 8.2 GB and 4 GB of the owner's apps in use, 6 GB of them idle, a 5.4 GB file
    /// cache, the compressor's ratio the M4's 1.79 read on 4 Nov; the kernel's file-cache line as
    /// it stood on the three Macs on 18 Nov, 10/27 of the memory neither wired nor compressed, and
    /// all the anonymous memory resident), 7.5 GB a terrain-deep job's peak, the owner's 4 GB floor.
    /// The cache is under the line the kernel would reach at the guard's compressor limit (9.0 GB),
    /// so none of it counts; not that macOS keeps all of it (on 12 Nov it gave the M4's down to 5.4
    /// GB, on 18 Nov to 4.4, with nothing compressed).
    #[test]
    fn the_fourth_of_november_replayed() {
        let page = |gb: f64| (gb * (1u64 << 30) as f64 / 16384.0).round() as u64;
        // (Memory, in GB: free, file cache, active and idle anonymous, the compressor and the GB it
        // holds; the jobs' MB, resident.)
        let mac = |free: f64, file: f64, active: f64, idle: f64, comp: f64, stored: f64, held_mb: u64| -> Reading {
            let p = jobrt::sys::Pages {
                free: page(free),
                file: page(file),
                line: Some(page((free + active + idle + file) * 10.0 / 27.0)),
                anon: page(active + idle),
                active: page(active),
                inactive: page(idle + file),
                compressor: page(comp),
                stored: page(stored),
                ..Default::default()
            };
            let a = p.available((held_mb << 20) / 16384);
            let mb = |pages: u64| pages * 16384 >> 20;
            Reading {
                avail_mb: mb(a.total()),
                held_mb,
                compress_mb: mb(a.compressible),
                floor_mb: 4 * GB,
                pressure: 1,
                ..Default::default()
            }
        };
        let peak = 7680;
        // (How many jobs a reading lets start with `running` jobs at their peaks, as `pack` does.)
        let admits = |r: &Reading, running: u64| {
            (0..8u64).take_while(|&n| r.admit_mb().saturating_sub((running + n) * peak) >= peak).count()
        };
        // 00:07:30: 9.2 GB free, none of the cache, and the 6 GB idle less the job's share (its 3.2
        // GB as the idle's share of the anonymous memory, 0.9) compressed for 2.3 more: 11.5 GB
        // available. The job's growth (4.3), a second job's peak and the floor don't fit: none
        // starts (counted as before, the cache and the job's own memory among the idle, one did, and
        // the four that did took the Mac to swap).
        let r = mac(9.2, 5.4, 3.2 + 8.2 + 4.0, 6.0, 4.4, 4.4 * 1.79, 3277);
        assert_eq!((r.avail_mb / 100, r.compress_mb / 100), (117, 23), "{r:?}");
        assert_eq!(admits(&r, 1), 0);
        // Had a second started, both at their peaks (15 GB): the idle 6 GB compressed (the
        // compressor 7.7 GB, 19 % of the unwired: the pressure normal), the cache under the line:
        // nothing available, under the floor, and the newest drains before macOS compresses the jobs'.
        let r = mac(0.0, 5.4, 15.0 + 8.2 + 4.0, 0.1, 7.7, 13.8, 2 * peak);
        assert!(r.avail_mb < 100 && r.short_mb() > 0 && !r.acts() && admits(&r, 2) == 0, "{r:?}");
        let two = [Some(peak), Some(peak)];
        assert_eq!(decide_by(&two, r.room_mb(), &[false; 2], &[false; 2], &[1, 2]), Act::Drain(1));
        // 01:10 as it was, five jobs at 37 GB: the compressor 23.1 GB of 39.8, past two fifths, so
        // compression counts nothing (0.2 GB free, the cache under the line); the pressure at warning: no job
        // starts; the swap grown 3.6 GB leaves none usable, under the floor: the brake acts, the
        // newest frozen at once and given back if the Mac isn't back within the minute.
        let r = Reading {
            pressure: 2,
            swap_grown_mb: 3686,
            ..mac(0.2, 5.4, 39.8 - 23.1 - 0.2 - 5.4, 0.0, 23.1, 23.1 * 1.79, 37 * GB)
        };
        assert_eq!(r.compress_mb, 0, "{r:?}");
        assert!(r.brake().is_some() && r.acts() && r.short_mb() > 0 && r.admit_mb() == 0, "{r:?}");
        let held = [Some(7 * GB), Some(8 * GB), Some(7 * GB), Some(8 * GB), Some(7 * GB)];
        assert_eq!(decide_by(&held, r.room_mb(), &[false; 5], &[false; 5], &[1, 2, 3, 4, 5]), Act::Drain(4));
        // (Given back, the 7 GB job's cool-down: the Mac back above its floor holds new work until
        // 11 GB is available, or five minutes.)
        let now = crate::agent::jobs::now_s();
        let after = Reading {
            held_mb: 30 * GB,
            pressure: 1,
            swap_grown_mb: 0,
            avail_mb: 6 * GB,
            cool_mb: 4 * GB + 7 * GB,
            cool_until: now + COOL_WAIT.as_secs(),
            ..r
        };
        assert!(after.short_mb() == 0 && after.cooling() && after.admit_mb() == 0);
    }

    /// Another process grows (Chrome, Docker's VM) while the jobs hold steady: the Mac falls below
    /// its floor, the newest job is given back; once it's gone the Mac is above the floor again, but
    /// the give-back's cool-down holds new work until the floor and that job's peak are available,
    /// at the window's least (the other process's fall within it: task #1492), or the wait is over.
    #[test]
    fn another_process_growing_gives_a_job_back_and_cools_the_mac_down() {
        let s = Sampler::new(2);
        s.set(6 * GB, 48 * GB);
        // (Each sample a minute and a second after the last: its own mean over `MEAN_OVER`.)
        let t0 = std::time::Instant::now();
        let at = |secs: u64| s.set_test_at(Some(t0 + Duration::from_secs(secs)));
        let step = MEAN_OVER.as_secs() + 1;
        at(0);
        for k in 0..2 {
            s.watch(k, Watch { pgid: 999_990 + k as i32, ..Default::default() });
        }
        let no = [false; 2];
        let rank = [1, 2];
        // (The jobs hold 5 and 3 GB; 10 GB available: 12 GB of room, nothing to do.)
        s.set_test(Some(vec![Some(5 * GB), Some(3 * GB)]), Some(false));
        s.set_test_mem(Some(10 * GB), Some(0));
        s.tick();
        let r = s.reading().unwrap();
        assert!(r.short_mb() == 0 && r.held_back().is_none());
        assert_eq!(decide_by(&[Some(5 * GB), Some(3 * GB)], r.room_mb(), &no, &no, &rank), Act::Nothing);
        // (Another process takes 6 GB: 4 available, under the 6 GB floor; the jobs past their
        // room, 6 GB: the newest is given back at its next safe point, not the largest.)
        s.set_test_mem(Some(4 * GB), Some(0));
        at(step);
        s.tick();
        let r = s.reading().unwrap();
        assert!(r.short_mb() > 0 && r.brake().is_none(), "{r:?}");
        assert_eq!(r.short_words(), "this Mac has 4.0 GB available, below its 6.0 GB floor");
        assert_eq!(decide_by(&[Some(5 * GB), Some(3 * GB)], r.room_mb(), &no, &no, &rank), Act::Drain(1));
        // (It ends, given back at 3 GB: 7 GB available, above the floor, so nothing more is given
        // back; the cool-down (the agent's, set on the sampler) holds new work until 9 GB, the
        // floor and its 3 GB, are available.)
        s.unwatch(1);
        s.set_cool(9 * GB, crate::agent::jobs::now_s() + COOL_WAIT.as_secs());
        s.set_test(Some(vec![Some(5 * GB), None]), Some(false));
        s.set_test_mem(Some(7 * GB), Some(0));
        at(2 * step);
        s.tick();
        let r = s.reading().unwrap();
        assert!(r.short_mb() == 0 && r.cooling(), "{r:?}");
        assert_eq!(decide_by(&[Some(5 * GB), None], r.room_mb(), &no, &no, &rank), Act::Nothing);
        assert!(r.held_back().is_some_and(|h| h.starts_with("a job was given back: no new job until 9.0 GB")));
        assert_eq!(r.admit_mb(), 0);
        // (The other process gives 2 GB back: 9 GB available, but 7 GB at the window's least: still
        // cooling. Once its fall has left the window: the cool-down over, 8 GB of room.)
        s.set_test_mem(Some(9 * GB), Some(0));
        at(3 * step);
        s.tick();
        let r = s.reading().unwrap();
        assert!(r.avail_mb == 9 * GB && r.dip_mb == 2 * GB && r.cooling() && r.admit_mb() == 0, "{r:?}");
        at(2 * step + SWAP_WINDOW.as_secs() + 1);
        s.tick();
        let r = s.reading().unwrap();
        assert!(!r.cooling() && r.held_back().is_none() && r.admit_mb() == 8 * GB, "{r:?}");
    }

    #[test]
    fn decisions_by_measure_alone() {
        let l = 42 << 10;
        assert_eq!(decide(&[Some(30 << 10), Some(12 << 10)], l, &[false, false], &[false, false]), Act::Nothing);
        assert_eq!(decide(&[None, None], l, &[false, false], &[false, false]), Act::Nothing);
        assert_eq!(decide(&[Some(35 << 10), Some(10 << 10)], l, &[false, false], &[false, false]), Act::Drain(1));
        assert_eq!(decide(&[Some(10 << 10), Some(35 << 10)], l, &[false, false], &[false, false]), Act::Drain(0));
        assert_eq!(decide(&[Some(35 << 10), Some(10 << 10)], l, &[false, true], &[false, false]), Act::Nothing);
        assert_eq!(decide(&[Some(43 << 10), Some(1 << 10)], l, &[false, true], &[false, false]), Act::Over(0));
        assert_eq!(decide(&[None, Some(50 << 10)], l, &[false, false], &[false, false]), Act::Over(1));
        assert_eq!(decide(&[Some(25 << 10), Some(25 << 10)], l, &[false, false], &[false, false]), Act::Drain(1));
        // No room at all (the Mac at or under its floor with nothing to spare): the job, alone.
        assert_eq!(decide(&[Some(50 << 10)], 0, &[false], &[false]), Act::Over(0));
        // A job started beside one that waited on a worker yields when that one goes on, the
        // larger or not; while it drains, the other isn't drained for it; past the room alone,
        // either is stopped as any.
        let y = &[false, true];
        assert_eq!(decide(&[Some(10 << 10), Some(35 << 10)], l, &[false, false], y), Act::Drain(1));
        assert_eq!(decide(&[Some(35 << 10), Some(10 << 10)], l, &[false, false], y), Act::Drain(1));
        assert_eq!(decide(&[Some(10 << 10), Some(35 << 10)], l, &[false, true], y), Act::Nothing);
        assert_eq!(decide(&[Some(30 << 10), Some(10 << 10)], l, &[false, false], y), Act::Nothing);
        assert_eq!(decide(&[Some(43 << 10), Some(1 << 10)], l, &[false, false], y), Act::Over(0));
    }

    /// Several jobs (a member's packed ones, task #240): past the room together, the largest fitting
    /// alone, the one ranked highest (the newest, then the least progressed) drains, never the
    /// largest; one at a time, and none more while what stays once those draining stop fits.
    #[test]
    fn several_jobs_the_newest_drains_one_at_a_time() {
        let l = 12 << 10;
        let no = &[false; 4];
        // (4 + 3 + 3 + 3 = 13 GB, past 12: the newest, slot 2 (rank 30), not the largest, slot 0.)
        let held = [Some(4 << 10), Some(3 << 10), Some(3 << 10), Some(3 << 10)];
        let rank = [10, 20, 30, 25];
        assert_eq!(decide_by(&held, l, no, no, &rank), Act::Drain(2));
        // (It drains: the 10 GB that stay fit, so nothing more.)
        assert_eq!(decide_by(&held, l, &[false, false, true, false], no, &rank), Act::Nothing);
        // (Grown to 16 GB: what stays past it with slot 2 draining, so the next newest, slot 3.)
        let grown = [Some(7 << 10), Some(3 << 10), Some(3 << 10), Some(3 << 10)];
        assert_eq!(decide_by(&grown, l, &[false, false, true, false], no, &rank), Act::Drain(3));
        // (Every other draining: nothing left to drain, the largest fits alone.)
        assert_eq!(decide_by(&grown, l, &[false, true, true, true], no, &rank), Act::Nothing);
        // (The largest by itself past the room: it, whoever is newest.)
        let over = [Some(1 << 10), Some(13 << 10), Some(1 << 10), None];
        assert_eq!(decide_by(&over, l, no, no, &rank), Act::Over(1));
        // (A job that yields drains first, ranked low or not.)
        assert_eq!(decide_by(&held, l, no, &[false, true, false, false], &rank), Act::Drain(1));
        // (Equal ranks: the first slot of them.)
        assert_eq!(decide_by(&held, l, no, no, &[0, 5, 5, 5]), Act::Drain(1));
        // (A slot with no job is never drained, however it ranks.)
        let gap = [Some(8 << 10), None, Some(5 << 10), Some(1 << 10)];
        assert_eq!(decide_by(&gap, l, no, no, &[0, 99, 1, 2]), Act::Drain(3));
    }

    /// A slot past those watched (a member's packed jobs) is watched, sampled and let go.
    #[test]
    fn a_sampler_watches_slots_past_its_first() {
        let s = Sampler::new(2);
        s.set_test(Some(vec![Some(1), None, None, None, Some(7)]), Some(false));
        s.watch(4, Watch { pgid: 999_999, ..Default::default() });
        s.tick();
        assert_eq!(s.held(4), Some(7));
        assert!(s.unwatch(4).is_some() && s.held(4).is_none());
    }

    /// The sampler reads the Mac's memory with its jobs': the swap grown over its window, and the
    /// cool-down the agent set; a real Mac's available, what compressing frees among it.
    #[test]
    fn the_sampler_reads_the_swap_grown_and_the_cool_down() {
        let s = Sampler::new(1);
        s.set_test(Some(vec![Some(10 * GB)]), Some(false));
        s.watch(0, Watch { pgid: 999_999, ..Default::default() });
        // (Its memory unknown: no reading, nothing guarded.)
        s.tick();
        assert_eq!(s.reading(), None);
        s.set(6 * GB, 48 * GB);
        // (Each sample a minute and a second on: the mean of the Mac's rest over `MEAN_OVER` is its
        // own, within the swap window.)
        let t0 = std::time::Instant::now();
        let mut step: u32 = 0;
        let mut next = || {
            step += 1;
            s.set_test_at(Some(t0 + (MEAN_OVER + Duration::from_secs(1)) * step));
        };
        next();
        s.set_test_mem(Some(20 * GB), Some(4 * GB));
        s.tick();
        let r = s.reading().unwrap();
        assert_eq!((r.avail_mb, r.held_mb, r.floor_mb, r.swap_grown_mb, r.cool_mb), (20 * GB, 10 * GB, 6 * GB, 0, 0));
        // (The swap grew 1 GB; a cool-down set.)
        s.set_cool(14 * GB, 99);
        s.set_test_mem(Some(17 * GB), Some(5 * GB));
        next();
        s.tick();
        let r = s.reading().unwrap();
        assert_eq!((r.swap_grown_mb, r.cool_mb, r.cool_until), (GB, 14 * GB, 99));
        assert!(!s.in_trouble());
        // (The other processes: 3 GB less available and 1 GB more swapped, the job steady: they
        // took 4 GB. The job growing 2 GB into what's available: none more of theirs.)
        assert_eq!(r.others_grown_mb, 4 * GB);
        s.set_test(Some(vec![Some(12 * GB)]), Some(false));
        s.set_test_mem(Some(15 * GB), Some(5 * GB));
        next();
        s.tick();
        assert_eq!(s.reading().unwrap().others_grown_mb, 4 * GB);
        // (This Mac's own memory: its available, what compressing frees part of it.)
        if cfg!(target_os = "macos") {
            s.set_test_mem(None, None);
            next();
            s.tick();
            let r = s.reading().unwrap();
            assert!(r.avail_mb > 0 && r.compress_mb <= r.avail_mb, "{r:?}");
        }
    }

    #[test]
    fn floors_read_as_written_before_they_said_more() {
        let old: BTreeMap<String, Floor> =
            serde_json::from_str(r#"{"a": 9000, "b": {"mb": 5, "alone": true, "v": 3}}"#).unwrap();
        assert_eq!((old["a"], old["b"]), (Floor { mb: 9000, alone: false, v: 0 }, Floor { mb: 5, alone: true, v: 3 }));
    }

    #[test]
    fn the_target_under_way() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("costs.jsonl");
        assert_eq!(current(&p), None);
        std::fs::write(&p, "{\"unit\":\"terrain 6/1/1\",\"started\":1}\n").unwrap();
        assert_eq!(current(&p).as_deref(), Some("terrain 6/1/1"));
        std::fs::write(
            &p,
            "{\"unit\":\"terrain 6/1/1\",\"started\":1}\n{\"unit\":\"terrain 6/1/1\",\"peak_mb\":900,\"secs\":3}\n",
        )
        .unwrap();
        assert_eq!(current(&p), None);
        std::fs::write(&p, "{\"unit\":\"terrain 6/1/1\",\"started\":1}\n{\"unit\":\"terrain 6/1/1\",\"peak_mb\":900,\"secs\":3}\n{\"unit\":\"terrain 6/1/2\",\"started\":4}\nnot json\n").unwrap();
        assert_eq!(current(&p).as_deref(), Some("terrain 6/1/2"));
        assert_eq!(
            targets(&p),
            Targets {
                on: Some(("terrain 6/1/2".into(), 4)),
                ended: 1,
                open: vec!["terrain 6/1/2".into()],
                ..Default::default()
            }
        );
        // (Task #948: the threads the last target to begin runs on, as its line says; a drop's line,
        // run outside its job's grant, says none and leaves them.)
        std::fs::write(&p, "{\"unit\":\"slope-deep 10/1/1\",\"started\":1,\"threads\":6}\n{\"unit\":\"slope-deep 10/1/1\",\"peak_mb\":900,\"secs\":3}\n{\"unit\":\"slope-deep 10/1/2\",\"started\":4,\"threads\":2}\n{\"unit\":\"slope-deep 10/1/2\",\"peak_mb\":900,\"secs\":3}\n{\"unit\":\"slope-deep 10/1/3\",\"started\":5}\n").unwrap();
        assert_eq!(targets(&p).threads, Some(2));
        assert!(!targets(&p).live);
        // (Task #1550: a live target's line says so; the next target's line, not live, says not.)
        std::fs::write(&p, "{\"unit\":\"terrain-deep 10/1/1\",\"started\":1,\"threads\":2,\"live\":true}\n{\"unit\":\"terrain-deep 10/1/2\",\"started\":5}\n").unwrap();
        assert_eq!((targets(&p).threads, targets(&p).live), (Some(2), true));
        // (Its live part ended, its landing under way: not live, on the threads it began on.)
        std::fs::write(&p, "{\"unit\":\"terrain-deep 10/1/1\",\"started\":1,\"threads\":2,\"live\":true}\n{\"unit\":\"terrain-deep 10/1/1\",\"live\":false}\n").unwrap();
        assert_eq!((targets(&p).threads, targets(&p).live), (Some(2), false));
        std::fs::write(&p, "{\"unit\":\"terrain-deep 10/1/1\",\"started\":1,\"threads\":2,\"live\":true}\n{\"unit\":\"slope-deep 10/1/2\",\"started\":5,\"threads\":3}\n").unwrap();
        assert_eq!((targets(&p).threads, targets(&p).live), (Some(3), false));
        // (A step that lands a target's uploads beside the next target's work writes its end line
        // after the next's start: each still ended, the next under way; the packing at the end
        // after the last: all ended, none under way.)
        std::fs::write(&p, "{\"unit\":\"terrain-hi 6/1/1\",\"started\":1}\n{\"unit\":\"terrain-hi 6/1/2\",\"started\":5}\n{\"unit\":\"terrain-hi 6/1/1\",\"peak_mb\":9}\n{\"unit\":\"terrain-hi 6/1/3\",\"started\":9}\n{\"unit\":\"terrain-hi 6/1/2\",\"peak_mb\":9}\n").unwrap();
        assert_eq!(
            targets(&p),
            Targets {
                on: Some(("terrain-hi 6/1/3".into(), 9)),
                ended: 2,
                open: vec!["terrain-hi 6/1/3".into()],
                ..Default::default()
            }
        );
        std::fs::write(&p, "{\"unit\":\"terrain-hi 6/1/1\",\"started\":1}\n{\"unit\":\"terrain-hi 6/1/2\",\"started\":5}\n{\"unit\":\"terrain-hi 6/1/1\",\"peak_mb\":9}\n{\"unit\":\"terrain-hi 6/1/2\",\"peak_mb\":9}\n{\"unit\":\"terrain-hi 6/1/2\",\"peak_mb\":9}\n{\"unit\":\"never begun\",\"peak_mb\":9}\n").unwrap();
        assert_eq!(
            targets(&p),
            Targets { on: None, ended: 2, ..Default::default() },
            "each ends once, only after its start"
        );
        // (Task #1567: for its end, the targets it said it failed on, once each, and those under
        // way: begun, neither ended nor failed, nor landing beside the next's work.)
        std::fs::write(&p, "{\"unit\":\"terrain-hi 6/1/1\",\"started\":1}\n{\"unit\":\"terrain-hi 6/1/1\",\"landing\":true}\n{\"unit\":\"terrain-hi 6/1/2\",\"started\":5}\n").unwrap();
        assert_eq!(targets(&p).open, ["terrain-hi 6/1/2"], "the one landing isn't under way");
        assert_eq!(targets(&p).on, Some(("terrain-hi 6/1/2".into(), 5)));
        std::fs::write(&p, "{\"unit\":\"6/1/1\",\"started\":1}\n{\"unit\":\"6/1/2\",\"started\":5}\n{\"unit\":\"6/1/1\",\"failed\":true}\n{\"unit\":\"6/1/1\",\"failed\":true}\n").unwrap();
        let t = targets(&p);
        assert_eq!((t.failed, t.open, t.ended), (vec!["6/1/1".to_string()], vec!["6/1/2".to_string()], 0));
        // Its fallbacks: between targets, or a step that notes no costs, the first target not
        // noted done; a job of no targets, its own key; else none.
        let done = d.path().join("done.txt");
        let mut w = Watch {
            costs: d.path().join("none.jsonl"),
            done: done.clone(),
            step: "pack".into(),
            targets: vec!["6/1/1".into(), "6/1/2".into()],
            ..Default::default()
        };
        assert_eq!(w.current().as_deref(), Some("pack 6/1/1"));
        std::fs::write(&done, "pack 6/1/1\n").unwrap();
        assert_eq!(w.current().as_deref(), Some("pack 6/1/2"));
        std::fs::write(&done, "pack 6/1/1\npack 6/1/2\n").unwrap();
        assert_eq!(w.current(), None);
        w.targets.clear();
        w.own_key = Some("osm-pass 2026-09-28".into());
        assert_eq!(w.current().as_deref(), Some("osm-pass 2026-09-28"));
        w.own_key = None;
        assert_eq!(w.current(), None);
    }

    /// Task #1091: a job's CPU time as sampled never falls, a process of it ending (its time gone
    /// from its processes' sum) or not: each sample adds what the sum rose since the last.
    #[test]
    fn a_jobs_cpu_time_never_falls_as_a_process_ends() {
        let mut w = Watch::default();
        w.note_cpu(5_000);
        w.note_cpu(9_000);
        assert_eq!(w.cpu_ns, Some(9_000));
        // (A process of 6_000 ends; the rest rose 1_000 meanwhile, missed: its rise is from 3_000.)
        w.note_cpu(4_000);
        assert_eq!(w.cpu_ns, Some(9_000), "never falls");
        w.note_cpu(7_000);
        assert_eq!(w.cpu_ns, Some(12_000));
    }

    /// A job's stops (frozen by either guard, paused) are timed whole, one begun and ended within a
    /// round too, and left out of how long it has been idle: one frozen over `IDLE_CPU_S` isn't
    /// idle, one let go on only for the time it ran.
    #[test]
    fn a_jobs_stopped_time_is_kept_and_left_out_of_its_idleness() {
        let s = Sampler::new(1);
        let ago = |secs: u64| std::time::Instant::now().checked_sub(std::time::Duration::from_secs(secs));
        let Some(old) = ago(1200) else { return };
        let d = std::time::Duration::from_secs;
        // (Last busy twenty minutes ago, with ten of them stopped.)
        s.watch(
            0,
            Watch { cpu_mark: Some((old, 0, 0)), stopped_total: d(600).as_nanos() as u64, ..Default::default() },
        );
        assert!(s.idle_for(0).is_some_and(|i| i >= d(600) && i < d(660)), "{:?}", s.idle_for(0));
        // Stopped now: the stop under way counts, so it is not idle longer for it.
        s.set_paused(0, true);
        let at = s.stopped_ns(0).unwrap();
        assert!(at >= d(600).as_nanos() as u64);
        std::thread::sleep(std::time::Duration::from_millis(30)); // (sleep ok: a stop is timed by the clock; the checks bound it only below)
        assert!(s.stopped_ns(0).unwrap() >= at + 30_000_000, "a stop under way is counted as it goes");
        s.set_paused(0, false);
        // A freeze begun and ended with nothing between is counted whole, once.
        assert!(s.freeze(0));
        std::thread::sleep(std::time::Duration::from_millis(30)); // (sleep ok: a stop is timed by the clock; the checks bound it only below)
        s.thaw(0);
        let total = s.stopped_ns(0).unwrap();
        assert!(total >= at + 30_000_000, "the freeze counted");
        assert_eq!(s.stopped_ns(0), Some(total), "stopped, ended: it stops growing");
        // Both guards at once count the time once.
        let t = std::time::Instant::now();
        s.hold_frozen(0, true, true);
        s.set_paused(0, true);
        std::thread::sleep(std::time::Duration::from_millis(30)); // (sleep ok: a stop is timed by the clock; the checks bound it only below)
        s.thaw(0);
        s.thaw_disk(0);
        s.set_paused(0, false);
        let both = s.stopped_ns(0).unwrap() - total;
        assert!(both >= 30_000_000 && both <= t.elapsed().as_nanos() as u64, "{both}");
    }

    #[test]
    fn floors_from_what_a_run_held_but_what_it_measured() {
        let w = Watch {
            step: "terrain".into(),
            targets: vec!["6/1/1".into(), "6/1/2".into()],
            seen: [("terrain 6/1/1".to_string(), 9000), ("terrain 6/1/2".to_string(), 7000)].into(),
            ..Default::default()
        };
        let v = crate::coord::cost_version("terrain");
        assert_eq!(
            w.floors(crate::agent::seam::for_tests(), &["terrain 6/1/2".to_string()]),
            [("terrain 6/1/1".to_string(), Floor { mb: 9000, alone: false, v })]
        );
        let w = Watch {
            step: "water".into(),
            targets: vec!["water".into()],
            seen: [("water water".to_string(), 33000)].into(),
            ..Default::default()
        };
        assert_eq!(
            w.floors(crate::agent::seam::for_tests(), &[]),
            [("water water".to_string(), Floor { mb: 33000, alone: true, v: crate::coord::cost_version("water") })]
        );
        assert_eq!((step_of_key("6/1/1"), step_of_key("terrain 6/1/1")), ("unit", "terrain"));
        // (A key of no space that isn't a z6 tile is no z6 tile's: task #849.)
        assert_eq!((step_of_key("gc"), step_of_key("3/1/1")), ("gc", "3/1/1"));
    }

    #[test]
    fn a_test_macs_reading_takes_no_swap_of_this_macs() {
        // (Task #1110: a test's Mac, 14 GB available with no job running, its jobs holding 15 GB,
        // the floor 2 GB, the brake off by its figures. This Mac's swap, growing meanwhile on a
        // loaded Mac, had put the brake on and frozen the job.)
        let s = Sampler::new(1);
        s.set(2 << 10, 16 << 10);
        s.set_test_idle(Some(14 << 10));
        s.watch(0, Watch { pgid: 0, ..Default::default() });
        s.set_test(Some(vec![Some(15 << 10)]), Some(false));
        for _ in 0..3 {
            s.tick();
        }
        // (No sample of this Mac's swap kept: one read would be, `swap_used` answering on a Mac.)
        assert!(s.inner.lock().unwrap().swap.is_empty());
        assert!(s.reading().is_some_and(|r| r.swap_grown_mb == 0 && !r.acts()) && !s.frozen(0), "{:?}", s.reading());
        // (A test's swap, set: kept, as this Mac's is with its own available.)
        s.set_test_mem(None, Some(100));
        s.tick();
        s.set_test_mem(None, Some(300));
        s.tick();
        assert_eq!(s.reading().map(|r| r.swap_grown_mb), Some(200));
    }

    #[test]
    fn the_sampler_keeps_the_most_held_per_target_and_freezes_only_in_trouble() {
        let d = tempfile::tempdir().unwrap();
        let s = Sampler::new(2);
        // (A 16 GB Mac, a 2 GB floor, 8 GB available.)
        s.set(2 << 10, 16 << 10);
        s.set_test_mem(Some(8 << 10), Some(0));
        s.write_to(d.path().join(LIVE));
        s.watch(
            0,
            Watch {
                pgid: 0,
                costs: d.path().join("c.jsonl"),
                done: d.path().join("d.txt"),
                step: "pack".into(),
                targets: vec!["6/1/1".into()],
                ..Default::default()
            },
        );
        s.set_test(Some(vec![Some(5000), None]), Some(false));
        s.tick();
        s.set_test(Some(vec![Some(3000), None]), Some(false));
        s.tick();
        assert_eq!(s.held(0), Some(3000));
        // Each sample written for the status, whatever the agent's loop waits on.
        let l = live(d.path()).unwrap();
        assert!(
            l.on && l.reading.is_some_and(|r| r.floor_mb == 2 << 10 && r.held_mb == 3000)
                && l.held_mb == [Some(3000), None]
                && l.frozen == [false, false],
            "{l:?}"
        );
        // Past the room alone (13 GB held, 1 GB available: 12 GB of room above the floor), the
        // brake off: not frozen.
        s.set_test_mem(Some(1 << 10), Some(0));
        s.set_test(Some(vec![Some(13 << 10), None]), Some(false));
        s.tick();
        assert!(!s.frozen(0));
        // The brake on: frozen, said.
        s.set_test(Some(vec![Some(13 << 10), None]), Some(true));
        s.tick();
        assert!(s.frozen(0) && s.take_froze().len() == 1);
        let w = s.unwatch(0).unwrap();
        assert_eq!(w.seen.get("pack 6/1/1"), Some(&(13 << 10)));
        // A new job in the slot (another process group) starts with nothing of the last's.
        s.watch(
            0,
            Watch {
                pgid: 7,
                costs: d.path().join("c2.jsonl"),
                done: d.path().join("d3.txt"),
                step: "pack".into(),
                targets: vec!["6/1/3".into()],
                ..Default::default()
            },
        );
        s.set_test(Some(vec![Some(100), None]), Some(false));
        s.tick();
        let w = s.unwatch(0).unwrap();
        assert!(!w.frozen && w.seen.get("pack 6/1/1").is_none() && w.seen.get("pack 6/1/3") == Some(&100));
        // The Mac's memory unknown: learning only.
        s.watch(
            1,
            Watch {
                pgid: 0,
                step: "pack".into(),
                targets: vec!["6/2/2".into()],
                done: d.path().join("d2.txt"),
                ..Default::default()
            },
        );
        s.set(2 << 10, 0);
        s.set_test(Some(vec![None, Some(50 << 10)]), Some(true));
        s.tick();
        assert!(!s.frozen(1) && s.unwatch(1).unwrap().seen.get("pack 6/2/2") == Some(&(50 << 10)));
    }

    /// A job's disk counted by its accessors' bytes and the top of its scratch folder, kept per
    /// target under way as its disk floor (with what its costs file notes), the disk's fall counting
    /// only while it runs alone; the disk guard, short of the room target, freezes the job growing
    /// fastest, once, and lets it go on when told.
    #[test]
    fn a_jobs_disk_is_counted_per_target_and_the_fastest_frozen_short_of_room() {
        let d = tempfile::tempdir().unwrap();
        let g: u64 = 1 << 30;
        let s = Sampler::new(2);
        s.set_disk(true, 30 * g, d.path());
        s.set_test(Some(vec![None, None]), Some(false));
        let costs = d.path().join("c.jsonl");
        std::fs::write(&costs, "{\"unit\":\"terrain 6/1/1\",\"started\":1}\n").unwrap();
        s.set_test_disk(Some(100 * g), None);
        s.watch(
            0,
            Watch {
                pgid: 0,
                costs: costs.clone(),
                done: d.path().join("d.txt"),
                step: "terrain".into(),
                targets: vec!["6/1/1".into(), "6/1/2".into()],
                ..Default::default()
            },
        );
        // Alone: its accessors wrote 2 GB, the disk fell 5 GB (outside programs'): 5 GB its target's.
        s.set_test_disk(Some(95 * g), Some(vec![Some(2 * g), None]));
        s.tick();
        // The next target: what its accessors wrote since it began.
        std::fs::write(&costs, "{\"unit\":\"terrain 6/1/1\",\"started\":1}\n{\"unit\":\"terrain 6/1/1\",\"peak_mb\":900,\"secs\":3,\"disk_mb\":6144}\n{\"unit\":\"terrain 6/1/2\",\"started\":4}\n").unwrap();
        s.set_test_disk(Some(95 * g), Some(vec![Some(2 * g), None]));
        s.tick();
        // A second job beside: the fall no longer counts for either.
        s.watch(
            1,
            Watch {
                pgid: 1,
                costs: d.path().join("c2.jsonl"),
                done: d.path().join("d2.txt"),
                step: "pack".into(),
                targets: vec!["6/2/2".into()],
                ..Default::default()
            },
        );
        s.set_test_disk(Some(60 * g), Some(vec![Some(3 * g), Some(g / 2)]));
        s.tick();
        assert_eq!(s.disk_now(0), Some(3 * g));
        assert!(!s.disk_frozen(0) && !s.disk_frozen(1));
        // Short of the target by less than its slack (a job just let in at it): none frozen.
        s.set_test_disk(Some(30 * g - disk_slack(30 * g) / 2), Some(vec![Some(3 * g), Some(g / 2)]));
        s.tick();
        assert!(!s.disk_frozen(0) && !s.disk_frozen(1));
        // Short of the target: the job growing fastest frozen (slot 0, 1 GB against half a GB).
        s.set_test_disk(Some(20 * g), Some(vec![Some(4 * g), Some(g)]));
        s.tick();
        assert!(s.disk_frozen(0) && !s.disk_frozen(1));
        assert!(s.take_froze().iter().any(|(_, w)| w.contains("grew fastest")));
        // Once: none other frozen while it is, while the disk keeps half the target.
        s.set_test_disk(Some(18 * g), Some(vec![Some(4 * g), Some(2 * g)]));
        s.tick();
        assert!(!s.disk_frozen(1));
        // The other filling it meanwhile, past half the target: frozen too, said.
        s.set_test_disk(Some(10 * g), Some(vec![Some(4 * g), Some(3 * g)]));
        s.tick();
        assert!(s.disk_frozen(1) && s.take_froze().iter().any(|(_, w)| w.contains("too")));
        assert!(s.thaw_disk(1));
        assert!(s.thaw_disk(0) && !s.disk_frozen(0));
        let w = s.unwatch(0).unwrap();
        let floors: BTreeMap<String, u64> = w.disk_floors().into_iter().collect();
        assert_eq!(floors.get("terrain 6/1/1"), Some(&6144), "its costs file's, past the 5 GB fall: {floors:?}");
        assert_eq!(floors.get("terrain 6/1/2"), Some(&2048), "what its accessors wrote since it began: {floors:?}");
        // The guard off: nothing frozen, the counts learned all the same.
        s.set_disk(false, 30 * g, d.path());
        s.set_test_disk(Some(g), Some(vec![None, Some(5 * g)]));
        s.tick();
        assert!(!s.disk_frozen(1) && s.unwatch(1).unwrap().disk_floors() == [("pack 6/2/2".to_string(), 5120)]);
        // The allocated bytes at the top of a folder, not its subfolders'.
        std::fs::write(d.path().join("top.bin"), vec![1u8; 1 << 20]).unwrap();
        std::fs::create_dir_all(d.path().join("sub")).unwrap();
        std::fs::write(d.path().join("sub/deep.bin"), vec![1u8; 4 << 20]).unwrap();
        let top = top_bytes(d.path());
        assert!(top >= 1 << 20 && top < 4 << 20, "{top}");
    }

    /// The disk guard's threshold is the owner's room target alone (task #421): with a 20 GB
    /// target it fires short of 20 GB (less its slack), whatever else is free; with none (0) only
    /// at a full disk, no hidden floor.
    #[test]
    fn the_disk_guard_fires_at_the_room_target_and_with_none_at_a_full_disk() {
        let d = tempfile::tempdir().unwrap();
        let g: u64 = 1 << 30;
        assert_eq!((disk_short_of(30 * g), disk_short_of(0)), (29 * g, 1));
        let watch = |s: &Sampler| {
            s.set_test(Some(vec![None]), Some(false));
            s.set_test_disk(Some(100 * g), None);
            s.watch(0, Watch { pgid: 0, costs: d.path().join("c.jsonl"), step: "pack".into(), ..Default::default() });
        };
        let s = Sampler::new(1);
        s.set_disk(true, 20 * g, d.path());
        watch(&s);
        s.set_test_disk(Some(20 * g), Some(vec![Some(g)]));
        s.tick();
        assert!(!s.disk_frozen(0), "at the target: not frozen");
        s.set_test_disk(Some(19 * g), Some(vec![Some(2 * g)]));
        s.tick();
        assert!(s.disk_frozen(0), "short of the target past its slack: frozen");
        assert!(s.take_froze().iter().any(|(_, w)| w.contains("20 GB room target")));
        let s = Sampler::new(1);
        s.set_disk(true, 0, d.path());
        watch(&s);
        s.set_test_disk(Some(g / 4), Some(vec![Some(g)]));
        s.tick();
        assert!(!s.disk_frozen(0), "no target, a byte free: not frozen");
        s.set_test_disk(Some(0), Some(vec![Some(2 * g)]));
        s.tick();
        assert!(s.disk_frozen(0), "no target, the disk full: frozen");
    }
}
