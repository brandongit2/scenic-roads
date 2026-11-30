# The agent in parts

**Built (task #871, steps 0–7 of §7; the pool part's HTTP, §4.6, by #878; the roles' parts, §9,
by #882).** This doc
says how the build agent's single serial loop (`crate::agent::Agent::run` and `step`,
crates/agentcore/src/agent/mod.rs, as it was) became independent parts, each split by what it waits
on; docs/pool.md §7.8 and §11 and docs/building.md §2 say the same as built. §1 and the parts
marked *today* describe main at e3fa1d53, before the split; §4's *Built* notes say what is.

## 1. The problem

*Today* one thread runs every duty in order (`step`'s `nasread::phase` names), then waits 2 or 20 s:

| Phase | Waits on | Seen |
|---|---|---|
| the NAS's mount, heal | the kernel's SMB mount and probe (no deadline) | 70 s – 17 min stalls |
| this Mac's settings | local files | fast |
| the pool's switch, live view | NAS switches (`nasread`, 20 s) | |
| the pause and hold (`sync_pause`, `sync_hold`) | NAS switches, local asks | a Pause ~5 min to show |
| the running jobs (`tend`, cancels, guards) | child processes, local disk | fast |
| the pool's step, the coordinator's contact, the outbox | the NAS (records, the declaration) | |
| the gate, the plan, the grants (lead) | the NAS records, the CPU | plan 15–100+ s |
| the caches | local disk (already a thread) | |
| the checklist and counts | the manifest and outlines on the NAS, the CPU | 10–105 s a pass on the M4 (30 Oct) |
| the heartbeat | the NAS write (`nasread` Writes pool) | |

So a fast urgent duty (pause, resume, heartbeat, status, a cancel) waits behind every slow one. The
watchdog's kept beat (§7.8, `nasread::BEATING`, `KEEP_EVERY`) papers over the heartbeat's part of
this: it rewrites the last content with a new time. It is a symptom fix; this design removes the
cause, and with it the kept beat.

Already off the loop *today*: the forecast (`forecast`), the phase sums, region sync, the members'
upcoming hints, the memory sampler (`memguard`), the live measures (`live`), the pool driver's
ticks (`membership::Ticker`), the caches' clears (`caches_task`), and
this Mac's own hold asks (`asks`, #846). Each is a thread with its own ad-hoc sharing (an `Arc`
of `Mutex`es, an atomic, a `JoinHandle` polled). The design gives them one shape.

## 2. The parts

Six parts, each a thread (or a small pool) owning its state outright. They share nothing mutable;
they talk only by the named channels and snapshots of §3.

| Part | Owns | Waits on | Period / trigger |
|---|---|---|---|
| **control** | this Mac's hold, the quit ask, cancels, retries, redos, the owner's settings (room target, in-use share, memory floor) | the agent's HTTP endpoint and a watcher on the agent's folder | each request, at once |
| **beat** | the status document and its writes (local copy, NAS / lead) | a steady timer, and `Changed` events | every 10 s, and at once on a state change |
| **nas** | the mount, its health (`heal`); every NAS call of the agent is a store::deadline call (`nasread`'s too, #1141) | the share, under deadlines | requests from other parts; mount probe every 20 s |
| **dsm** | this Mac's stale SMB sessions on the NAS, dropped through DSM's web API (`agent::dsm`, docs/macs.md) | DSM, 10 s a request | the loop's asks: the start, leaving home, the share on the LAN name again after Tailscale, the heal's remount; one that didn't reach DSM again each minute for 30 min |
| **jobs** | the slots, their child processes, leases held, the memory and disk guards | children's exits, control's orders, grants | each child event, and every 2 s |
| **plan** (lead only) | the plan, the offers, the grants, the gate, the checklist and counts | the records snapshot, the CPU | triggered by changes (§4.4); a 5-min fallback |
| **pool** | the pool driver: the declaration, the lead's records and merges, the pool heartbeat | the lead's answers (by **beat**); on the lead, the NAS through **nas** | the round's step about every 20 s, its own thread's (`membership::Ticker`) after 25 s without one |

The existing side threads (forecast, phase sums, region sync, hints, sampler, live, caches) become
workers of **plan** or **jobs** with the same in/out shape: a request in, a snapshot out.

`run` keeps only: start the parts, wait for `STOP`, a quit that is due, an update that is due or a
restart (`restart_now`), then stop them in order (§5.3).

## 3. Sharing: channels and snapshots

Two kinds of link, both named types in a new `agent::bus` module:

- **Channels** (`std::sync::mpsc`, one consumer): orders and events. Each carries a typed message:
  `ControlMsg` (hold set, quit, cancel, retry, setting changed) into **jobs** and **beat**;
  `JobEvent` (started, ended, paused, given back) into **plan** and **beat**; `Grant` from **plan**
  into **jobs**; `NasReq` into **nas**, answered on a reply channel with a deadline.
- **Snapshots** (`bus::Snap<T>`: an `Arc<T>` swapped whole under a lock held only for the swap, and
  a generation counter): state one part writes and others read. `Conditions` (power, NAS up, home,
  idle; written by **nas** and a power sampler), `JobsView` (the slots as **jobs** last saw them),
  `HoldView` (from **control**), `PlanView` (offers, regions, checklist; from **plan**), `PoolView`
  (from **pool**). A reader takes the `Arc` and works on it with no lock held; nothing reads a
  half-written state.

The rule: a part's own state is `&mut` inside its thread; anything another part needs it publishes
as a snapshot or sends as a message. No `Mutex` on shared state outside `bus`. A test
(crates/pipeline/tests/no_shared_mutex.rs, a scan of `agent/` for `Mutex<` outside `bus` and
`nasread` (its streaks and phases); *built*) holds the rule: the files not yet split keep the count they have,
listed, and the list only shrinks (a file with fewer fails it too).

## 4. Each part

### 4.1 control

**Takes requests** from two sources, both taken up at once:

1. The agent's HTTP endpoint: the coordinator's server already serves `/api/act`, `/work/cancel`,
   `/api/redo` and `/api/settings` (a member's broker or viewer `/api/settings` alone); it gains this Mac's hold and quit
   and posts each to **control**'s channel instead of writing a file for the loop to read. The menu
   bar and `scenic pause --here` post to it over localhost.
2. A file watcher (FSEvents on the agent's folder, kqueue fallback) for the file asks
   (`crate::control::request`, `request_cancel`, `cancel-requests/`, the settings files), for older
   CLIs and the case where the endpoint isn't up. Each event reads the file once. A 2-s stat sweep
   stays as the watcher's backstop (FSEvents can coalesce or drop).

This replaces `asks`' 250-ms poll and the loop's `sync_hold`, `adopt_hold`, `hold_asked_anew`,
`quit_ask` polls, `tend_cancels`' folder reads and the settings block at the top of `step`.

**Owns:** the hold (`HoldState`, the later `at` winning, as today), the quit ask, settings. It
answers each ask (`control::answer_hold`) as soon as it is applied, and sends `ControlMsg` to
**jobs** (drain / resume / stop / cancel) and `Changed` to **beat**.

**Another member's hold** goes to the lead (`/pool/hold`, docs/coordination.md §5), queued on
this Mac's disk and sent with its beat; this Mac's own comes back in the beat's answer.

**Failure:** a request it can't parse is answered with the error at once (HTTP 400, or the answer
file). It never touches the NAS itself, so it can't hang on one. The page and menu see the answer
within a second; the hold's stage (asked, pausing, paused, resuming) comes from **beat**.

### 4.2 beat

**Owns** the status document (`Status`) and its writing. It composes it from the latest snapshots
(`Conditions`, `JobsView`, `HoldView`, `PlanView`, `PoolView`), each with its own age, and writes it:

- every 10 s on a steady timer, whatever the others are doing;
- at once (debounced 200 ms) on a `Changed` from **control** or a `JobEvent`.

It is written directly, on this Mac's disk alone. A member's goes to the lead in its beat
(`POST /pool/beat`, by a poster thread of its own that takes the newest each time it's free); the
lead's is asked of its coordinator by other Macs (`/pool/view`; no copy on the NAS, task #1119).

**The BEATING rule, kept as an ordering by construction.** Today `nasread::BEATING` is a lock the
loop holds from its `say` to its writes, so the asks thread's or the watchdog's rewrite never lands
after a newer one. In parts, **beat** is the only writer of the status: one thread, writes in
order, each a whole document from snapshots at least as new as the last. A later state can't be
overwritten by an earlier one because there is no second writer. The hold's say (`Status::say`)
reads `HoldView`, which **control** publishes before it sends `Changed`, so a beat triggered by an
ask always carries it.

**Staleness instead of a kept beat.** Each section of the status carries its snapshot's age
(`plan_age_s`, `jobs_age_s`, `nas_age_s`). The heartbeat's time says the agent is alive; a section's
age says that part is slow. The page and menu show a part whose snapshot is older than its period
×3 as "planning slow (2 min)", "NAS not answering (since 14:02)", rather than the whole Mac going
out of touch. `OUT_OF_TOUCH_S` keeps meaning what it says: **beat** itself hasn't written. *Done for the loop as a
whole (task #899):* the status's `loop_age_s`, its threshold `loop_stuck_s` (`beat::LOOP_STUCK`,
the one constant the plan's stall log goes by too) and, past it, `loop_phase`; the page and the menu show "loop stuck 6 min, in <phase>". Since step 6 the age is the older of the round's view and a plan running (`plan::Handle::running`, read by the beat), the phase the round's or "the plan: <its phase>".

**Failure:** a shared write that times out is logged once (as `nasread` does) and the next tick
tries again; the local copy and the endpoint's `/status` are always current. A Mac whose shared
writes fail shows on the lead's page as "status not reaching the NAS" from the beat's age there.

### 4.3 nas

*Built (step 4):* `agent::nas` owns the mount: finding the share's folder, mounting it (every 5 min
at most), probing it (`answers`), the LAN remount when home again (`nas::Req::Lan`) and the
self-heal's remount (`nas::Req::Remount`, under the pool's lock taken when free, a minute at most),
on a thread of its own (looking every 20 s and at each ask). Each look (find, mount, probe) runs on
a worker waited for 30 s (`nas::deadline`); past it the worker is left to the kernel, no second look
starts while it hangs, and the view (`Snap<NasView>`: the root, `Up`, `Away` or `Stuck { since }`)
says it. The loop's `root` only reads that view, so a hung mount holds neither the loop, control nor
the beat: the round says "the NAS is mounting (stuck since …): only work on the NAS waits" (a
`Waiting` the page and status show), and only work that needs the NAS waits (`Needs { nas: true }`
jobs don't start and are paused per today's rules, the plan and the pool step have no root). In
line before its thread runs (a single loop's, a dry run's, the tests'), each `root` one look under
the same deadline. `nasread`'s calls (its reads, writes and the pool's `Deadlined`: docs/pool.md
§7.8) are store::deadline calls, each under its deadline, as every other NAS call of the agent is
(docs/nas-access.md §6).

The planner's keys (`planning_keys`: `pool::records::Keys::load_with`) are read under
`nasread::with_big`, 5 min. The rest of **plan**'s and **pool**'s calls (`out::read_record` outside
the keys, `inputs::read_report`, the helpers' listing, the coordinator's contact publish and
unpublish, GC's reads, the caches' clears) are each within their root's deadline, so a hang there
costs that work a deadline a call, not the beat or control.

**Failure:** shown as the round's "the NAS is mounting (stuck since …)" while a look hangs.
Planned: the view on the page's machine card and the menu's NAS line (`up`, `slow`, `stuck since`,
`healing`).

### 4.4 plan (the lead's)

**Owns** the plan (`planned`), offers to the coordinator (`offer_plan`), the grants
(`lead_grants`), the gate (`tend_gate`), redos, the checklist with each plan (`checklist`: its regions' steps the plan's,
`seam::Planned::checklist`) and the regions' counts with each plan (`seam::Planned::built`), and its workers (forecast, phase sums, region sync, hints).

**Triggered by changes, not passes.** It runs when one of these arrives and coalesces bursts
(at most one plan running, one queued):

- a `JobEvent::Ended` (any member's, through the coordinator or **pool**);
- the records' generation changed (the hand-offs' merge, `plan_seen`'s inputs);
- an input or region edit's hold ended (`edit_held`), a gate ask, a redo;
- a timed wait in the plan ran out (`plan_due`'s timers become one deadline the part sleeps to);
- a 5-min fallback.

What granting reads (`plan::Granting`: the coordinator's `lease_gen`, the build's pause, the
placement switch, the pool's gates) is not among them: a change to it filters the last plan's work
again ("its jobs", `plan::refilter_due`, #880 step 2), not `build::plan`. Each plan's log line says
why it was made, and for a change of what it depends on, which parts of `plan_seen` changed
(`plan::Seen`); each filtering's line says what granting read changed.

Granting is fast and separate from planning: a free slot's ask (from **jobs** here, or a member's
by HTTP) is answered from the last `PlanView` at once, not after the next plan. Today's `may_pack`
and `try_pooled` collapse into that.

**Readiness (#879).** When docs/readiness.md lands, **plan** calls its one readiness function over
the records snapshot; the forecast and the page read the same function's answer from `PlanView`
instead of their own copies. This design adds no readiness logic of its own.

**Failure:** a plan that errs keeps the last `PlanView` (its age grows; the page says "plan
failed at 14:05: <error>", which `planned`'s error says today in the log only). A plan past 5 min is
logged with its phase (the watchdog's sample, kept for this part only). Grants go on from the last
plan meanwhile.

*Built (step 6):* `agent::plan`: the `Planner` owns the plan, its offers, the gate (the lead's;
a member's asks go to the lead, `Agent::tell_gate`), the redos, the checklist, the regions' states
and steps, the forecast's and the build page's regions' workers and the map updates' record, on a
thread of its own (in line for a single round, a dry run's, the tests'). **jobs**' round tells it
its side each round (`plan::Inputs`: a copy of the slots, the memory, the pause, the pool's view,
the switches; a job's end kicks a plan) and reads its last `PlanView` (numbered `n`). It plans when
`why_plan` says: kicked (a job's end, a gate ask), none yet, the digest (`plan_seen`, looked at
every 5 s) changed, a timed wait ended, or the 5-min fallback; but no change is taken up sooner
after a plan ended than that plan took (plans take 10-18 s on the Mac mini and jobs end faster on a
busy pool: the plan holds half a core at most). The round grants from the last plan
at once (`Agent::lead_grants`; `may_pack`'s check is the grants' own, `takes_more`), each grant
carrying the plan's number (`coord::Grant::plan`, serde-defaulted for a mixed rollout); a cancel
notes the newest plan's number per target (`cancels_at`; a plan is numbered as it starts,
`Handle::newest_n`), and a grant from a plan no newer is dropped (§5.4). That check is the
member's second guard: it knows only the plan numbers it has seen, and a lead plan begun before the
cancel can reach it later with a higher one. The lead's coordinator is the first: told of a cancel
(`coord::cancel_in`), it notes the target at the newest plan's number, the running one included
(`Coordinator::plan_started`), and never below the time in ms (`coord::lease::Cancelled`), drops it
from the offers standing, and leaves it out of every later offer of a plan no newer
(`Leases::unoffered`); a newer plan's offers forget it. The notes are saved with the leases in
the lead's store, so a restarted lead keeps them while they matter. Numbers are at least the
time in ms (`plan::next_n`), so a lead started again, or moved to another Mac by hand, numbers past every
plan before it and an old cancel drops none of its grants. A plan past `beat::LOOP_STUCK` is logged with its phase and sampled once
(`plan::Handle::stalled`), and the status says so. The forecast's files for the NAS come back on a
channel (`plan::Out`) for the lead's pool step. Not done: a plan's errors stay waiting lines (`plan`
returns jobs, not a result); the pool's own run is still locked by the pool's ops (`membership::try_lock`:
`lost_lead`, the broker made on the run, the page's acts, the members' clock).

### 4.5 jobs

**Owns** the slots (`slots`, `Slot`, records, `save_hands`, `adopt_jobs`, `hand_over_jobs`), the
child processes, their leases (`keep_own`), cancels, the ramp, and the memory and disk guards.

It wakes on a child's exit (a reaper thread sends `JobEvent`), a `ControlMsg`, a `Grant`, a
`Conditions` change (power, NAS) and a 2-s timer for the guards. A drain is sent to a job's channel
the moment the hold arrives (as `asks` does today), and the job's stop and give-back follow as
today's `tend`. Every writer of a job's channel (**control**'s hold, the loop's drains, its "run"
at a start, a take-over and a drain's end) tells it through `control::tell`, and every reader (the
job's `control::draining`, the loop's `told_drain`) reads it through `control::said` or the job's
listener, so its framing is one helper's (task #957): a say a line, newline-ended (`control::Say`);
the agent's channel a file replaced whole with its latest say, so a job reads one say whole, never
part of one; a fifo a test holds a job with is read in order, a say a safe point, several brought by
one read each heard, one split across reads waited out. A job's threads file (its threads now:
the loop's start of a job and its live control's changes, `tend_threads`) is written the same way,
replaced whole through one helper, `control::grant`, so a reader (`control::granted` as a target
begins, a paced job's every second) never meets it emptied (docs/pool.md §7.1, Threads controlled
live).

**Failure:** a job's own failures are unchanged (backoff, retries). A give-back whose hand-off
needs the NAS is queued in **nas** (the outbox, `held_entries`) and retried; the slot is free for
local work meanwhile.

*Built (step 5), a first slice:* `agent::slots`, **jobs**' own thread, ticking every 100 ms on what
the loop publishes of its running jobs (`slots::JobRef`: channel, group, status file, step and
targets; published each round and the moment a job starts, shared with control):

- **the reaper:** a job's end seen as its group's head writes its status file (or its group
  empties) wakes the loop (`ControlMsg::Ended`), which records it and fills the slot at once: the
  loop's 2/20-s timing is gone (a round that ended a job goes again at once; else it waits 20 s,
  cut short by control or this thread);
- **cancels:** control tells this thread (not the loop) of a cancel ask; it takes the ask from
  `cancel-requests/`, passes it to the loop, then stops the jobs running its target at once
  (SIGTERM, SIGKILL 30 s on, again each tick while any of it runs: a SIGKILL misses a child a
  fork under way makes, task #987). The thread holds no job's child, so before each signal it confirms
  the group is still the job's (`jobs::Group::is_the_jobs`: its head the process the job started,
  by its start time, or every member started after the job): a group the loop has reaped since,
  its id maybe another's, is never signalled, and the loop's own stop (`cancel_slot`) sees to
  what is left. The loop records each as cancelled (given back, the lead told, the
  answer written) when it next tends: a cancel is passed on before its job is signalled, and the
  loop looks for one again before taking an end it sees, so a cancel's end is never taken as a
  failure;
- **another member's hold ask:** taken by this thread at once (`slots::take_member_hold`: the
  pool's lock tried each tick, never waited on; the member's hold written on the NAS under
  nasread's deadline, through **nas**'s root), this Mac's own through control (`asks::Setter`);
  each ask on a worker of its own, one at a time, so a hung NAS holds neither the reaper nor a
  cancel.

Nothing starts under a hold: `try_start_said` refuses one, and the start itself reads control's
newest hold again just before it starts the job, and once more just after publishing it: control
sets a hold before it reads the jobs to drain, so a hold taken up in that gap is either control's
to drain or seen by the start, and the new job is told "drain" before its first safe point. A
hold's drain stays control's, at once (§4.1).
In line (a single loop's, a dry run's) the loop takes cancels and members' asks itself. Still the
loop's, for steps 6–7: the slots themselves (their starts, `tend`, the memory and disk guards, the
ramp, `save_hands`, grants by channel).

### 4.6 pool

**Owns** the pool's driver (crate::pool::driver, run by crate::agent::membership's `Run` under one lock):
the member's saved state and its hand-offs, the lead's records, take-up and merges. It is stepped
by the round about every 20 s and by its own thread (`membership::Ticker`) whenever the round hasn't
stepped it for `QUIET_S` (25 s), so a long plan or a slow share never stops it.

- **On a member** a step takes its lead from the last answer to its beat (`Answer::leading`,
  under `LEAD_AWAY_S`, 35 s, old) and makes no NAS call; with no fresh answer it reads the
  declaration (docs/pool.md §6.1). It composes the pool heartbeat (`Heartbeat`) for **beat**.
- **On the lead** a step reads the declaration, takes the records up when it must, merges what its
  coordinator took and its own jobs' hand-offs, saves the records (its disk, then the NAS's one
  path, under `nasread`'s deadlines), and tells its coordinator what it may grant
  (`agent::membership::moving`, docs/pool.md §6.5).
- **Its HTTP is beat's:** **beat**'s poster carries the heartbeat, the leases the round listed,
  the hand-offs' keys and this Mac's notes (crate::coord::notes: the history only it sees) to the
  lead, posts the hand-offs and asks the lead lacks or hasn't taken, and puts the answer in the
  pool's registry (crate::coord::beats): the lead, the leases released, this Mac's hold, the
  settings' generation, the hand-offs merged, the notes it has. The pool's step and the round
  read the registry; **pool** itself sends nothing.

Its gates (`pool_step`'s `gates`: `leads`, `duties`, `caught_up`) are `PoolView`,
which **plan** and **jobs** read.

## 5. Ordering guarantees

1. **One status writer** (§4.2): no beat lands over a newer one, here or on the NAS. Replaces
   `BEATING`, `beat_again`, the watchdog's kept beat.
2. **A hold is applied before it is said.** **control** sends the drain to **jobs** and publishes
   `HoldView` before `Changed`; the beat that says "pausing" is written after the jobs were told.
3. **Nothing starts under a hold.** **jobs** checks `HoldView` (its newest, read at the start) before
   it starts a granted job, and a hold arriving during a start drains that job at once.
4. **Grants follow the plan they came from.** A `Grant` carries its plan's number; the lead
   grants no target cancelled after that plan began (`coord::lease::Cancelled`), and **jobs**
   drops a grant no newer than a cancel of the same target it saw, as a second guard.
5. **A part change stops beats first.** When this Mac's part changes (the lead no longer declared, before its restart into its role, §9.1),
   **beat** is told first and writes no more shared status under the old part (pool.md §7.6's rule,
   today enforced by clearing `BEATING`).
6. **Shutdown order:** control stops taking asks; jobs hand over or stop; plan, pool stop (60 s
   max, as today's `ticker.stop`); beat writes its last; nas's workers are left.

## 6. Planned changes this accounts for

- **#881 (the mini as fixed lead, no election: landed).** **plan** runs only on the mini; on the M1
  and M4 it never starts. The handover and takeover machinery and the settle gate are gone from
  **pool** (docs/pool.md §6); `pool_step`'s gates left are `leads`, `duties` and `caught_up`.
- **#878 (pool coordination by HTTP on the lead: landed).** **pool** is the HTTP client of §4.6:
  a member's heartbeat, status, held leases, hand-offs, mail, holds and settings go to the lead by
  **beat**'s poster, and its answers fill `PoolView`. The channels and snapshots didn't change.
  The pool's NAS calls left are the lead's (its records' saves, its status, the declaration's
  reads) and a member's declaration read while its lead doesn't answer.
- **docs/readiness.md (#879)**: §4.4; **plan** owns calling it, nothing else.

## 7. Migration

Each step is shippable alone, keeps today's behaviour for what it doesn't touch, and ends with its
test. The tests use the agent's existing fakes (`o.root` on a temp dir, `cond::Mac` fakes) plus a
**slow NAS fake**: a `nasread` hook that makes every NAS call (or one kind) block until released,
and a **slow plan fake** that makes `build::plan` sleep. Both live in `agent::tests` and exist only
in tests.

| # | Step | Deletes | Test that proves it |
|---|---|---|---|
| 0 | *Done (#846):* own hold asks on `asks`' thread | — | `agent::asks::tests` |
| 1 | *Done:* `agent::bus` (`Snap`, the channel types `ControlMsg`, `BeatMsg`), the slow-NAS fake (`store::deadline::fake::hang`: every NAS call under a folder held) and the slow-plan fake (`Agent::slow_plan`), and the no-shared-mutex scan | — | `agent::bus::tests`, `store::deadline::tests::a_call_counts_the_time_the_process_ran`, `agent::tests::the_slow_plan_fake_makes_a_plan_take_its_time`, tests/no_shared_mutex.rs |
| 2 | *Done:* **beat** on its own timer (`agent::beat`), sole status writer; the loop publishes what it composed (one `LoopView`, split into `JobsView`/`PlanView` by steps 5–6) instead of writing; also cut: `nasread::loop_thread`, `loop_work`, `PHASES`, `sys::this_thread`, `sys::thread_cpu_ms`, `Agent::last_beat` (the NAS copy written each beat) | `nasread::BEATING`, `Beating`, `beat_again`, `asks::Beat`, the watchdog's kept beat (`KEEP_EVERY`, `KEEP_FOR`, `WORKING_S`), the heartbeat phase of `step` | `beat_steady_while_the_nas_hangs`: the NAS fake holds every call (2.5 s each, a test's deadline); the local status is written each period (a test's 250 ms, `beat::Handle::tick_every`) through a round of the loop in them, no gap over 1.5 s. `beat_steady_while_planning`: the plan fake sleeps 6 s; same |
| 3 | *Done:* **control** (`agent::asks::Handle`: its thread and a kqueue watcher on the agent's folder and `cancel-requests/`, opened anew when either is made again, each look asked once it is armed (#944: looked first, a change in between was seen by neither until the sweep), a 2-s sweep behind it; inline for a single loop) on the files the endpoint writes too (`/api/hold` added beside `/api/settings`); this Mac's hold, the quit and the settings taken up and published at once, the loop's wait woken (`ControlMsg`). A cancel and another member's hold ask wake the loop, which still takes them (they need the jobs, the pool: steps 5 and #878); the hold's NAS mirror stays the loop's (`hold_on_nas`) | `asks`' poll (`EVERY`), `Asks`, `sync_hold`, `adopt_hold`, `hold_asked_anew`, `hold_ask_time`, `hold_seen`, `asks_on`, `Agent::hold` the field (control's snapshot now), `quit_ask`'s file reads and the wait's polls, the settings block in `step`, `Snap::update` | `pause_shows_within_a_second_on_a_hung_nas` and `…_while_planning`: a hold posted; its answer and a "pausing" status within 1 s, the job's channel says drain |
| 4 | *Done:* **nas** (`agent::nas`): the mount, probe, LAN remount and the heal's remount on its thread, each look under a 30-s deadline, published as `NasView`; the planner's keys under `nasread::with_big` | the mount block in `step`, `root`'s own finding and mounting, `Agent::last_mount_try`, `Agent::probe`, `heal_step`'s unmount, `answers`' `CHECKING` (a `Mutex`: mod.rs 4 → 3 in the scan's list); the mount, probe and keys off pool.md §7.8's "still under no deadline" list | `a_hung_mount_holds_only_nas_work`: the mount fake hangs; 20 rounds each in moments, "the NAS is mounting (stuck since …)" said, a pause answered at once, the root back once it answers; `agent::nas::tests` |
| 5 | *Done, a first slice:* **jobs**' thread (`agent::slots`): the reaper, cancels and other members' hold asks taken at once; nothing starts under a hold (checked again at the start). Left for 6–7: the slots, the guards and grants by channel | `run`'s 2/20-s timing (the 2-s look after a job's end, the 2-s look while quitting), `tend_cancels`' folder read (`take_cancels` is the thread's, or in line), `hold_on_nas`' member asks (now `slots::take_member_hold`) and its "pool step busy: ask again" refusal (asked again each tick instead); the loop woken for cancels and member asks (`ControlMsg::Ask` goes to the thread) | `a_job_is_reaped_while_the_nas_hangs`, `a_cancel_is_acted_on_within_a_second_while_planning`, `nothing_starts_under_a_hold` |
| 6 | *Done:* **plan** (`agent::plan`) on its thread, triggered by changes (`why_plan`); grants from the last `PlanView`, numbered (`coord::Grant::plan`); the checklist, counts, gate, redos and side threads its workers; the round (`Agent::round`) **jobs**' | `step` (now `round`, which never plans), `plan_due`, `LastPlan`, `IDLE_REPLAN`, `Planned`, `start_soon`, `may_pack` (its check the grants' own), `try_pooled` (the round reads `PoolView`), `built_making`'s polling in the wait, the loop watchdog (`nasread::watch`, `Watchdog`, `ROUND_AT`, `WATCH_DONE`, `STALL_GRACE`, `Stall`, `stall`, `loop-stall.json`, `scenic status`'s stalled line; the plan's stall log and sample replace it), `Agent::cache_size`'s `Mutex` (a channel) | `a_slow_plan_delays_no_grant_pause_or_heartbeat`: a 3-min plan on its thread; grants from the last plan within moments, no lease twice, a pause within 1 s, the beat every 10 s. `a_hung_nas_holds_only_nas_work_while_planning`, `a_grant_from_a_plan_before_a_cancel_is_dropped`, `a_grants_plan_number_reads_across_app_versions`, `plan::tests::the_plan_is_made_on_changes` |
| 7 | *Done:* docs: pool.md §7.8, building.md §2 and this doc as built | — | — |

Steps 2 and 3 matter most to the owner (the 5-min Pause, the heartbeat) and depend only on step 1.
Step 4 can go before or after 5. Step 6 carries `PoolView`'s gates as #881 left them (no settle).
Left after step 7: the ad-hoc `Mutex`es in tests/no_shared_mutex.rs's
list (the views' and live measures' caches, the memory sampler's, the round's two statics), each
for the part that owns it.

## 8. Open decisions

1. **The beat's period:** 10 s proposed (a beat every 20 s at best, minutes at worst, before).
   A member's beat is an HTTP post to the lead; the lead's status one NAS write every 10 s.
2. **The file asks' future:** keep the watcher for old CLIs indefinitely, or drop the files once
   every caller posts to the endpoint (one app version later).
3. **Watcher:** FSEvents (needs a run loop thread, a `fsevent` binding) vs kqueue on the folder
   (no new dependency, coarser). Proposed: kqueue plus the 2-s sweep.
4. **The stall sample:** keep `sample` on a part past 5 min (plan only), or drop it with the loop
   watchdog.

## 9. Roles: the lead's parts and a member's (task #882)

The Mac mini serves (the lead's coordinator and plan, the map server, catalogues and publishing, GC,
the forecast, the build page); the laptops work: jobs, the broker of their own jobs' tasks, and a
thin status for their own menu bar (where each service runs: docs/macs.md, Roles).

### 9.1 The role, read once

`pool::lead::role(nas, me) -> Role::{Lead, Member, Unknown}` (buildstore::records::lead,
re-exported as `pool::lead`): `state/build/lead-member.json` (`lead::declared`) against this Mac's
member id. `Unknown` (the NAS unread, no member file yet) starts the member's parts, a subset of the
lead's, and is read again each minute until known; an unknown role learnt a member's is taken in
place. `Agent::new` builds the parts for the role, and nothing below asks again; the server's
`retire::retires` reads the same function. A changed declaration, or the lead no longer declared,
restarts the agent into its new role at once (`restart_for_part`, `Agent::role_restart`), its jobs handed over to the next
process: nothing is promoted or demoted in process.

### 9.2 A member's parts

A member runs **control**, **beat**, **nas** (the mount, the heal; its NAS calls under
store::deadline), **dsm**, **jobs**, the **pool** client (the lead by HTTP, §4.6), the caches, the
live store, the memory and disk guards, the budgets' proxy, the updater and its **broker** (§9.3).
Nothing else is built: no plan, checklist, regions' states (no `region-states` thread, no terrain
pack indexes), forecast, inputs watch, page views (pageview, Catalogues, built tiles) or
coordinator. Its round never waits on the records brief: a job's `--expect-same` reads it from the
lead. Its status (`helper.json` on its own disk, and its beat to the lead) carries only this Mac:
conditions, slots and jobs, waiting lines, caches, memory, ramp, budgets, hold, app. Tests:
`a_member_never_counts_the_regions`, `a_members_round_never_waits_on_the_records_brief`,
`an_unknown_role_starts_the_members_parts`, `a_changed_declaration_restarts_into_the_new_role`.

### 9.3 Its broker

`coord::Broker`: the tasks of this Mac's own jobs and the `/work/*` calls those jobs make, plus
`/api/live` and `/api/settings` for the lead's page. It runs on the coordinator's server and folder
(one at a time on a Mac; the jobs' token kept there, so a job outlives a change of role), started
as a broker: no phase sharer, nothing kept in the pool's store, no job lease, none of the files a
lead keeps in the folder read or written (the leases, measures, jobs' disks, fills and pause there
are a lead's store's first fill alone). Its answers say epoch 0 and its member (`x-pool-epoch`,
`x-pool-member`), so a member still asking that Mac as the lead after a change of lead reads the
contact again. Its API is its own: its addresses and jobs' token, its member, its jobs' tasks
closed and leases lapsed, its pause, placement and the members' brokers (`coord::Brokering` is what
the run's steps tell, the lead's coordinator or a member's broker). Of the build page its port
answers only what the lead's page asks of this Mac; the rest goes to the lead (docs/pool.md §10,
The build page).

### 9.4 What a member needs of the lead

All by HTTP from the lead's coordinator (docs/coordination.md §5.1):

| Need | How |
| --- | --- |
| Work | `/work/ask`, `/work/beat`, `/work/done`; its leases by its beat (`POST /pool/beat`); hand-offs by `/pool/handoff` |
| Its jobs to come (caches) | `/api/tocome` |
| The pause, the build's state line | the `POST /pool/beat` answer (`held::LeadLine`: docs/macs.md, The menu bar) |
| Holds and settings | `/pool/hold`, `/pool/settings`, this Mac's in the beat's answer |
| The build page | refused: the lead's alone (docs/pool.md §10, The build page) |
| The records brief (jobs' `Out`, the view, `--expect-same`) | `GET /pool/brief` |

### 9.5 Leftovers

At a member's start (and when an unknown role is learnt a member's), the agent removes what only a
lead writes and what no code writes any more, each last written a day ago or more (a week for the
history file; a folder by its newest entry), so nothing a process of the Mac still writes goes
(`room::member_leftovers`, `room::drop_member_leftovers`, by name: `room::is_member_leftover`):

- the lead's: `status.json`, `backups/`, `gc-depth-keep.json`, `publishing.json`,
  `inputs-listing/` (the plan's, agent/plan.rs), `maplog/` (the map log's writer, agent/publish.rs
  `MAPLOG`), `plan-stall-sample-*.txt`, `costs.jsonl` and `costs-<n>.jsonl` (what the lead's own
  jobs' targets cost, `Agent::costs_path`; a member's jobs note theirs in their lease's folder), and
  in `coord/` the coordinator's files (`costs.json`, `disks.json`, `floors.json`,
  `cache-fills.json`, `job-disks-v6.json`, `leases.json`, `pause.json`, `timings.jsonl`, `store/`),
  which only a lead's coordinator reads, as its store's first fill, and its history's kept waits
  (`history-waits.json`, read back as a lead's coordinator starts);
- written by nothing now: `loop-stall-sample-*.txt`, `round.json`, `battery-floor.moved` and
  `pageview-waits.json`.

The coordinator's history, `coord/history.jsonl` (an older app's member broker's, or the one a
lead's coordinator wrote before the Mac handed over), is not in the list, however old: a
member's agent packs its days into the NAS's history archive under the Mac's member, from its
start, and removes it only once a look a settling time after the pack finds every day's tar
holding them and the file unchanged (`agent::histarchive::spawn_former`, docs/pool.md §7.5).

A whole write cut off (`helper.json.<host>.<pid>.<n>.tmp`) is not in the list: `store::whole::write`
sweeps its folder's day-old ones itself, hourly. Kept: `coord/` itself, the broker's folder (§9.3),
with `jobs-token`, `page`, `workers-token` (the pool's, copied in by `membership::seed` at each
broker's start: agent/mod.rs `make_broker`) and `journal/` (made by every broker's start,
`Coordinator::start_with`); the agent's own `timings.jsonl` (every Mac appends its own jobs'
timings there, `take_timings`, which `scenic` reads as "this Mac's jobs"); its memory,
`state.json`; and the lead's answers to its owner's asks, `asks-answered.json` with its lock
`asks-answered.lock` (every Mac's: agent/answered.rs). The test
`member_leftovers_names_every_lead_file` runs a lead and a member (the two-agents harness) and
requires each entry the lead writes in its folder and `coord/` to be a leftover, written by the
member too, or in the kept list, and nothing the member writes to be a leftover;
`room::tests::member_leftovers_go_by_name_and_age` and
`room::tests::member_history_leftover_goes_a_week_stale` test the ages.

## Decisions (PM, 30 Oct night)

1. The heartbeat is written every 10 s, and at once on a change.
2. File asks stay for one app version after **control** lands, then go.
3. Folder watcher: kqueue plus a 2-s stat sweep (no new dependency).
4. `sample` stays for a plan stalled past 5 min; it goes for the other parts with the loop watchdog.
5. Step 6 no longer waits for #881 (landed).
