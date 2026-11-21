//! Every step to every member (docs/pool.md §7.2, §7.7), always on in
//! the pool (`state/pool/every-step` is no longer read).
//!
//! - **Every step of the plan offered** (`offered`): the lead's coordinator offers its members the
//!   plan's steps, not only the shared ones (the map tiles' `pack` and `lo` among them; each Mac's
//!   saves reach the records only through the journal, so a member's are merged as any). Kept to
//!   the lead: its duties (`LEAD_ONLY`: the catalogues, a prune, the 3D buildings' sources', the elevation pyramids' and the OSM planet's fetches),
//!   the steps that keep the pass's answers (the agent seeds them as it starts), and the worldwide
//!   steps (one target, the world: the roads' index, the rail stops, the ferries, the world's roots,
//!   the landmarks' and overlays' draws, the rail chain, the depth's water digests; the pass's own), whose
//!   inputs aren't followed onto a member's Mac.
//! - **By the measures** (crate::coord's `pick_every`): a member offered a target only when its
//!   measured memory and disk fit what the member spares; a cold start (a step none of whose
//!   targets has run) only to the member with the most room, the lead's own counted, alone; a job's
//!   targets as many as fit the batch length by their measured times (crate::coord::sched::Sched::batch_len); a
//!   contiguous run of the plan, from its front or just after the member's last.
//! - What another member builds is the lead's coordinator's leases alone.
//! - **Every job by grant** (`grants`): the lead's own agent asks its coordinator for work as any
//!   member does (crate::coord::Coordinator::ask_own), its jobs packed by the same measures. The
//!   steps kept to the lead (`LEAD_ONLY`, the answer-keeping steps, the worldwide steps: those not
//!   `offered`) and the lead's own planned jobs are granted to the current lead's member alone, but
//!   a portable step's (`PORTABLE`), granted by fit to any member whose ask names it.
//! - **Portable own jobs** (`PORTABLE`, docs/pool.md §7.10): a job of the lead's plan, offered
//!   whole (crate::coord::Offer::job) with the arguments its plan chose that aren't a Mac's
//!   (crate::coord::Offer::args), which every Mac builds its command from by one function
//!   (crate::agent::job_cmd), the lead's own run too.

use super::seam::Plan;
use serde::{Deserialize, Serialize};

/// The steps kept to the lead: the catalogues and prune (their gates:
/// crate::agent's catalogue and sweep), the 3D buildings' sources' fetch, the elevation
/// pyramids' and the OSM planet's (written outside the records, under `sources/`: one Mac's fetcher
/// holds a host to its limit, buildstore::fetch), and its duties outside the plan (the OSM pass, offered only to the Mac holding
/// its progress: crate::agent::resume; GC, a redo (crate::agent::redo), the backup, the input checks).
pub const LEAD_ONLY: [&str; 12] = [
    store::catalogue::NAME,
    store::catalogue::HELD_NAME,
    "prune",
    "bld-fetch",
    "pyramids-fill",
    "planet-fetch",
    "osm-pass",
    "gc",
    "redo",
    "backup",
    "inputs",
    "regions-extract",
];

/// The steps whose own planned jobs any Mac may run, granted by fit (docs/pool.md §7.10): the
/// names and the timetables to do, which write into the inputs folders' `todo/` outside the
/// records, one writer at a time by their folders' leases (inputs::inputs::Todo), their plans'
/// arguments carried by the grant (crate::coord::Offer::args).
pub const PORTABLE: [&str; 2] = ["names-todo", "timetables-todo"];

/// Whether `step`'s own planned jobs are any Mac's (`PORTABLE`).
pub fn portable(step: &str) -> bool {
    PORTABLE.contains(&step)
}

/// Whether the lead offers its members `step`'s targets: a step of the steps
/// table of targets by tile (not a worldwide one: `names_target` of its name, a run alone, the
/// spoken languages) that isn't the lead's (`LEAD_ONLY`), a portable own job's (`PORTABLE`: offered
/// whole, as the lead's planned job) nor keeps the pass's answers (crate::agent::steps::ANSWERED),
/// the shared steps among them.
pub fn offered(the_plan: &dyn Plan, step: &str) -> bool {
    the_plan.is_step(step)
        && !LEAD_ONLY.contains(&step)
        && !portable(step)
        && !the_plan.answered(step)
        && names_target(step)
        && !the_plan.alone(step)
        && step != "spoken"
}

/// Which Mac runs a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    /// The lead alone.
    Lead,
    /// Any member whose measured room fits (crate::agent::every).
    Any,
}

/// Which Mac runs `step`: any member the lead offers it to (crate::agent::every) or grants its
/// portable own jobs to (`PORTABLE`), else the lead.
pub fn place(the_plan: &dyn Plan, step: &str) -> Place {
    if offered(the_plan, step) || portable(step) {
        Place::Any
    } else {
        Place::Lead
    }
}

/// The authority rule: whether work of `step` may be granted to the asker, `lead` when it's the
/// current lead's member (its own agent's ask, in process). The lead's own planned job (`own`) goes
/// to the lead alone but a portable step's (`PORTABLE`), any member's; a step's targets offered to
/// every member (`offered`) to any member; any other to the lead alone.
pub fn grants(the_plan: &dyn Plan, step: &str, own: bool, lead: bool) -> bool {
    lead || if own { portable(step) } else { offered(the_plan, step) }
}

/// Whether a job's command names target `t` (a step's worldwide target, its own name or a world
/// root, isn't named: its step's job does the whole world), the lead's own jobs' and a member's
/// alike.
pub fn names_target(t: &str) -> bool {
    !matches!(
        t,
        store::catalogue::NAME
            | "items"
            | "marks"
            | "roadunits"
            | "stations"
            | "ferries"
            | "heritage-sites"
            | "heritage"
            | "overlays"
            | "rail-feeds"
            | "rail"
            | "bld-fetch"
            | "terrain-water"
    ) && !t.ends_with("-root")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_step_but_the_leads_and_the_answers_is_offered() {
        for s in ["pack", "lo", "terrain-lo", "slope-lo", "trees-lo", "bldfield-lo"] {
            assert!(offered(crate::agent::seam::for_tests(), s), "{s}");
        }
        for s in crate::agent::seam::for_tests().shared().iter().copied() {
            assert!(offered(crate::agent::seam::for_tests(), s), "{s}");
        }
        for s in [
            "catalog",
            "catalog-held",
            "prune",
            "bld-fetch",
            "pyramids-fill",
            "planet-fetch",
            "osm-pass",
            "gc",
            "inputs",
            "items",
            "heritage",
            "heritage-sites",
            "tail",
            "roadunits",
            "stations",
            "ferries",
            "terrain-root",
            "slope-root",
            "marks",
            "overlays",
            "rail",
            "rail-feeds",
            "terrain-water",
            "water",
            "labels",
            "spoken",
            "a step of a newer app",
        ] {
            assert!(!offered(crate::agent::seam::for_tests(), s), "{s}");
        }
    }

    #[test]
    fn the_leads_steps_and_own_jobs_are_granted_to_the_lead_alone() {
        for s in ["catalog", "bld-fetch", "osm-pass", "gc", "items", "heritage", "roadunits", "terrain-root"] {
            assert!(
                grants(crate::agent::seam::for_tests(), s, true, true)
                    && grants(crate::agent::seam::for_tests(), s, false, true),
                "{s}"
            );
            assert!(
                !grants(crate::agent::seam::for_tests(), s, false, false)
                    && !grants(crate::agent::seam::for_tests(), s, true, false),
                "{s}"
            );
        }
        for s in ["pack", "lo", "slope", "unit"] {
            assert!(
                grants(crate::agent::seam::for_tests(), s, false, true)
                    && grants(crate::agent::seam::for_tests(), s, false, false),
                "{s}"
            );
            assert!(!grants(crate::agent::seam::for_tests(), s, true, false), "{s}");
        }
        // (A portable step's own job, any member's; its targets are never offered.)
        for s in PORTABLE {
            assert!(!offered(crate::agent::seam::for_tests(), s), "{s}");
            assert!(grants(crate::agent::seam::for_tests(), s, true, false), "{s}");
            assert!(!grants(crate::agent::seam::for_tests(), s, false, false), "{s}");
            assert_eq!(place(crate::agent::seam::for_tests(), s), Place::Any, "{s}");
        }
    }

    #[test]
    fn worldwide_targets_are_not_named() {
        assert!(names_target("6/1/2") && names_target("3/2/2"));
        assert!(!names_target("roadunits") && !names_target("terrain-root") && !names_target("slope-root"));
    }
}
