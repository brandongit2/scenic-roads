//! GC's queue on the lead (docs/storage.md, GC), the queue itself
//! store::map::gc. The lead queues each content name as it stops being held: a batch of the map's
//! log frees it (`Batch::freed`, told by the log's writer, super::publish), or a save of the
//! records drops it (the manifest's names and the pending uploads': `records`), while the other
//! holder doesn't name it; the orphan sweep queues what it finds on the NAS that nothing holds
//! (crate::agent::gc). A name named again leaves the queue. A queued name is **due** when
//! every client's cursor heard within `CURSOR_TTL_S` (6 h) is at or past the `seq` it was freed at, `GRACE_S` has passed since,
//! every live lease was granted after it, the records have been seen and no holder names it.
//!
//! The queue lives beside the map's log, in the lead's `maplog/` (store::map::gc::FILE), so it
//! survives a lead restart. A lead disk lost loses it: what it held is found again by the orphan
//! sweep, as are names dropped while no lead ran.
//!
//! The `gc` job takes the due names in chunks through the lead's coordinator (crate::agent::gc,
//! `/gc/chunk`): each chunk marked deleted, the newest lease granted then theirs, before any of it
//! goes; then removed, and said gone (`/gc/gone`). A chunk told and not said gone (the job killed)
//! is the next chunk's first, told again. What's marked, being removed or gone, is what the merge
//! refuses (`refusal`): a hand-off bringing a name being removed, or one deleted after its lease
//! was granted (its job may have found the file on the NAS before it went, and reused it); its
//! targets are done again. A hand-off the merge takes holds the names it brings (its changes, its
//! uploads and the files it reused: buildstore::handoff::Handoff::reused) from every chunk until the
//! records after it are seen.

use crate::pool::journal::Entry;
use crate::pool::records::Records;
use jobrt::jobid::JobId;
pub use store::map::gc::{GcQueue, Holders, Holding, Queued, Refused, CURSOR_TTL_S, FILE, GRACE_S};

/// The notice's `what` for what holds GC's queue (`holding_words`; crate::agent::plan's gc_work).
pub const HELD: &str = "GC's queue";

/// What holds GC's queued names none of which is due (`GcQueue::holding`), in words for the
/// status's waiting line (task #1136): each holder and the names it keeps, the most first, times
/// in UTC. None when nothing is queued.
pub fn holding_words(h: &Holding) -> Option<String> {
    if h.queued == 0 {
        return None;
    }
    let at = |t: u64| {
        let d = jobrt::timings::day_of(std::time::UNIX_EPOCH + std::time::Duration::from_secs(t));
        format!("{d} {:02}:{:02}Z", t % 86400 / 3600, t % 3600 / 60)
    };
    let n = super::progress::grouped;
    let of = |k: usize| if k == h.queued { "all".to_string() } else { n(k) };
    let mut by: Vec<(usize, String)> = Vec::new();
    if h.records_unseen {
        by.push((h.queued, "the build's records, not yet seen since the lead started".into()));
    }
    for (name, c, k) in &h.cursors {
        by.push((*k, format!("{name}'s cursor at seq {}, last heard {} ({} of them)", c.seq, at(c.heard), of(*k))));
    }
    if let Some(t) = h.lease_from.filter(|_| h.lease > 0) {
        by.push((h.lease, format!("a live lease from {} ({} of them)", at(t), of(h.lease))));
    }
    if h.grace > 0 {
        let ends = h.grace_ends.map(|e| format!(", the first out of it at {}", at(e))).unwrap_or_default();
        by.push((h.grace, format!("their hour's grace ({} of them{ends})", of(h.grace))));
    }
    if h.not_taken > 0 {
        by.push((
            h.not_taken,
            format!("a pass in progress, whose sources no chunk takes yet ({} of them)", of(h.not_taken)),
        ));
    }
    by.sort_by_key(|(k, _)| std::cmp::Reverse(*k));
    let s = if h.queued == 1 { "" } else { "s" };
    let held: Vec<String> = by.into_iter().map(|(_, w)| w).collect();
    Some(format!("{} name{s} queued, none due: held by {}", n(h.queued), held.join("; ")))
}

/// A job id as the queue keeps it (its lease order).
pub fn lease(l: JobId) -> store::map::gc::Lease {
    store::map::gc::Lease { epoch: l.epoch, n: l.n }
}

/// The queue told of records `r` as saved (at `now`).
pub fn records(q: &GcQueue, r: &Records, now: u64) {
    q.records((r.epoch, r.seq), r.manifest.values().chain(r.pending.iter()), now);
}

/// Why the merge refuses journal entry `e` (at `now`): a content name it brings (a change, an
/// upload, a file it reused) is being removed, or was deleted after its lease was granted. None:
/// it may merge, and its names are held until the records after it are seen.
pub fn refusal(q: &GcQueue, e: &Entry, now: u64) -> Option<String> {
    let h = &e.handoff;
    let names = h.changes.values().flatten().chain(h.pending.iter()).chain(h.reused.iter());
    Some(match q.bringing(names, lease(e.job), now)? {
        Refused::Deleted(n, at) => format!(
            "{n} was removed from the NAS by GC (told at {at}, before it went) after its lease {} was granted (its job may have found it there): its targets are done again",
            e.job
        ),
        Refused::Removing(n) => format!(
            "{n} is being removed from the NAS by GC (told, not yet gone), and lease {}'s job found it there: its targets are done again",
            e.job
        ),
    })
}

#[cfg(test)]
mod tests;
