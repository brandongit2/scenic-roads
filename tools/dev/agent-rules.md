# Standing rules for agents

Rules every agent working on this repo follows, whatever its brief says. A brief adds the task;
it never needs to repeat these. Rules marked *enforced* are also checked by a hook; the rest rely
on the agent.

## Where things run

- **Tests, builds and check.sh run on the M1**, the test Mac and the PM's own Mac, in your own
  worktree. Follow `tools/dev/testing.md` for test runs. Run your tests through
  `tools/dev/check.sh`, or `tools/app/remote-tests.sh <key> <worktree> '<cargo command>'`, which
  run them within the test Mac's capacity (a slot each, queued when none is free). *Enforced for
  test runs*: on any other Mac a `cargo test` or `cargo nextest run` is refused (the hook
  `tools/dev/test-guard.py` for the commands it reads, the `tools/dev/bin/cargo` shim, advisory, for
  the rest, from a worktree). Only the PM lets tests run elsewhere (testing.md, "Where a test run
  goes"): a command of yours setting `SCENIC_TESTS_LOCAL` or the like is refused. Builds, clippy and
  fmt are not refused on another Mac: check.sh itself runs them where it is.
- **NAS-heavy runs go to the Mac mini** (`ssh m6`), where the NAS is local: anything that reads or
  writes a lot of NAS data, such as a bit-identity run (`scenic-build … --root
  /Volumes/personal/projects/scenic-roads`), measuring what a NAS-reading step reads, scanning large
  NAS folders, or bulk copies. A small read (a log, a status file, one record) is fine from any
  Mac. On the mini:
  - use a scratch folder of your own and delete it afterwards;
  - timings taken there are skewed by its build jobs: when the numbers matter, ask the PM for a
    quiet period rather than pausing anything yourself.
- **Never run `scenic pause` or `scenic resume`** (or the menu bar's Pause/Resume) on any Mac, `--here`
  or not. A Mac the owner paused stays paused, and resuming it undoes the owner's own choice; a Mac
  paused from the pool is still free for your measurements. For a quiet period, ask the PM.
- **Never mount or unmount the NAS share yourself:** each Mac's agent mounts it (by its LAN name at
  home, through Tailscale away) and remounts it as the network changes.
- **Memory:** nothing caps an agent's own run (the pool's memory guard covers only pool jobs), and
  runs on real data have crashed Macs. Watch the footprint of a long run on real data.

## Scratch

- **The session's scratchpad is shared:** every subagent of a PM session gets the same scratchpad
  folder (the system prompt's "Scratchpad directory",
  `/private/tmp/claude-<uid>/<project>/<session>/scratchpad`). Keep your files in a folder of your
  own inside it, made once at your start with `mktemp -d <scratchpad>/t<task>-XXXXXX` (for #1521,
  `mktemp -d <scratchpad>/t1521-XXXXXX`). Note the path it prints and use it from then on. Every
  agent does this, with a worktree or without: a reviewer works in its builder's worktree, so a
  name taken from the worktree would be the builder's.
- **Clean up only your own folder:** `rm -rf <the path mktemp printed>`, and say in your report
  where your files were. *Enforced*: `tools/dev/shell-guard.py` refuses `rm` or `trash` of the
  scratchpad, of a folder above it or of a glob directly in it (`<scratchpad>/*`), and a `find`
  from any of those that deletes (`-delete`, `-exec rm`, piped to `xargs rm`).

## Processes

- **Never signal the pool's processes** (`scenic agent` and its jobs, `scenic-build`, `scenic gc`,
  the map server) on any Mac. Report what you see; the owner decides.
- **Kill only your own processes, by exact PID** (keep `$!`). Never `pkill -f` or `killall`.
- **Don't edit a script that is running** (check `ps` first): shells read scripts as they go.
- **Never filter a test run in its pipe:** `tee` the full output to a log and search the log.
- Keep each foreground command under 10 minutes; split longer runs or run them in the background.

## Turns

Each turn re-reads the whole context, so a turn spent on a refusal, a slice or a poll is costly.

- **Edit with the Edit tool** after a Read (Write for a new file). For a change a script makes,
  write the script to your scratch folder and run it by its path. Never `python3 - <<EOF`,
  `cat > f <<EOF` or the like in a worktree: Claude Code's worktree check refuses a heredoc it
  can't verify ("too complex to verify"), and the retry costs a second turn. Give paths in full
  (or `git -C <worktree>`) rather than `cd`: a `cd` out of the working folders is refused or
  asks too.
- **Scripts go through the Write tool, even in scratch:** `cat > <scratch>/x.py <<'EOF'` is a
  heredoc the worktree check refuses like any other; Write the file, then run it by its path.
- **One git command per call:** `git add … && git commit … && zsh tools/dev/check.sh` is refused
  as too complex to verify; send `git add`, `git commit` and the run as separate calls.
- **The app's home is `~/scenic`** on every Mac (a link to `~/Library/Application Support/scenic`
  that each Mac's dev setup makes, `tools/dev/install-sweep.sh` through `app-link.sh`): name
  `~/scenic/agent/…`, over ssh too, never `Application\ Support`, whose space the worktree check
  refuses.
- **Read the part of a file you need in one call:** find it with `grep -n`, then one Read with
  `offset` and `limit` round it, not successive `sed -n` slices of 40 lines, one turn each. Don't
  read a big file whole either: it stays in every later turn's context (testing.md is 900 lines;
  its headings are a `grep -n '^#'` away).
- **Wait on a long run with one background command** (the Bash tool's `run_in_background`) and
  end your turn: its notification wakes you when it exits. Not a poll loop in slices
  (`for i in $(seq 1 19); do …; sleep 9; done`, one turn each).
- **While a background run works, end your turn; don't poll it** (its output file, a `grep` in a
  loop, a `sleep` then a look): Claude Code moves a foreground wait to the background after 180 s,
  so each poll is another turn. report-guard lets your stop through while a check.sh,
  remote-tests.sh or `devjob.py wrap` run works in your worktree.
- **When a command is moved to the background** (a foreground one past its time), wait for its
  notification; never start it again beside it.
- **The bounded waits the hooks accept**, when a wait must be a loop:
  - on a process: `while kill -0 <pid> 2>/dev/null; do sleep 30; done` (it ends with the process);
  - on a file's text: `until grep -q DONE <log>; do [ -e <log> ] || break; [ $SECONDS -gt 1800 ]
    && break; sleep 20; done`, the same over `ssh`;
  - the Monitor tool, with an until-loop, for a condition.
  Refused: a bare `sleep N` in the foreground (Claude Code); a loop over `pgrep -f`, or on a PID
  taken from one inline (`kill -0 $(pgrep -f x)`), or, with no other bound, from a variable set by
  one (it matches its own shell; a `[p]attern` can't); and any `while`/`until` loop (zsh's `while c { … }`,
  `for ((;;))`) that sleeps, or an `until grep`, with no bound in its own condition or body: on the
  command line, in a substitution, `sh -c`, `eval`, a function, over `ssh`, or in a heredoc or
  here-string fed or piped to a shell (tools/dev/shell-guard.py). A bound elsewhere on the line,
  in a loop inside it, or in a comment doesn't count. Not caught: a script run from a file, a loop
  in another language (`python3 -c 'while True: …'`), a string piped to a shell (`echo … | bash`).
- **Every wait loop has a deadline and stops when what it watches is gone** (the file, the
  folder, the process): a loop whose log was deleted with its scratch folder never ends (#1361's
  ran for two days). *Enforced* for the deadline: shell-guard.py refuses a loop that sleeps with
  no bound in it. Bounds: a comparison (`[`, `[[`, `test`, `(( … ))`; -lt/-le/-gt/-ge/-eq/-ne,
  `=`, `!=`), as the loop's condition or ending it (`&& break`, `exit`, `return`, `if …; then
  break`), of the clock (`$SECONDS`, `$(date +%s)`, also inside `$(( … ))`: `[ $((SECONDS-S))
  -gt 580 ]`) or of a counter the loop changes by arithmetic (`let i++`, `(( i++ ))`,
  `i=$((i+1))`); a process's wait as the condition (`kill -0`, `ps -p`, `pgrep -x`, any of them
  among ssh's remote commands: `until ssh m6 'grep -q done log || ! kill -0 N'`) or `kill -0 <pid>
  || break`; `timeout` round the whole loop (`timeout 600 zsh -c '…'`). A loop reading lines
  (`while read`) passes. Real commands and their verdicts: `tools/dev/test/wait-loops.tsv`.
- **Before reporting, stop every background task of yours still running** (TaskStop, or your
  process's exact PID) and list them in the report.

## Git

- Work only in your own worktree; never write in another agent's (*enforced*:
  `tools/dev/git-guard.py`).
- End commit messages with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Run `zsh tools/dev/check.sh` in your worktree before reporting, and report only after it prints
  PASS. `tools/dev/report-guard.sh` keeps an agent with unchecked commits working but can't recall
  a report already delivered: the gate that holds is `tools/dev/merge-ok.sh`, which the PM runs
  before a merge. A stop passes while a check.sh, a remote-tests.sh or a `devjob.py wrap` run of
  its own works in that worktree, whoever started it (not a cargo or a server you started); while
  the PM holds runs; and when your last message ends saying what blocks you.
- **Blocked, say so and stop:** when your work waits on another task or on something you can't
  change (the test Mac unreachable, an owner's answer), end with a line of its own in your last paragraph
  beginning `Blocked on #N` or `Blocked on: <what>` (also `blocked by`, `waiting on`/`for`), and
  hand back, without a check.sh you know will fail.
- **Stop a check.sh a review has just made stale:** when a review, a relay or the PM's word arrives
  while your check.sh runs, and it drops commits of that run's head or calls for a change to it,
  stop the run at once (TaskStop on its background task, or a TERM to check.sh's exact PID: it
  ends at once, "stopped" on the dev jobs page, with the whole process group of the part it was
  running, the tests' run too) and act on the review first; run check.sh again on
  the new head.
- **Set a held digest as the branch's last change:** a branch that changes code
  `inputs::regions::RESOLUTION_CODE`, `inputs::elevation::RULE_CODES` or
  `buildstore::coverage::ANSWERING` covers sets them in its last commit, after its last rebase on
  main, so two branches on that code don't wait on each other. The value is printed on any Mac, no test run needed: a build of the inputs crate (`cargo
  check -p inputs`) warns with it, and check.sh's guards part fails naming it.
- **The PM's hold:** while the main checkout's `.git/hold-runs` exists (the PM writes why in it,
  and deletes it to end the hold), start no check.sh, remote-tests.sh or measurement run (check.sh
  refuses to start, saying why); a stop passes meanwhile.
- Don't merge, push or publish: the PM does.

## The work

- **Fix the general mechanism**, never one symptom.
- **Cut surface area:** delete dead code, vestigial code and surface area in what you touch, and
  list what you cut in your report.
- **Docs say only what is true of the code:** planned work marked as planned, gaps filed as board
  tasks, no history of what used to be.
- **Removed means deleted:** removing a layer deletes its data and dead code, keeping only shared
  inputs still read.
- **No hidden limits** in the build: a cap is a visible, configurable setting that takes effect as
  set.
- **No hand-kept figures:** a step's requirements are measured, enforced where used, or derived from
  the code.
- **Measure a predicted gain before building it** (#1577): a task whose value is a predicted gain
  (faster, less load, fewer turns) has a line beginning `Predicted gain:` (the estimate) in its
  text or note, and its note a line `Measure first: <the probe, or the records, that measure it>;
  dropped below <the figure>`. Its
  builder measures first, by that cheap probe or the records (the dev job records, the pool's
  history), before writing code, and stops there, reporting the figure, when it is below the line.
  The PM writes the line when filing the task; `tools/dev/board.py batch` refuses a member marked
  so without one and puts each line in the batch's start event; a brief for a task started alone
  carries it.

## Spelling

- **Canadian English** in everything a person reads (the app's text, docs, comments, commit
  messages, board notes, reports): -ize and -yze, not -ise and -yse (equalize, generalize,
  rasterize, analyze); -our (colour), -re (centre, metre) as they are. `tools/check/spelling.py`
  (run by check.sh and publish, through tools/app/guards.sh) refuses an -ise/-yse spelling from its
  word list; a deliberate use (a stored name kept, a quotation, a body's proper name) says
  `spelling: kept` and why on its own line.

## Screenshots

- **Proof screenshots are full resolution, saved to a file:** the real capture at 2× pixel density,
  never the downscaled preview a screenshot tool hands back to you (it is shrunk to fit your image
  budget, and `scale` shrinks it more). For a page, run `node tools/dev/shot.mjs <url> <out.png>
  [--size 1440x900] [--scale 2] [--hide-ui] [--press KEYS] [--click X,Y]` (all options in its
  header): headless Chrome with its own throwaway profile, the page captured once idle (for a
  second no frame requested, no request in flight, the page's or its workers', and on the map no
  task in its status line), the PNG checked at size × scale; exit 2 on a timeout, saying what kept
  the page busy; no Chrome or profile left behind. Use `screencapture` for a native window. Report
  the files' paths.
- **Use shot.mjs, or `tools/dev/chrome.mjs` for a scripted run, not an improvised CDP client:**
  Node's built-in WebSocket drops any message past 4 MiB (a 2× PNG of the map) and the call never
  answers; chrome.mjs talks over Chrome's debugging pipe. Chrome's own `--screenshot` captures
  before the map has loaded.
- **On the map, press I to hide the UI** (`--hide-ui`) when the panels hide what you need to see.

## Outside services

- Requests identify themselves as `scenic-roads/0.1 (personal offline map)`, with no contact
  details.
- robots.txt is for crawlers, and is read only before real crawling: a script following links or
  fetching many pages of a host in bulk. Reading a page, a catalogue record, an API answer or a
  published file as a person would (research, a declared source's fetch) needs no robots.txt check;
  follow the provider's own usage policy and rate limits. Never get round a block, a login or a
  CAPTCHA.
- Never print, log or commit keys (`inputs/keys.env` on the NAS).

## The board

- Post progress to your task's board item: `POST http://mac-mini-de-brandon:8077/api/c/events`
  with `{item, kind, text}`, `item` the task's id as a string, `i<number>` (`"i1521"` for #1521).
  Leave the item's status to the PM unless your brief says otherwise.

## Starting tasks (the PM)

- **Small tasks start two to five at a time** (owner, 21 Nov). Every task's size is classified on
  the board before it starts (its `small`: true, false, or unset until classified; the one
  definition is `SMALL_MEANS` in `tools/devtools/schema.mjs`, read generously). When the next task
  picked is small, it starts with the next highest-priority small tasks that are ready and conflict
  with nothing under way, up to five in all, as one piece of work: one slot, one builder, one
  branch, one review, one merge and publish. One starts alone only when no other small task is
  queued. Each task keeps its own board item, events and close.
- **A batch is chosen when it starts, never before** (owner, 20 Nov): read the board right then and
  take the small tasks by priority as they stand. Don't plan, name or hold a next batch ahead of
  time, on the board, in notes or in reports.
- **The board enforces it:** a task in flight is working, backgrounded, integrating or in review;
  waiting on you isn't, as a task often waits on the owner before it starts. Moving a task into a
  status in flight from one that isn't (queued, waiting, done, abandoned), or into working from any
  other status, is refused while its `small` is unset, and, for a small task, unless it has a batch
  id (`batch`): sent in the same request, or, unless it comes from queued, the one it holds, so a
  batched task resumes as it is from any status. `tools/dev/board.py batch` sends the id; a request
  that makes one up goes through, and health.sh flags its batch as having no start event. Queued ↔
  waiting needs neither. A task queued again loses its batch, so its restart, the page's undo of a
  requeue too, is refused like any start: "small task starting: start it through
  tools/dev/board.py batch"; a small task waiting before it ever started is "in no batch", and
  starts through board.py batch too.
- **Start a batch with** `tools/dev/board.py batch <two to five numbers> [--note '…']`: it sets
  each one queued, or waiting and in no batch, working with the batch's id and gives each the same
  `start` event ("Batch <id> of small tasks: #a #b …"). The queued small tasks it leaves need no
  reason; `--left-out` is an optional note of them in the event (entries separated by commas or
  semicolons, each the task's number then its reason: `--left-out '#1610 (blocked by #1600)'`;
  given twice, the lists are merged). One task alone is refused while another small task is
  queued. Run again with the same arguments, it finishes a batch cut short without a second event;
  a batch grown later is recorded by running it with all of it. A small task already in flight in
  no batch is put in one as it is, its status kept.
- **A finding drops one task, not the batch:** `tools/dev/board.py batch-drop <batch> <num> '<why>'`
  puts that member back to queued and records why on its item ("Left batch <id>: …"); the rest of
  the batch goes on, its builder told to set that task's work aside.
- **A batch's size is its start's:** every task its start events name, a member that left
  included. A member that leaves otherwise (abandoned, say) gets its reason recorded with
  `tools/dev/board.py leave <num> '<why>'`. A member done in its batch has finished, not left; an
  archived one needs no record.
- **`tools/dev/health.sh`** lists each batch in flight with each member that left and why, and
  flags a member that left with no reason recorded; a task in a batch no start event names; a
  batch with no start event recording it (an id made up around board.py); and a small task in
  flight in no batch (one marked small while under way; a waiting one isn't flagged).

## Review

- **The reviewer's standing checklist is `tools/dev/review-checklist.md`.** Before its final
  check.sh, a builder passes through it over its own diff (`git diff main...HEAD`), fixing what it
  finds; a reviewer reviews against the same list, plus what the brief asks. Briefs need not
  repeat it.

## Your report

- The branch and sha, what changed, what you cut, the check.sh PASS line, what is left or
  untested, the background tasks you stopped, and what your pass through the checklist found.
