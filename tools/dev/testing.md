# How agents run tests (owner's rule, 16 Oct; affected tests only since 17 Oct, #269)

(The rest of the agents' standing rules, where runs go among them: tools/dev/agent-rules.md.)

Enforced by tools/dev/test-guard.sh (a PreToolUse hook in .claude/settings.local.json), which blocks
a command that breaks these and says why. It finds a test run where a command starts (also after
`env`/`time`/`nice`/`command`/`xargs`, by a path to cargo, with cargo flags before `test`, as `cargo t`,
`cargo nextest r` or `cargo-nextest`) and inside the script of `sh -c`, `eval` and `python -c`; it
refuses runs it can't read (`$c test`, `cargo --config alias.…`, `cargo -C`, `make`/`just test`, a run whose
words hold `$( … )`, `<( … )`, `>( … )` or backticks outside single quotes (an assignment before it, a redirect's target
and a comment aren't its words), and `sh -c`, `eval` or a command word built from a substitution whose script mentions cargo test); a run inside such a substitution is found.
Not seen: a run through a shell function or alias, a script file, or a substitution's output that names cargo without the script saying it (`$(cat cmd.txt)`).

**Where a test run goes (#1398).** A `cargo test`, `cargo t` or `cargo nextest run` the guard finds (by any path to
cargo, after prefixes, cargo's own flags, inside `sh -c` and `eval`) is refused unless this Mac is the test Mac (the
M4: `tools/app/test-mac.zsh`'s `is_test_mac`, the one definition, which remote-tests.sh and the cargo shim use too:
`SCENIC_TEST_MAC`, default `Brandons-MacBook-Pro`, against `scutil --get LocalHostName`). The refusal says to run
`tools/dev/check.sh` or `tools/app/remote-tests.sh <key> <worktree> 'cargo nextest run -p <crate> <filter>'`, which
hold their cargo in a quoted argument the guard doesn't read as a run, as an `ssh` to the test Mac does. Not refused:
those, a `--no-run` (a build), builds, `clippy`, `check` and `fmt` (check.sh runs those here on purpose), and text
that only mentions a run (a grep, an echo, a commit message, a heredoc).

*The override is the PM's.* The hook tells a subagent's call from the PM's by the `agent_id` Claude Code gives a
subagent's tool calls; the PM's own commands aren't checked. Tests run here instead when `tests_local` holds in the
hook's own environment, Claude Code's, which no agent's command reaches: `SCENIC_TESTS_LOCAL` or
`SCENIC_CHECK_LOCAL` set there (the session started with it), or the PM's marker, the main checkout's
`.claude/tests-local` (a line saying why), which lets every agent on this Mac run its tests here, through
check.sh and remote-tests.sh too, while the test Mac is away; `tools/dev/health.sh` shows it while it is there, and
the PM deletes it when the test Mac is back. An agent's command that sets one of `SCENIC_TESTS_LOCAL`,
`SCENIC_CHECK_LOCAL`, `SCENIC_TESTS_LOCAL_FILE`, `SCENIC_THIS_MAC` or `SCENIC_TEST_MAC` (`VAR=…`, `env`,
`export`, `typeset`, `launchctl setenv`), or writes or removes the marker (a redirection, `touch`, `cp`, `rm`, …),
is refused, saying only the PM sets them. The PM's own fallback: `SCENIC_TESTS_LOCAL=1 tools/dev/check.sh` (or
`SCENIC_CHECK_LOCAL=1`) in its own command, or the marker for its agents.

*The shim is a backstop, advisory.* The `tools/dev/bin/cargo` shim refuses the same runs (`test`, `t`, `nextest run`,
not `--no-run`) from a worktree under `.claude/worktrees/` on another Mac, with the same `tests_local`, read from its
own environment: it catches what the hook can't read (a script file, a function, a heredoc fed to a shell), but any
command can set that environment, and the real cargo by its path (`~/.cargo/bin/cargo` in a script) skips the shim.
Outside a worktree (the main checkout, publish.sh's tree, the test Mac's copies) it refuses nothing. Not caught
either: a test binary run straight from the build folder. The hook is the gate for the ordinary mistake; a
determined agent can still get round both. Tested by `tools/dev/test/test-guard.zsh` (the hook) and
`tools/dev/test/shared-target.zsh` (the shim), both with `SCENIC_THIS_MAC` (a stand-in for this Mac's name) and
`SCENIC_TESTS_LOCAL_FILE` (for the marker) of their own, so either Mac gives the same answers.

- Tests build optimized (`[profile.test]` in Cargo.toml, #505: opt-level 1 for the workspace, 3 for
  dependencies; debug assertions and overflow checks stay on), so the first `cargo test` in a fresh
  worktree or after a dependency change compiles the dependencies once (~5 min); after that an edit
  rebuilds only the workspace crates.
- Agents run only the affected tests: `tools/dev/affected-tests.sh` in the worktree prints them as
  `cargo test` commands, from the branch's diff against main (working tree included): each changed
  module (`agent/build.rs` → `-p pipeline --lib -- agent::build::`), the modules using it one level
  out, and the integration tests naming it (a crate's whole targets on one line, one cargo run
  building them in parallel), and a module's own tests when a file it compiles in changed
  (`include_str!`, `include_bytes!` or `include!` outside a `#[test]` function: web/buildpage's pages
  in coord/mod.rs, #969), and a crate's whole unit tests when its source compiles the file in from
  another crate by `#[path]` (agentcore's tests, which run on the plan, after an edit of pipeline's
  agent/build.rs, steps.rs, idents.rs, theplan.rs or tiles.rs: they reach it through
  `seam::for_tests`, not by name), or from outside its own src/ (inputs' build/checks_code_tests.rs),
  and a package's whole tests when its build script's own code changed (the script, its `#[path]`
  modules and what they `include_*!`: cargo runs a script it compiled anew; agentcore's sets the cfg
  its tests compile under) or a file the script says it reads (its `rerun-if-changed` lines,
  check-reuse.py's `script_reads`: a literal path, that path; a path made as it runs, the package,
  every crate its manifests reach by path, the registry crates the root manifest patches to a path
  (`[patch]`, `[replace]`) and the root Cargo.toml; inputs' digests read those, so a change in store
  runs inputs' unit tests). `cargo test -p` takes the workspace's members only: a hit in a package
  outside them (crates/geos-src, excluded and patched in for crates.io's) runs instead the whole
  tests of the members whose own dependencies reach it, as Cargo.lock records them (landmarks, and
  terrain through geos and geos-sys), not the members reaching those. Any check-reuse.py Doubt (e.g.
  no Python 3.11 for tomllib, a manifest or Cargo.lock it can't read, a build script's `mod` whose
  file isn't there, a members list it can't read) runs every member's tests whole when any file changed
  but one plainly read by no build script (under docs/ or .claude/, or a .md file), saying why on
  stderr; the script takes the
  first python3 with tomllib of the PATH's, brew's and mise's. A moved file counts at its old path too (`--no-renames`, as in
  check.sh's own triggers). Run those, or narrower: the same `-p` and target, each
  filter starting with one it prints. No Rust change, nothing to run. `affected-tests.sh <commit>`
  or `<a>..<b>` shows the set for past work.
- Scan tests (#662): an integration test that reads the repo's own files (write_sets,
  inputs_accessor, cli, source_names …, through `common::root()`) names them on a
  `//! scans: <path prefix> …` line; a change to any file under one (any kind, deleted too) runs
  it whole. guards.sh refuses such a test without the line. (#660 changed agent/room.rs; check
  passed and publish failed on write_sets, which nothing mapped to it.)
- The tracing goes one level: `crate::<mod>`, the parent naming it, children using `super::`,
  the crate's own binaries, its `tests/`; other crates' modules naming `<crate>::<mod>`, or
  `crate::<mod>` where their root re-exports it (`pub use <crate>::…`) or a module of theirs does by
  glob (`pub use <crate>::<mod>::*;`), and so on through their own re-exports (none is left between
  the workspace's crates since #1084), their binaries and their integration tests.
  Users of those users aren't traced; publish's full run catches them. Python tests (dem/) are outside
  the script.
- Of those users, only the files naming what changed (#1539, `tools/dev/rustitems.py`): the changed
  lines' items by name (a function, a type, an enum's variant, a trait's or a trait impl's item by
  the trait and the type; an `impl`'s or `trait`'s header also by every method in it, a trait
  `impl`'s by the trait's own methods too when the trait is in the file: an empty blanket
  `impl<T: Clone> Tr for T {}`), a method by `.m(`, `.m::<` or `::m` and a struct's field by `.f`
  (a tuple struct's by its index, `.0`, not after a number), whatever type the user names (its
  value's type may be named nowhere), and the module's items naming them, until none more do (a
  private helper's change is its callers'). Names in attributes' strings count (`#[serde(default =
  "f")]` names f). A file in another crate is matched only against what it can see: `pub`, and not
  under `#[cfg(test)]` (that condition alone; `cfg(any(test, feature = …))` is another crate's
  too). When in doubt, every user: a changed line outside every item (an inner attribute, a macro
  called at the top level), a changed macro (`#[macro_export]` ones are other crates' too), or a
  changed name a macro's definition or call names (the items a macro makes aren't named in the
  file). A change of comments alone traces no user. A user left out says so in the `# why:` lines
  ("names …, but none of what changed in it"). Over main's last 40 commits (20 Nov, the rules before
  the trait's methods and the tuple fields, #1555), one at a time:
  pipeline's `agent::build::` tests ran for 18 of them, not 24; the tests selected went from 28,750
  to 23,980, their time (each test's median in publish's runs) from 35,356 s to 27,638 s. Missed,
  and caught by publish's whole run: a type reached through an alias of it, a trait method reached
  without naming the trait, the type or the method (formatting with `{}`), and an impl's header
  changed whose trait is in another file, through that trait's methods the impl doesn't define.
- Filters name a module path (`agent::tests::`, `agent::tests::unit_key`), never a bare word: a filter starts with one of the crate's modules, so
  `tests::` or `::` alone counts as a bare word. A single `--test`/`--bin` target may take bare names.
- No full suites from agents or reviewers, and no `--workspace`. Reviewers (in the main checkout)
  run only the tests the commit adds or changes, filtered (the guard can't tell which those are;
  it holds them to module-path filters). A full suite only to reproduce a failure
  the PM names: mark the command `#repro`.
- `--release` only for performance work: mark the command `#perf` (it may use `--workspace`).
- **A measurement run** (#1575): a run sent to the test Mac that times tests or programs or imitates
  publish's (a whole crate's suite, the plan tests' full set) says so in the command remote-tests.sh
  runs: `#perf` (or `#repro`) in it as a word, a comment of the command itself
  (`remote-tests.sh <key> <tree> 'cargo test --release -p terrain -- … #perf'`, not after the closing
  quote, where the shell drops it), or `SCENIC_PUBLISH` set in it under a key of your own. The test
  Mac admits those one at a time ("Tests on the test Mac", the capacity's `measures=`), each in a check
  slot as any run. The hook reads the mark in that command, as the test Mac does: an agent's
  remote-tests.sh whose command has `--release` (or `--profile release`) and no mark is refused, and so
  is one with the mark after the closing quote. Key `publish` is publish.sh's: an agent's run under it
  is refused, a publish-shaped measurement being the PM's to run. A measurement that needs the test
  Mac to itself asks the PM for a quiet period.
- Full suites run in `tools/app/publish.sh` before a publish, the PM's; and once by the PM on main
  after a merge batch, in the background, before publishing. Publish runs (#848):
  - first, on the publishing Mac, `crates/server/tests/serves.rs` against the release server it
    publishes (#1114: the test's binary, built as the suite builds it, run with `CARGO_BIN_EXE_server`
    naming `target/release/server`; cargo and nextest set that variable themselves as they run a test);
  - `cargo nextest run --workspace`: every workspace crate's libraries, binaries and integration
    tests (det, roadcore, pipeline, server, store, names, pyport, codecs, jobrt, buildstore, coordwire, offload, landmarks, mapview, inputs, terrain, trees, roads, bld, agentcore, webpenc), on the test Mac;
  - after a suite that passed, once one is due, the test budget's measure (`tools/dev/test-budget.py`:
    the slowest tests alone, "Every test bounded" below), which never fails the publish;
  - then `tools/app/other-tests.zsh`, on the publishing Mac, its parts at once: `node --test` of
    `web/test/*.test.{ts,mjs}` and `tools/check/*.test.mjs` (by glob), `tools/devtools/test/*.test.mjs`,
    `tools/dev/test/devjob.zsh`, the status app's `swiftc` build and `--test tools/status/test`, `tools/app/test/shell.zsh` and
    `tools/dev/test/test-guard.zsh`;
  - publish's clippy line.
  Every output goes whole to ~/Library/Logs/scenic/publish-tests-<time>.log; any failure stops the
  publish. Not run by publish: Python (producers/, dem/: check.sh only), doctests, the browser
  checks in tools/check that are not `*.test.mjs` (run by hand).

## Before reporting: tools/dev/check.sh (#273, 18 Oct)

Run `tools/dev/check.sh` in your worktree after your last commit, and report only after it prints
PASS. It runs what publish would refuse your work on: `cargo fmt` (run, not only checked: below), publish's clippy line
(`-D clippy::disallowed_methods`: processes only through `store::spawn`) on the crates the change
affects (#1123: the packages of the tests' set below and those holding a changed file; every crate
when a manifest, Cargo.lock, clippy.toml, the toolchain, `.cargo/`, a crate outside the workspace or
rustflags in the environment changed; none, skipped, when no crate did: the lint flags a call where
it's written, and a user of a changed crate no longer compiling is the tests' build's to find, or
publish's whole clippy line's), the production build (`prod`, below), `tools/app/guards.sh`,
when web/ or a `tools/check/*.test.mjs` changed: `node --test` of every `web/test/*.test.{ts,mjs}` and
`tools/check/*.test.mjs` (globbed, so a new test file runs without editing a list), the web typecheck and build (after `tools/dev/web-deps.sh`, which gives a fresh worktree its `web/node_modules`: `pnpm install --frozen-lockfile --offline` from this Mac's shared pnpm store, only when node_modules is missing or not a finished install of this lockfile (its `node_modules/.web-deps-lock` stamp); a package the store lacks is an error naming the one online install that fills it; publish.sh runs it with `--online`), `node --test` of tools/devtools/test when
tools/devtools or the build page's timeline modules it serves changed (#672), `tools/dev/test/devjob.zsh` when the
dev jobs' recorder changed (#946), `tools/app/test/shell.zsh` (publish.sh's shell
steps in `tools/app/lib.zsh`, tested in a scratch folder) when tools/app changed, `tools/dev/test/test-guard.zsh` when the test guard changed, `tools/dev/test/git-guard.zsh` when the git guard (below) changed, `tools/dev/test/report-guard.zsh` when report-guard.sh (below) changed, `tools/dev/test/check-record.zsh` (check.sh itself on a toy repo: what it records, its live span, its stop at a failed part, its tests' key) and `tools/dev/test/check-prod.zsh` (its prod part, below) when check.sh changed, the Swift build and self-test when tools/status changed, `tools/dev/test/ran.zsh` when the kept folders' rule (below) changed, `tools/dev/test/next-check.zsh` when health.sh's list step (`tools/dev/next-check.zsh`) changed,
the tests `affected-tests.sh` prints, and pyflakes and unittest when producers/ or dem/ Python
changed. The tests run as one `cargo nextest run` (#969; `affected-tests.sh --nextest <file>`
turns the `cargo test` lines into it, saved in the log folder's `tests-nextest`): one build of
every package together, where each line's own cargo had compiled the shared crates again under its
own feature set (resolver 2 unifies features over a run's packages: a `-p server` line rebuilt
store, codecs, buildstore and pipeline, ~170 s on the M4); one pool of test processes across the
binaries, each line's filters on its own binary (a filterset); and every failure, not the first
line's. A package with a lib whose unit tests no line asks for goes to a second run, not to build
them for nothing. Each test is its own process, as in publish's suite. guards.sh runs there without its own fmt check and its two tests (inputs_accessor,
source_names: scan tests of crates/ and dem/, run by the tests part whenever a file they read
changed; #887: they had built the pipeline's tests on this Mac, ~5 min, beside the test Mac's run).
Tests build without debug info (`debug = false` in Cargo.toml's `[profile.test]`, #918), every run alike: check.sh's, publish's and an agent's own.
**It stops at a failed part (#1524).** The parts before clippy (fmt, guards and the other checks
of seconds) all run, so each of their failures shows in one run; after any failure, clippy, prod,
the tests and python don't run (`not run (<parts> failed)`), the run ends `FAIL: <parts> failed`
and records nothing. (A run failing fmt at its 4th second had gone on 16 min through clippy, prod
and the tests, #1076; one failing fmt on a change to `names` ended at 237 s, now at 15 s.)
fmt runs `cargo fmt -- -l` (and tools/bldfield's) in the checkout: a file it formats (its stdout)
fails the part, the run naming it (`check.sh formatted these files here`): commit it and run again.
Its stderr (a toolchain sync's `info: …` too) goes to the log as it is and counts as no file. On
code rustfmt can't read the part fails, naming the files it had formatted already. rustfmt writes
only a file it changes, so a formatted tree is left untouched; a run that formatted one fails, and
records nothing either way (its tree changed during the run). The `zsh -c` parts (fmt, web,
devtools, shell, swift) end their scripts in a builtin, `exit $?`: zsh execs a last external
command in place, and macOS's wait4 for it leaves out the children already reaped, so the part's
CPU time had counted only that last command.
Clippy runs after the other parts, then prod, just before the tests; when two of the three run
here, they take one turn with the shared build folder (#1123, below: a hold, let
go as the first test starts), so the tests' build doesn't queue again behind other agents (10 Nov:
clippy waited 118 s, then the tests' build another 86 s).

**prod: the production build (#1133, 11 Nov).** `cargo check -q --workspace --lib --bins`: every
workspace library and program compiled as publish's release build compiles them, with no test
target and so no dev-dependency's feature. Clippy's `--all-targets` and the tests' build turn on
every crate's `testkit` through the dev-dependencies (resolver 2 unifies a run's features, and the
crates' dev-dependencies ask for the testkit), so neither compiles production code without it: #1097's
StopCarry read `STOP_AFTER`, which exists only under `cfg(any(test, feature = "testkit"))`,
passed check.sh and its review, and publish's release build was the first to fail. Resolver 2
keeps dev-dependencies' features out of a build of no test target: measured 11 Nov, every
workspace unit of this part is built with no feature, and #1097's code put back fails it
(`cannot find value STOP_AFTER`). It runs when a crate or what all of them build from changed
(clippy's rule for `--workspace` or a crate's `-p`, without the tests' packages), whole workspace
(a crate's user may be what breaks), in the check profile and the shared build folder, where what
the change doesn't reach is fresh: ~20 s on the M4 after another worktree's builds (load 60). Its
inputs are clippy's, so clippy's reuse stands for it (`REUSE prod`). Its test,
`tools/dev/test/check-prod.zsh`, runs check.sh on a toy workspace with the real cargo: a library's
and a program's production code using an item only the testkit has pass clippy (the change's other
crate turning the testkit on, as #1097's users did) and fail prod; gated, they pass; no crate
changed skips it; clippy's reuse reuses it.
prod builds the whole workspace and publish only `-p server -p pipeline`, so a member publish doesn't
build turning a crate's testkit on through a normal dependency would hide a testkit-only item from prod
alone: `tools/app/guards.sh` refuses a testkit feature turned on anywhere but a `[dev-dependencies]`
table and the testkit features' own lists (`tools/check/testkit_deps.py`, #1135; its test,
`tools/check/test_testkit_deps.py`, runs first: a planted case of each table refused, the real tree passing).

What the release build ships: publish.sh's `cargo build --release -p server -p pipeline` builds all
three programs installed (`app_programs`: server, and pipeline's scenic and scenic-build), and
those two packages reach every workspace crate as a normal dependency, so it compiles each library
as prod does. Not built by either: tools/bldfield (its own workspace, a hand-run tool, not
installed; fmt only); the status app is Swift (its own part).
`tools/dev/test/check-reuse.zsh` runs when the reuse rule's files (check.sh, check-reuse.py,
affected-tests.sh, merge-ok.sh) or the test changed.
One PASS/FAIL/REUSE line per part with its wall and CPU time here (the tests part also the test Mac's);
whole outputs in ~/Library/Logs/scenic/check-<time>/. A pass on a clean checkout (nothing
untracked either) records HEAD in `.git/check-passed` with its tree key (`tree` HEAD's tree, `base`
the merge-base's tree), `at` the merge-base, `tests` the hash of its test commands and a `reused
<part>=<commit>` for each part it took from an earlier pass. A record names the tree it checked
(#980): check.sh notes HEAD, the tree key and whether the checkout is clean when it starts, and
records nothing (`PASS, but NOT recorded: …`, exit 1) when HEAD moved during the run (a commit, a
reset, a checkout), the environment sets how the tests build (`CARGO_PROFILE_*`, `RUSTFLAGS`: no tree
says what it held, and such a run takes no reuse either), the checkout has untracked files or
uncommitted edits at the start or the end,
or a file of the checkout (tracked, or untracked and not ignored) was written after it started (an
edit undone before the end, a reset away and back): on 6 Nov a check ran on while another session
reset its worktree, and recorded the new HEAD as passed. A later run on a clean checkout with
the same tree key passes at once, recording its HEAD with that pass's fields and `reused
all=<commit>` (an amend of the message, a cherry-pick onto the same base: nothing a part reads changed).

A rebased branch (#950), or one edited since a pass (#969): on a clean checkout (nothing
untracked), check.sh asks `tools/dev/check-reuse.py` whether an earlier pass P still holds for
clippy and for the tests part, the two that take minutes (fmt, guards and the rest are never
reused: each runs by its own rule, as without a pass). It weighs X, the files differing between
P's tree and HEAD's: each is main's (changed by main since P's base, HEAD holding main's version)
or the branch's own (edited since P: on 5 Nov, 56 of 61 passes reused nothing, every check after
an agent's own edit running its whole set). Of the newest 60 passes recorded (any branch's), the
one with the fewest own files, then the fewest in X. Neither part is reused when a file in X is:
- of no known kind: a top-level entry outside the script's `KNOWN`;
- for clippy, any Rust build input; for the tests, one, main's or the branch's own, other than a
  crate's source (a `.rs` file under `crates/<crate>/src`, its root too, not a build script or a
  proc macro's), an integration test's (under `crates/<crate>/tests`), an example (no test builds or
  runs one; clippy checks it), a file `include_str!`d or `include_bytes!`d, or one a crate's source
  declares a module by `#[path]` (a source of that crate too: the plan's files are agentcore's tests'
  as well as pipeline's); not one `include!`d or named in a macro, nor a crate `[patch]` names (its users' manifests name a version,
  not its path). The inputs: `crates/`, Cargo.toml and Cargo.lock, rust-toolchain, mise.toml,
  clippy.toml, rustfmt.toml, `.cargo/`, `.config/`; the package folders (Cargo.toml's members and
  exclude, and the paths the manifests name: path dependencies, `[patch]`); any file a crate's
  source `include_*!`s or `#[path]`s, names as a macro's or attribute's first `"../"` literal, or a
  build script or proc macro reads; the scripts running the parts (`RUNNER`: check.sh,
  check-reuse.py, affected-tests.sh, tools/dev/bin, tools/app/remote-tests.sh, and the recorder
  wrapping them, tools/dev/devjob.zsh and devjob.py).
For the tests part, what HEAD's commands run again:
- the tests P's commands didn't run (each pass keeps its commands in `.git/check-tests/<hash>`, 30 days);
- every test in a program linking a changed source's crate, main's or the branch's own: that crate's
  targets, and those of the crates reaching it through their dependencies (read from the manifests:
  a program holds its crate's dependencies of any kind, and theirs but for their dev-dependencies).
  A file compiled in outside a `#[test]` function counts as the source compiling it (web/buildpage's
  pages in coord/mod.rs). Nothing nearer can be shown: the one-level tracing above bounds what a
  branch's first check runs, but a test's result can change through a user's user, a trait's impl,
  a macro or a re-export, none naming the file changed;
- of the rest, what changes without a program changing: `affected-tests.sh P..HEAD`'s integration
  tests changed and scan tests whose `//! scans:` line covers a file in X (that line trusted for what
  the test reads; guards.sh refuses a `root.join("…")` or `repo().join("…")` under no prefix of it), a
  `#[test]` function's own `include_str!` or `include_bytes!` of a changed file (that test), and a source's
  `CARGO_MANIFEST_DIR` or `".."` path inside a `#[test]` function over a file in X (that test). A path whose base
  can't be told (`join("..")`, `"{}/../x"`, a `CARGO_MANIFEST_DIR` whose parent is taken) is the
  whole repo; one leaving the repo from the crate's folder is its tail under any folder. Such a read
  outside a `#[test]` function, inside a `macro_rules!`, or in a crate whose targets aren't cargo's
  defaults for its folder (its name, no `[lib]`/`[[bin]]`/`[[test]]`, not both lib.rs and main.rs)
  runs the whole part.
So a test reused is one in a program no changed source is linked into and no changed file is read by.
Both parts run on a doubt: a symlink anywhere in the repo, an `include!` or
`#[path]` outside the package folders, a source reading the environment as it compiles (`env!` or
`option_env!` other than cargo's own `CARGO_*`),
`.cargo/config` naming paths. A part reused prints `REUSE`
with P and why it holds (main's changed files and the own ones, which tests ran again); a part
run says why it wasn't reused (no such pass, a lookup failing, the file that is an input). Its test,
`tools/dev/test/check-reuse.zsh`, runs the rule on toy repos (docs only, dev tools only, a file a
test reads, a module's change on main, a new file no module declares, the crate's root changed on
main, a Cargo.lock change, a file the root includes, a file a module compiles in, a binary's root,
an example, a module two levels from the test, a crate depending on the changed one directly, through
others or by a dev-dependency, a dev-dependency of a dependency, a crate linking nothing changed, a file
another crate's source names by `#[path]`, a binary's source and the integration test running it, a file an integration test compiles in, a
patched crate, a source reading the environment, the runner changed, an unknown
file, the branch changed after the rebase, its own edit of a module, of the crate's root, its
manifest, an included file or an integration test, fewer or more tests than the pass ran, the pass
with the fewest own changes, no earlier pass, an untracked file, and the reads above
that need a further look: `join("..")`, a deeper base, a symlink, a `#[path]` outside, a macro's
test, lib and main, a test folder, a renamed package, a `[patch]` path, a macro attribute's
folder) and checks the lists: every top-level entry of the repo is in `KNOWN`, and the runner
scripts' code names no repo script outside `RUNNER`.

publish.sh doesn't reuse: its suite is whole, the one run with nothing traced, which every lighter
rule above leans on. (#969 tried taking a passed publish's suite when no Rust build input differed;
4 of 27 publishes qualified on 6 Nov, and it would have trusted the `//! scans:` lines at the
one gate that doesn't: `cli`'s left out README.md, which it reads.)

Enforced twice: `tools/dev/report-guard.sh` (a SubagentStop hook) keeps a worktree agent with
commits beyond main from finishing until its HEAD passed, and the PM runs
`tools/dev/merge-ok.sh <commit>…` before cherry-picking: ok when a pass is recorded at the commit or
a later commit of its branch and holds, saying what that pass reused and from which commit; a pass
holds when it names its commit's tree and every pass it reused from is recorded and holds in turn
(the reason given when none does). report-guard.sh, check-reuse.py and check.sh's own reuse of a
tree checked before likewise take only a pass naming its commit's tree; passes recorded before
#980 without one (a dirty checkout's, or one whose HEAD moved) vouch for nothing.

SubagentStop fires at the end of every turn of a subagent, also one that only waits for a
background run's notice. report-guard.sh keeps an agent with unchecked commits working, and lets a
stop pass (#1522, #1576):
- while a check.sh, a remote-tests.sh or another `devjob.py wrap` of its own (no parent span) works
  in that worktree, started by anyone: its span's working folder, written beside its live file
  (`~/Library/Logs/scenic/devjobs/where/<span>`: devjob.py's wrap, check.sh's `dj_where`), is the
  worktree or in it, and its live file names a process still running as it started. A cargo's span
  (tools/dev/bin/cargo's), a part's, one whose pid is gone or started at another time, or another
  worktree's, doesn't count;
- while the PM holds runs: the main checkout's `.git/hold-runs` exists, its text saying why
  (check.sh refuses to start meanwhile, saying it);
- when a line of the last paragraph of the agent's last message (Claude Code's
  `last_assistant_message`, else the transcript's last assistant text since the turn began) begins
  `blocked on #N` (or `blocked by`, `waiting on`/`for`, `waits on`/`for`), or `blocked on: <what>`
  (not "nothing" or "none").

The hook can't stop a report
already delivered (SubagentHandback delivers it before the stop): the gate that holds is
merge-ok.sh before a merge. Tested by `tools/dev/test/report-guard.zsh`.

## Whose checkout: git writes (#980, 6 Nov)

A session writes with git only in its own checkouts. `tools/dev/git-guard.py`, run by the
PreToolUse hook `tools/dev/shell-guard.sh` (so no settings change), refuses a Bash command whose git
write (reset, checkout, switch, restore, commit, rebase, merge, cherry-pick, revert, am, pull,
clean, add, rm, mv, apply, stash but its list/show/drop/clear/create/store, worktree remove/move,
read-tree, update-index, checkout-index) goes to a checkout of this repo that isn't the session's.
That checkout is the one `git -C`, `--work-tree`/`GIT_WORK_TREE` or `--git-dir`/`GIT_DIR` names (on
the command or `export`ed earlier on the line), else where an earlier `cd`, `pushd`/`popd` or
`env -C` of the command line went, else the cwd; for `worktree remove|move`, its path. Whose:
- a subagent's worktree `.claude/worktrees/agent-<id>` (Claude Code made it): agent `<id>`'s (the
  hook input's `agent_id`) while it runs (on 6 Nov a reviewer started without isolation in another
  agent's worktree reset it while that worktree's check ran). Once the agent no longer runs, it is
  whoever's writes there next: a reviewer told to work on that branch, or the PM. A subagent's write
  claims it (`.git/worktree-owners/`, under the path's hash) while that subagent runs; meanwhile no
  other session writes there. Only the PM (or the agent itself) removes or moves one.
- a worktree a subagent made (a `git worktree add <path>` the guard saw, of a path not there yet,
  recorded in `.git/worktree-owners/`): that subagent's while it runs.
- every other checkout of the repo (the main checkout, the PM's `int-*` worktrees, those made
  before #980 too): the main session's. Main sessions are told from subagents only, not by session
  id, so a resumed, forked or compacted PM keeps its worktrees.

An agent runs (#1153) while, for some copy of its files in Claude Code's config folder (`~/.claude`;
resumed and forked sessions copy their agents' files, so one agent can be under several sessions,
in any project), all of these hold: that copy's session has a live process (`sessions/<pid>.json`
names the session, the pid is alive and its start time, `ps -o lstart=` in the C locale and UTC as
Claude Code takes it, is the record's `procStart`, so a reused pid doesn't count); its transcript
(`projects/<project>/<session>/subagents/agent-<id>.jsonl`) has an entry stamped since that process
started (`startedAt`; an agent cut off by a restart of its session has none); that last entry isn't
Claude Code's interruption mark (`[Request interrupted by user…`, what TaskStop leaves; an agent
resumed by SendMessage writes past it); and its `agent-<id>.meta.json` doesn't say `finished: true`.
No age limit: an agent waiting quietly for an hour on a background run still runs, and the files'
modification times aren't read (Claude Code rewrites old transcripts wholesale). An agent no
transcript names runs nowhere the guard can see; without a `sessions` folder, or a hook input
without `transcript_path`, the guard can't tell and takes the agent to run. A process that switches
to another session (`/clear`) rewrites its record to name the new one only: an agent of the old
session still running then would count as stopped.

To look at or test a running agent's commit, make a worktree of your own (`git worktree add <scratch
folder> <commit>`). A write whose folder the guard can't tell (a variable not set on the line, a
substitution other than `$(pwd)`, `cd -`, a `popd` past the line's `pushd`s) is refused: write the
path out. Git commands inside `$( … )`, `<( … )`, `>( … )` and backticks, `sh -c`/`bash -c`/`zsh -c` and `eval` are
checked; reads (log, diff, status, show, rev-parse, merge-base, branch, worktree list), other repos
and quoted or heredoc text pass. Not seen: what a script the command runs does with git
(publish.sh's snapshot worktree is its own), git in `python -c`, and a `cd` inside a
subshell `( … )`, which the guard takes the line's later commands to be in too. Test:
`tools/dev/test/git-guard.zsh`.

## One build folder per Mac (#915, 31 Oct)

Every agent worktree on a Mac builds into one folder outside the repo, ~/Library/Caches/scenic-target
(`SCENIC_SHARED_TARGET` overrides), through `tools/dev/bin/cargo`, which Claude Code puts first on
the PATH of every Bash command (`CLAUDE_ENV_FILE` = tools/dev/agent-env.zsh, below) and check.sh puts
there itself. Third-party crates and unchanged code compile once per Mac, not once per worktree.
- One build at a time in that folder: a second cargo prints
  `cargo: waiting for the shared build folder … (N s; place P in line; held by: <worktree> pid …
  cargo <args>)` at once and every minute, then `got the shared build folder after N s` (check.sh
  shows it on its terminal, not only in the part's log). On a 16 GB laptop this is the point: two
  heavy rustc at once restarted the M1 (31 Oct). A cargo started by a build under the lock passes
  through. The shim runs cargo as its child and lets the lock go when it ends.
- First come, first served (#941): fcntl doesn't queue its waiters (zsh's `flock -t` tries once a
  second), so on 4 Nov a cargo waiting an hour lost to newer ones. Each waiter takes a numbered
  ticket in `<shared folder>/.scenic-queue/` and holds an fcntl lock on it while it waits; only the
  first live ticket tries the build lock (every 0.2 s). A ticket whose lock can be taken is a gone
  cargo's (killed, even by `kill -9`) and is deleted by the next waiter, so it holds no one up. A
  cargo of an older shim (another worktree not yet on this one) doesn't queue and can still jump in.
  A waiter stopped (`kill -STOP`, Ctrl-Z) holds its ticket and so everyone behind it.
- A whole `cargo clean` in a worktree empties the shared folder, every worktree's build, but keeps
  its `.scenic-*` files (the lock, the queue, the holds, `.scenic-runs`): cargo's own deleted the
  folder, and with it the lock its waiters wait on (they gave up, and a cargo starting meanwhile
  made a new lock, building beside the clean). `clean -p`, `--workspace`, `--release`, `--profile`, `--target`,
  `--doc`, `--target-dir` and `--dry-run` are cargo's.
- A long hold is reported, never killed (#941): each cargo letting go appends its hold's seconds to
  `<shared folder>/.scenic-holds` (the last 100). Once the holder has held the folder longer than
  nine holds in ten of those (from the first line when none are recorded), and again each time its
  hold doubles, the waiting line adds `cargo: the folder has been held N s (…); its holder, pid
  P:`, then the holder's process tree (pid, `%cpu`, CPU time, command) and `using CPU: N%` or `using no CPU:
  it may be stuck`. Third-party crates compile in sccache's server, outside that tree. A stuck
  holder is for whoever owns it to kill (by its pid: the shim passes the signal on).
- Programs and tests run outside the lock (#937): `cargo run`, `test` and `bench` build under it
  with the shim as cargo's target runner, which records each program cargo would start (path,
  arguments, environment, folder); the lock goes, and they run as cargo would start them, from APFS
  clones in `<shared folder>/.scenic-runs/<pid>/bin/<its folder's name>/` (a run's program with
  the programs beside it; a test's in `deps`, as `store::spawn::in_test_program` reads it), so
  another worktree's build can't replace them meanwhile; the `CARGO_BIN_EXE_*` cargo and nextest
  set as a test runs name clones too, so a test reads its program's path from them
  (`std::env::var("CARGO_BIN_EXE_…")`), never `env!`'s compiled-in path, which names the shared
  folder's program (tools/app/guards.sh refuses it). `cargo nextest run` runs its test binaries from such clones,
  made as it lists them; the lock goes when its first test starts, whatever the binaries (#1108:
  a binary with `env!("CARGO_BIN_EXE_…")`, pipeline's and server's `tests/cli.rs` then, kept it to
  the run's end, so on 10 Nov a hung test held every worktree's builds 35 min). A signal to the shim (a `kill` of
  the pid `ps` shows as cargo) goes on to the cargo or program it waits for, and the shim keeps the
  lock until that is gone (the build scripts and rustc of a killed cargo still run on, as they
  would from a plain cargo killed by its pid). Kept under
  the lock: doctests (rustdoc compiles and runs them in one go) and programs for another target
  (wasm32). On 4 Nov a `cargo run --release --example` held the
  lock 24 minutes while two check.sh runs waited; with a 60 s `cargo run` and two toy checks
  started 2 s after it, the checks waited 58 and 59 s before and 1 and 0 s after (M4, 4 Nov).
  A run leaves its clones (#1131): a later run removes a gone process's folder 10 minutes after one
  first saw it gone ("A program that ran is kept 10 minutes", below).
- A hold (#1123): check.sh's clippy, prod (#1133) and its tests' build take one turn. `cargo --scenic-hold
  <ready file>`, started by check.sh, takes the lock in line as any cargo, writes the ready file and
  holds it while check.sh lives; the holder's line names check.sh's pid (its processes are what a
  long hold's report shows) and the hold's own, `(hold <pid>)`. A cargo with `SCENIC_CARGO_HOLD`
  naming a hold the holder's line still names builds without taking the lock; where it would let
  the lock go (nextest's first test, a test's or run's programs cloned) it lets the hold go (USR1).
  remote-tests.sh lets it go when the tests go to the test Mac, check.sh after its tests part (or
  as it exits); programs never get the variable. A waiter behind a hold waits through clippy, prod and the
  tests' build, which before queued apart (clippy waited 118 s on 10 Nov, then the tests' build 86 s
  more behind two agents); a long test run still holds no one up.
- Shared across worktrees, correctly (#1123): a workspace crate's artifact names don't depend on
  the checkout's path, so worktree B can use what worktree A built. Cargo judges freshness here by
  the sources' checksums (`-Z checksum-freshness`, unstable in cargo 1.98: the shim takes cargo's
  channel for a nightly's, `__CARGO_TEST_CHANNEL_OVERRIDE_DO_NOT_USE_THIS`, and makes
  `tools/dev/bin/rustc-checksums` the rustc wrapper, which gives `RUSTC_BOOTSTRAP=1` to the compiles
  carrying cargo's `-Z checksum-hash-algorithm` alone, not to a build script's version or feature
  probes, then runs the wrapper cargo's config names, sccache). By times, a fresh worktree's files
  are newer than any build and B's older sources passed for A's build, so until #1123 every
  workspace crate's fingerprint was deleted whenever another worktree had built last, and every
  crate compiled again (113 s in a check's tests part, 10 Nov). Cargo checks a source by a path
  relative to its package, or by a full path outside it, so a unit is tied to the checkout it was
  built in when its record names another checkout: it compiles in a file outside its package
  (agentcore's `include_bytes!` of web/buildpage) that differs from this checkout's (cargo would
  check A's copy), it was built with a variable naming another checkout (`env!("CARGO_MANIFEST_DIR")`,
  whose value cargo doesn't check), a build script's output names one, its build script watches a
  file by `rerun-if-changed` (judged by time, below: this checkout's copy, older than A's run,
  passed for A's), or it was built without checksums (an older shim, or a cargo not honouring the
  flag: then every unit is, and the folder rebuilds as before #1123). When the folder's last build
  (`.scenic-built-by`, `checksums <checkout>`) came from another checkout, the shim looks at every
  local unit's records (the workspace's and path packages outside it, geos-src; rustc's dep-info,
  cargo's own, a build script's output) under the lock and deletes the tied units' fingerprints,
  and a build script run's output too: cargo passes a unit's staleness on to its users by what it
  finds on disk, not by a missing fingerprint (#1123 review: a program including what a tied run
  wrote kept the other checkout's). They and their users compile again. (A shim from before #1123
  reads another checkout in `.scenic-built-by` whatever built last, and so deletes every workspace
  fingerprint before it builds, as it did.) A unit kept that compiles in another checkout's file (the same bytes then) is listed in
  `.scenic-elsewhere` and looked at again before each build, since cargo goes on checking that
  checkout's copy, not this one's. `.scenic-tied` lists the last look's units, with why. So tests
  read their files as they run, from their package's folder (cargo and nextest run a test there:
  `std::path::absolute("../../tools/status/test")`), never by `env!("CARGO_MANIFEST_DIR")`, which
  ties the unit (store::testkit's tied every test build). A build script's `rerun-if-changed`
  paths are judged by time even so, so such a script runs again in each checkout: agentcore's and
  geos-src's say `rerun-if-env-changed` of a variable set by nothing (cargo runs a script it
  compiled anew by itself, judged by content), as `rerun-if-changed=build.rs` ran GEOS's CMake
  build and every crate linking it again in each new worktree. geos-src's compiles in GEOS's
  `source/Version.txt`, so a new GEOS runs it again; an edit in `source/` keeping the version, only
  with `GEOS_SRC_RERUN` set to a new value. Measured (M4, load 55-85, 11 Nov; the test build of agentcore, pipeline, store,
  terrain, jobrt and buildstore in a scratch shared folder): a new worktree's first build after
  another's, the same sources, 139 s and 20 workspace crates compiled before, 1 s and none after;
  back in the first worktree, 140 s before, 0 s after. Test: tools/dev/test/shared-target.zsh
  (check.sh): the same sources in two checkouts fresh, a differing file outside the package and an
  `env!` path compiled again with the crate using it, a build script watching a file older than the
  other checkout's run run again with the program including its output, back and forth; in one
  checkout, a source edited to the same size and dated back compiled again.
- Outside `.claude/worktrees/` (the main checkout) cargo builds as it would, in its own folder,
  without the lock, only recorded (as the shim's child: Dev jobs, below). Passed straight to cargo:
  commands that never build (the shim's `reads`: fmt, metadata, tree, update, version, …, found
  after cargo's own options, `--color never fmt` too) and any command asking `-h`/`--help`/`-V`/
  `--version` (remote-tests.sh's `cargo nextest --version` waited behind builds, 4 Nov). Under the
  lock: the shim's `builds` (build, check,
  clippy, test, bench, run, doc, rustc, rustdoc, fix, clean, install, package, publish, report,
  miri, nextest) and any subcommand in neither list (another `cargo-*`, a config's alias), which
  says so. shared-target.zsh checks that every built-in of `cargo --list` is in one list.
- A worktree's own `target/` isn't written: run a built program through `cargo run` (which runs
  a clone), never `target/…/<bin>` or a path in the shared folder, which the next worktree's build
  may have replaced. remote-tests.sh builds on the test Mac in its own folder; the shared one is
  never copied there.
- sccache still wraps rustc inside `.claude/worktrees/` (the untracked
  `.claude/worktrees/.cargo/config.toml`, #439; ~/Library/Caches/scenic-sccache, 10 GB cap): it
  refills third-party crates after a sweep. It can't share the workspace's crates across worktrees
  (#1123): it passes incremental compiles (the workspace's, in dev and test) and binaries (every
  test program) through uncached, and hashes every `CARGO_*` variable, `CARGO_MANIFEST_DIR` (the
  checkout's path) among them; its Rust hit rate on the M4 was 4 % (17 of 426, 10 Nov).
- Room (#954): tools/dev/sweep-targets.sh (launchd, every 20 min) keeps the Mac's room target free
  for the pool. Once free disk falls below the room target (`room-target.json` in the agent's
  folder, the build page's "Disk room target") plus the sweep's margin (`sweep-margin.json` beside
  it, set on the build page's Machines tab, Settings, "Dev sweep margin"; none set:
  `SWEEP_MARGIN_DEFAULT_GB` in crates/agentcore/src/agent/settings.rs, which the sweep reads from that
  line), it removes the shared folder's entries (each profile's deps, incremental, build,
  .fingerprint and examples children, and the programs linked beside them), the least recently
  used (read or written) first, until free space is back above both; still below, it empties the compile cache.
  With no room target it keeps the margin alone free. The folder's lock is only tried: held, the
  log says so and the next run tries again (the compile cache still goes); taken, the entries unused since they were listed are only renamed
  into `.scenic-sweep-trash` under it and deleted after. Each removal, with why, goes to
  `.claude/sweep-targets.log`; `sweep-targets.sh --dry-run` prints what it would do. Nothing of the shared folder is removed by age alone. Test: tools/dev/test/sweep-targets.zsh (check.sh), on a fake disk.

## Dev jobs: every run recorded (#946, 5 Nov)

The dev job dashboard (the dev tools app's `/jobs/`, tools/devtools/README.md) shows every run of
check.sh (each part, its compiles from cargo's output), publish.sh (each step), remote-tests.sh
(the waits for the test Mac's key and a slot, the copy, the run there, each compile, suite and
test from what it prints: cargo test's tests by when they ended, nextest's by their own times) and
every cargo build through tools/dev/bin/cargo (in a worktree: its wait for the shared folder, a
check's hold of it (a `cargo` span of its own, its wait and its `held` time), the reset of the units
tied to another checkout, the build with each crate compiled from cargo's `--timings` report, which
the shim adds and moves out of the shared folder, each program run: a test binary a suite; a
measurement run, an example or a release run, and a backtest, `--replay` or a backtest test, so
named; in the main checkout: the build and its crates), and in any of them the phases a job says in
`progress:` lines (#1538, `devjob.py`'s `phases`: a new one each time the line's unit up to its first
count changes, one open a source, the unit's words before its "(", so sources said in parallel don't
cut each other; a test's, run with `--nocapture`, under its suite and ending with it, so a 19-min
test reads by its own stages once it says them; none from nextest's captured output, said after the
test ended; tools/app/guards.sh says each of its checks, and check.sh's web part each step). A wrap
inside a wrap records the progress it passes on, and writes its start and end into the outer's mark
file (`SCENIC_DEVJOB_OUTER`); the outer leaves out the progress said in those spans (and a second
after), keeping its own lines before and after, so a phase is recorded once, under the inner's suites
and runs. A span started inside another's (a cargo in a check's part) is part of it: each job exports
its id as `SCENIC_DEVJOB_PARENT`. A run of its own says who ran it: its checkout, branch, commit,
task (`SCENIC_TASK`, else the latest `#<n>` in the branch's commits since main) and whether an agent
did (Claude Code's `CLAUDECODE`). A span is on the Mac it ran on (#1086): remote-tests.sh's run on
the test Mac and its compiles, suites and tests are that Mac's; the job says the test Mac's name
(`ran_on`) as soon as its run starts there.
- The scripts record through `tools/dev/devjob.zsh` (`dj_start`, `dj_end`, `dj_span`, `dj_attr`,
  `dj_wrap`) and `tools/dev/devjob.py` (`wrap`: a command run as a span, its output passed on as it
  comes and read after; `sampler`). Each event is a JSON line appended to this Mac's spool,
  `~/Library/Logs/scenic/devjobs/spool.ndjson`; the sampler (one a Mac, started by the first live
  span, gone once none is) sends it every 2 s, samples the Mac's load, memory and swap every 10 s,
  reads cargo's timing reports and ends a span whose process is gone (`gone`). The app away, the
  events wait, one batch (`sending-*.ndjson`) and the spool, which grows meanwhile (a few MB a day of
  jobs, no cap: the app away for long is worth fixing, not hiding), for the next sampler; nothing
  in a job waits on the network. Its own log: `~/Library/Logs/scenic/devjobs/sampler.log`.
- **Recording never stops a job:** an event that can't be written (a full disk) is dropped, the
  dj_* functions return 0 (publish.sh runs under errexit), and `devjob.py wrap` runs its command
  whatever the spool. What a job pays: a `python3 devjob.py who` (~0.1 s: git's branch and commits)
  at a run of its own's start, a line appended per event. A wrapped command (check.sh's parts,
  remote-tests.sh, publish's release build and clippy) writes to a pipe, its stderr with its stdout:
  no terminal, so cargo prints no colour there. A name past the app's 2000 characters is cut there
  (devjob.py's `NAME_MAX`, devjob.zsh's `dj_name`, #1123): a cargo's name is its command line, and
  the app refused check.sh's nextest (4 KB with its filterset), losing its span and every span under
  it, the tests part's wait for the shared folder with them (45 refusals on 10 Nov).
- **A test that runs a recording script** (check.sh, publish.sh, remote-tests.sh, the shim) sets
  `SCENIC_DEVJOB=0` (nothing recorded) or a scratch `SCENIC_DEVJOB_DIR` with `SCENIC_BOARD` on a
  closed port, as `tools/dev/test/shared-target.zsh` does to check the shim's records: a test's
  toy runs are not the owner's. remote-tests.sh doesn't send `SCENIC_DEVJOB*` to the test Mac.
- The shim runs each program as its child, the last too (it had replaced itself with the last, so
  neither its time nor its status could be known); a signal to the shim goes on to it.
Test: `tools/dev/test/devjob.zsh` (check.sh when the recorder changes; publish's other tests):
devjob.py's own (`test_devjob.py`: reading outputs and timing reports, the wrapper, the sampler's
send and its end of a gone span) and devjob.zsh's events, whatever the names hold.

## Tests on the test Mac (#442, 19 Oct)

check.sh's `tests` part and publish.sh's nextest suite run on the test Mac through
`tools/app/remote-tests.sh <key> <tree> <command>` (tracked). Key: check.sh's is the worktree's
folder name and `.check` (`main-checkout.check` for the main checkout), an agent's own runs' the
worktree's folder name, `publish` for publish's snapshot. check.sh's own key (#1524): one shared with
the agent's runs kept #1076's check 490 s behind its agent's 22-min run. Both of a worktree's keys
are its own for the disk rule and the drop below.
- One run per key at a time: a lock on the test Mac (`~/scenic-check/<key>/.busy`, naming this Mac, the
  process, its start time and a nonce), taken before the copy and held to the end. A second run of
  the same key prints "key … is in use … waiting" and waits (30 min, then refuses: below). A lock whose
  process on this Mac is gone (or is another process under a reused PID), or older than 6 h, is
  taken over.
- The copy: the tree's tracked and untracked-not-ignored files and symlinks (uncommitted edits
  included) rsync into `~/scenic-check/<key>/src`; files and symlinks not in that list, then empty
  folders, are deleted there. Once the run has a slot, that copy goes into the slot's build folder
  (below), whatever else was there deleted. Both by content (`--checksum`), times not kept (#983): a file written is
  dated when it arrives, after every build in that folder, so cargo rebuilds it; one whose
  content is there already is left alone, its crate not rebuilt. (Kept times let a file edited
  during a run arrive at the next dated before that run's build: cargo took it for built and the
  next run tested the old binary.) Costs ~0.1-0.5 s a run over `-a` (the 46 MB tree, M1
  to M4), ~0.3-0.8 s on a cold copy (~4 s with `-a`). Tested by
  `tools/app/test/remote-tests.zsh`: a toy crate, an edit dated back, and a real `cargo test` of a crate over a dependency, whose test
  passes only on its own tree's value, in one folder: two trees taking turns, a dependency edited keeping its size, then its date too,
  a file back to an earlier version with an older date, a module moved, a source a test overwrote. The same turns with times kept fail it (#983's bug).
- The build folders are the slots', not the keys' (#969): `~/scenic-check/.build/<slot>/{src,target}`,
  one per test slot, the same paths whichever tree comes, kept between runs. A key takes the slot it
  last used if it is free (a `<worktree>.check` key with none yet, its worktree's key's: where its agent
  last built), else the least recently used. rustc's incremental state holds only for
  the folder it was made in, so a folder per key compiled every workspace crate anew at a key's first run;
  here a run compiles what differs from the slot's last tree, publish's too. The target is set by
  `~/scenic-check/.build/<slot>/.cargo/config.toml`, not CARGO_TARGET_DIR (sccache hashes every CARGO_*
  variable, so a value per folder missed the cache: 0 % Rust hits on the mini, #887); rustc
  through the test Mac's sccache, third-party crates for an emptied folder. A folder held 7.1-7.9 GB
  through the runs measured below, with a variant of the crates a package set without pipeline changes the
  features of. Cargo never deletes what it built, so it can grow as dependencies change (a key's folder kept for
  publishes reached 14 GB); only the room rule below removes one, and never the one a run is building in.
- A slot is its build folder's lock: mkdir takes it, and it's freed only once nothing the run started is
  left. As a run ends or is stopped, its process group goes first (TERM, 15 s, then KILL; nextest stops the tests, each in a group of its own, within 10 s); a run killed outright has
  its watcher do that, and the next run takes the slot only when the group is gone. A run whose slot isn't its own at the end gives no result.
  Tests: `remote-tests.zsh`, `remote_main` itself in a fake home (each of these, five runs at once on three slots). The dev job sampler
  leaves the group as it starts (it's the Mac's, not the run's).
- The run: its command at the default QoS, its builds below it (#1583: rustc at utility priority,
  `taskpolicy -c utility`, as the pool's jobs, through RUSTC_WRAPPER, `~/scenic-check/.rustc-utility`,
  which runs the test Mac's sccache; the build scripts cargo runs, build.rs programs, not wrapped:
  at the command's QoS; a run on the test Mac itself too, which before built at the default QoS, so
  faster alone, about 1 / 0.65 by the spinners below, not measured on a build; the test Mac's agent's
  loop, the lead's on the mini only, now meets tests at its own QoS), 8192 open files, `mise env` of the tree, with this side's exported RUST_LOG,
  RUST_BACKTRACE, RUST_TEST_THREADS, RUST_MIN_STACK, CARGO_TERM_COLOR, CARGO_INCREMENTAL,
  CARGO_BUILD_JOBS, CARGO_PROFILE_*, NEXTEST_* and SCENIC_*. Both sides print their rustc, cargo
  and nextest versions and whether the NAS is mounted. A stopped run is stopped on the test Mac too.
- The test Mac's capacity (#1539): as many runs at once as it has slots, the rest queued (30 min, then
  refused), each with its share of the cores as test threads (`NEXTEST_TEST_THREADS` and
  `RUST_TEST_THREADS`): the checks' runs together stay within its cores. Every run takes a slot: a
  check's, an agent's own key's, and one on the test Mac itself (#1563: there remote-tests.sh runs
  the command in its own tree, no copy, but in a slot and with its share, freed as it ends). The slots: one per 4 cores
  and per 12 GB of memory, the fewer (the M4, 14 cores and 48 GB: 3 slots), or as
  `~/scenic-check/capacity` on the test Mac sets them (lines `slots=<n>`, `threads=<n>`,
  `publish_threads=<n>`, `publish_wait=<minutes>`, `measures=<n>`, any of them, each
  a whole number from 1 to 999; spaces, CRs and `#` comments left out; a key given twice, the last
  read; read by each run as it starts, and each line it doesn't take, or a key given again, printed
  with its value; a folder or unreadable file in its place said, and the capacity derived).
  Measurement runs (#1575; their marks: "A measurement run" above) take a measurement turn before
  their slot, `measures=` of them at once (1 by default): a second waits for the first's turn
  ("a measurement run (…): the test Mac's 1 measurement turns are taken (<key>): waiting", 30 min,
  then refused), holding no slot meanwhile, so the checks go on beside the one that runs, within the
  slots, and publish's tests never wait for one that waits. Behind publish's run a measurement run
  takes no turn, as no run takes a slot (said at once and every 5 min, that wait not counted in its
  30 min). The turn
  (`~/scenic-check/.slots/m<n>`) is freed with the run's slot, a gone run's as a gone slot is. Its
  line says it ("…; a measurement run, turn 1 of 1)"); the dev jobs page shows the wait as "a
  measurement turn" and the turn on the run (`measure`). A measurement run under way when publish's
  starts goes on to its end, as a check does, and publish's tests wait for it. The turns hold only
  for runs from branches with #1575 (the test Mac's side is sent with each run): an older branch's
  measurement run takes a slot alone.
  A run's share is of the cores the pool's jobs leave (#1563): they run at utility priority and the
  tests above it, so a share past those cores would take theirs. The pool's busy cores are read from `ps` as
  the run starts (the `%cpu` of the Mac's `scenic agent` process and every process under it, a
  decaying average over about a minute; read only), and a check's threads are those cores left over
  the check slots taken as the run starts, its own too, and over the two threads each test takes
  (RAYON_NUM_THREADS 2), within what the other live runs' tests take (each slot's `cores` file, a
  slot without one a slot's share), rounded down, one at least (14 cores: alone 7 test threads; a
  run starting beside it 1, beside one of 2, 3). A run keeps its threads to its end, so one coming
  later gets what is left. Sized by every slot instead, a lone check's tests (#1582's set at
  333bb3898, 21 Nov, the M4 otherwise quiet) took 170-176 s at 2 test threads against 81-92 s at 5.
  That bounds the tests (#1583):
  every slot's at once, a test's own threads counted, stay within the cores the pool's jobs leave,
  so they outrank the jobs only there (a share past it would starve the jobs, and the next run would
  read their CPU as fewer busy cores and take more). A caller's own `NEXTEST_TEST_THREADS` and a
  capacity file's `threads=` stand outside that bound.
  Lowered, the build folders of the slots above go at the next run, but one a live run holds: a
  slot whose run is gone is freed first, as when a slot is taken. Publish's run (key `publish`, publish.sh's alone: it
  is refused without SCENIC_PUBLISH) has a slot of its own besides, slot 0 with its own build folder,
  and the test Mac to itself (#1563): it never waits for a slot behind a check, and its build starts
  at once; while slot 0 is held no other run starts (it says "the test Mac is publish's run's (slot 0 since …): waiting for
  it to end", that wait not counted in its 30 min), and publish's run takes every check slot as it
  frees, so a run from a branch without #1563 waits too (every version since #969 takes a slot). Runs
  under way when it starts go on to their end, and its tests wait for them: its command builds first
  (`cargo nextest run --no-run`), then runs `$SCENIC_TEST_MAC_ALONE`, which waits until every check
  slot is publish's (saying, at once and each minute, which runs it waits for: slot, key, since when),
  then prints the test threads its tests take: the cores the pool's jobs leave then, half of them at
  least (the lead counts at most half a Mac's cores as busy outside the pool:
  `coord::sched::outside_cores`), or `publish_threads=` as set; past `publish_wait` (30 min by
  default) its tests go on beside what is left, saying so. Those threads are held from the pool's
  jobs there (#1570): it writes `test-hold.json` in the test Mac's agent's folder (`{cores, pid,
  at}`, the run's process; none on a Mac with no agent's folder, said), and the agent keeps those
  cores free of its jobs as it keeps the owner's in-use share (docs/pool.md §7.1, Publish's tests'
  hold): its jobs' threads lowered to the cores left at once, a job starting there on them, the
  lead's grants there counting them out, no job stopped or refused. So a test's own threads
  (RAYON_NUM_THREADS) are two: its share of the cores held is one. The hold goes as the run ends,
  by a signal too (`free_mine`); a run killed outright leaves a file whose process is gone, which
  holds nothing. Its line says it ("… N test threads (…), held from the pool's jobs (<file>), 2 a
  test"). A run can't yield mid-test instead: a
  stopped test's clock goes on, so nextest's bound and the tests' watchdogs fire as it resumes, and
  nextest has no hold between tests its timer doesn't count. Its slots are freed with slot 0 as it
  ends, by a signal too; killed outright, they name a gone process and the next run frees them. The
  dev jobs page shows the wait as "the test Mac to publish alone" under publish's run, with the pool's
  cores and the threads taken, and a run's wait behind it as "a test-Mac slot". Each
  run says its slot, the slots and its threads, and where each was set ("on the test Mac … slot 2 of
  3, 3 test threads …; capacity: slots derived: …; threads derived: …; the pool's jobs keep … cores
  busy"); the dev jobs page records them on the run (`slots`, `threads`). The capacity holds only for runs from branches with #1539:
  the test Mac's side of the script is sent with each run, so a branch not rebased onto it still
  runs in 3 slots, with nextest's own threads (every core).
  A caller's own `NEXTEST_TEST_THREADS` or `--test-threads` stands. Builds aren't shared out: cargo
  builds with every core, below every run's tests (a check's compile is most of its time on the test
  Mac, and its tests are what time out). On 20 Nov three runs of 14 test threads each, the plan
  tests' own threads and the builds beside them put the M4's load at 108-229 on 14 cores, and tests
  of 14-17 s alone timed out at 3 min.
  Builds below tests (#1583, measured 21 Nov on the M4 beside live checks): QoS orders the CPU there,
  nice doesn't (14 spinners a side for 15 s: nice 0 against nice 20 split the cores evenly at utility
  and at the default QoS; the default QoS against utility took 27 to 1; utility alone did 0.65 of
  the default's work; background or DARWIN_BG left a lone build 2-5 % of utility's). One check's
  tests (#1582's agentcore, pipeline and jobrt set) beside another slot's agentcore build: with
  both at nice 20 utility, tests 134-181 s alone and 187-331 s beside (median 294); with the build
  at utility and the tests at the default QoS, 81-85 s alone and 78-126 s beside (median 83); with
  CARGO_BUILD_JOBS 5 (cores / slots) instead, 96-128 s alone and 98-236 s beside (median 218). The
  build beside the tests: medians 155, 142 and 122 s; alone, six builds each, the variants alternated, medians 94, 80
  and 84 s. No TIMEOUT in any. So builds go through `low_builds` (above), and CARGO_BUILD_JOBS
  stays the caller's. (Those runs took 5 test threads a slot, as the capacity gave then; it sizes them by the slots taken since, above.)
- The result: the test Mac's side ends with a status line (read, not shown); the exit status is the
  command's. Without one (connection lost, no tree, no slot) the run is refused.
- Connecting never hangs (#637): a fresh ssh asks the ssh agent (1Password), which, locked, waits
  for an approval for ever. The probe (a fresh connection) has 20 s (`SCENIC_TEST_PROBE_S`, a test's shorter), the lock calls 60 s, and the run
  must print its first line (`remote-tests: connected to the test Mac`, at once) within 120 s; past a bound it is refused, saying why.
- Runs here instead only on the test Mac itself (the M4 since 31 Oct; publish runs on the mini, so
  its suite goes to the M4: in a slot there, above) and when the PM asks for the run here: `SCENIC_CHECK_LOCAL=1` (also
  `SCENIC_TESTS_LOCAL=1`), or its `.claude/tests-local` ("Where a test run goes", above).
- **Refused** otherwise, whatever keeps the run from the test Mac (the owner's rule: tests run on
  the M4; task #668's review found a run here in its place passing check.sh with nothing in its
  summary): no connection within the bounds, the key's lock or a slot not had within 30 min, the
  copy failing, a run ending without a result, a tree with `data/build` (ignored test data the copy
  wouldn't carry), a path with a newline, a tree that isn't a git checkout (no files to send). It
  runs nothing and prints `remote-tests: NOT RUN: <why>. …`, exit 3: check.sh's tests part and
  publish's suite fail with that line.
- Disk on the test Mac (#912): before a run, other keys' folders go until the test Mac has its
  agent's room target free (`room-target.json` in its agent's folder, set from the menu bar) plus
  what the run needs (its build folder; an empty one, the largest there): first those
  whose worktree is gone (a worktree's key records its origin, the calling Mac and repo; each run
  sends that repo's worktrees), then the least recently used, then the other slots' build folders,
  least recently used first. Never a locked key (a lock younger
  than 6 h) nor a slot in use; a folder is removed by taking its lock or slot first. The sweep also drops a removed
  worktree's keys (`remote-tests.sh --drop <key>`: `<key>` and `<key>.check`). Tests: `tools/app/test/remote-tests.zsh`.
fmt, clippy, guards, web, swift and python stay on this Mac.

## A test that can't flake (#662, 25 Oct)

The suite runs as many at a time as the test Mac's slots (three on the M4; none beside publish's tests, #1563), beside builds (at utility priority, below the tests: #1583) and the pool's jobs: what takes milliseconds
idle takes seconds there. Every flaky test so far measured that machine. The way to write a test
that can't is the shortest one, in `store::testkit` (test builds only; other crates' tests get it
through their dev-dependency on store, `features = ["testkit"]`):

- **Time in code under test: a `store::clock::Clock`.** Code whose decisions turn on how long
  something took or waited reads the time and sleeps through one; its test hands it a
  `clock::Virtual`, which moves only when slept on (`at`/`after` run the other party at named
  moments). Such a test never sleeps and can't race.
- **Waiting for something on the real clock: `eventually(what, cond)` or `wait_for(what, || Option)`.**
  They poll every 10 ms under `WATCHDOG` (2 min), which only turns a hang into a failure. Never a
  loop of your own with a deadline: `while t.elapsed() < 5 s` is what failed agent::stray's test.
- **A thread or callback saying "done": `Signal`** (`set` / `wait(what)`), not a flag polled
  with sleeps. For "has it NOT happened", a sleep marked `// (absence)` is fine: a slow Mac can only
  make it pass.
- **A stand-in child process: `testkit::sh(script, args)`.** It runs in its own process group; the
  script makes `$READY` once set up (`: >"$READY"`), `ready()` waits for that, and dropping it
  (a panic included) kills the whole group and reaps it. No fixed head start, no leaked `sleep`.
- **A child's start is never inside a short bound (#1157).** On the test Mac loaded with three suites and builds (#1157: its runs then at nice 20 utility) a
  `/bin/sh` took 25 s to start, and a call is often several starts (a job's head, `taskpolicy`, its
  shell; a fake `ssh`, the `sh` it runs, its `cat`). So no bound under the watchdog covers a child
  that must start, print, reach a state or end for the test to pass: the test waits on the child's
  own signal (its ready file or line, its exit, a state it reads under `eventually`), and a bound
  it hands the code under test with a child inside (an ssh's start bound, a call's deadline, a kill
  loop's, a stop's grace, `curl -m`) is `WATCHDOG`, or the real one when that is longer; a real
  bound of a minute or more on a single start stands (buildstore::nasssh's `SSH_START`).
  Only a test whose claim is the bound gives a short one, and then to a child that hangs, never to
  one that must answer in time (a hung NAS call: `buildstore::out::short_nas_calls`, this thread's
  calls only). A time compared with a child's start (a group's `started`) is read before the child
  starts, never guessed back from now. A signal goes to a child once it said it runs: a SIGSTOP
  while its program still starts (macOS's `/bin/sh` execs bash) reads stopped, then runs on.
- **"It didn't wait": `ended_before(t0, never, what)`**, half of what waiting would take, never
  a fixed "fast" bound.
- **"It came from the event, not a timer": switch the timer off** (`#[cfg(test)]` hooks such as
  control's `never_sweep()` and the beat's `never_tick()`), so anything that happens at all was the
  event's doing and the test needs no "within a second".
- **A hung NAS: the agent's `nasread::fake::hang(prefix)`**, every call under it held, each given
  up at its real deadline (`nasread::DEADLINE`, 20 s). Where the claim isn't how long the loop is
  stuck (a pause answered by control's watcher with its sweep off, a job's end woken by the
  reaper), `.deadline(d)` gives the held calls a short one, test builds only (#969:
  `a_job_is_reaped_while_the_nas_hangs` waited out 225 s of them); "it made no NAS call" is
  `fake::held_here()` unchanged across it, not a time.
- **"It measured at least this much": make the thing measured last that long by construction.**
  A sleep inside a wait is at least the sleep; two waits at once are held open by events (one
  begins, signals, and ends only when the other has ended), never two sleeps hoped to overlap; CPU
  time is spun until the process's CPU clock has moved, never for a wall-clock span a loaded Mac
  may not give it (tools/check/timings_py.py). A load can then only make it longer. "It costs little"
  is CPU work per call, by this thread's CPU clock (`testkit::thread_cpu_ns`), never a wall-clock loop.
- **Process-wide settings:** pass the value in. Where the code reads an environment variable, a
  test sets it with `EnvVar::set(k, v)` (restored on drop, tests taking turns), and only for a
  variable no other test in that binary reads. A static a test changes is thread-local where
  it can be (the agent's `TEST_ROOT`), so tests in one process can't see
  each other's; the one that can't, the plain-open cap, is set through a guard
  (`store::range::cap_plain_opens`) that tests take in turn and that restores it on drop (other
  tests in a `cargo test` process run under it meanwhile: a lower cap only closes files sooner).
- **Hermetic by default:** temp folders (`tempfile::tempdir()`; for a program the test runs,
  `store::testkit::ran_dir`, below), never the real NAS or app home
  (`agent::is_live_path`); coordinators, brokers and viewers on loopback ports from `coord::test_port()` (each test agent
  its own, its `coord_port()`): the test program holds each such port for good, a stopped one's
  listeners kept for the next on it (`coord::KEPT`), and refuses a listen anew on any other but
  port 0 (#914); no
  `.local` names (`net::urls` gives 127.0.0.1 in tests).
- **Never a live program's port (#906):** the tests run on the Macs beside the live agent (the
  mini runs check.sh's remote tests and publish's suite), and a test listening on 127.0.0.1:8090
  took the agent's jobs' connections. `store::spawn::POOL_PORTS` (the coordinator's 8090, the
  map's 7311, the dev tools app's 8077): a test program's `store::spawn::listen` on one panics, and
  `tools/app/guards.sh` refuses test code naming one on a loopback or wildcard address (or
  `coord::PORT`, `DEFAULT_PORT`) unless the line says `pool port: not bound`. The coordinator and
  the map's server hold 127.0.0.1 beside their wildcard socket, so no other process takes it; a
  server that finds it taken waits, serving nothing, till it's free.

`tools/app/guards.sh` (publish and check.sh) runs `tools/app/test_timing.py`, which refuses what
these replace: an assert of a short `elapsed()` bound, a fixed sleep then an assert, and (#662) a
wait's own watchdog under a minute (`Instant::now() + 20 s`, a loop on `elapsed() < 5 s`,
`recv_timeout(10 s)` expected to succeed). A bound that isn't a wait says why: `// (bound ok: …)`.

### Every test bounded (#1108, 10 Nov; #1112, 11 Nov)

`WATCHDOG` is checked between looks: a look that never returns (a call blocked in the kernel, a
lock never let go) defeats it. So nextest bounds every test itself (`.config/nextest.toml`, read by
check.sh's and publish's `cargo nextest run`, here and on the test Mac): SLOW each minute, ended
(SIGTERM, 10 s, SIGKILL) and failed as TIMEOUT at 3 min, over `WATCHDOG` (2 min), so a waiting test
fails itself first, saying what for. That bound is the guard on the budget below: a test over it
fails, and is never given more. `cargo test` runs have no such bound.
- **The budget (owner, 10 Nov): every test under 10 s alone on the M4 unloaded.** The bound is
  that with room for the loaded test Mac (three suites at nice 20 beside builds): over 8-10 Nov's
  runs (the dev jobs' test spans) a test took up to 4 times its time alone at the median, 7 times at
  the 90th percentile. A test past the budget is made smaller, never given time: one that reruns a
  whole job per safe point stops at a few (the first, the last, midway, a seeded sample); one on a
  full-size fixture takes a small or mostly empty one reaching the same code; one at live scale
  asserts the same properties on a small synthetic input, and its live-scale run is a benchmark,
  `#[ignore]`d, run by hand through tools/app/remote-tests.sh (`cargo nextest run -p <crate>
  --run-ignored only <its full path>`, docs/nas-access.md §3); one waiting on a timer it doesn't claim (a beat's
  period, a deadline, a poll) is given a test's own short one (`beat::Handle::tick_every`,
  `nasread::fake::Hung::deadline`, a coordinator's `Shared::headers_max_ms`, `SCENIC_TEST_PROBE_S`),
  every timer scaled together, so the margin between what is measured and what would show a
  failure stays as it was (the beat's tests: a gap allowed of 1.5 s against a hung call held 2.5 s,
  as 11.5 s against 20 s before; a 1-s hold under a 3.5-s gap allowed had proved nothing). Every assertion stays: what the smaller test still proves, and how, is said in its comment.
  A test over every change of a fixture takes a sample of them but before a publish, which runs
  them all (`SCENIC_PUBLISH`, set by publish.sh's run; #1539: pipeline's plan tests over each
  manifest entry changed, removed and added back, `agent::build::tests::Fixture::entries`, one in
  six). A test's own threads are its share of its run's cores (#1563): remote-tests.sh exports
  `RAYON_NUM_THREADS`, the run's cores (less the pool's jobs) over its test threads, two at least
  (a test's parallel code runs parallel, as the code it tests does), which rayon's pools in the code
  under test and the plan tests' own threads (`case_threads`) take (a caller exporting its own keeps
  it; without it, at most 4). On the M4 that is 2 in every run: a check's 14 cores / 3 slots = 4 over
  5 test threads, under 1 before the floor; publish's tests' are 2 as set (their cores held from
  the pool's jobs are as many as their test threads: above, Tests on the test Mac). Nextest already runs a test a
  thread: in publish's run 14 tests at once of 14 threads each had put the M4's load at 64-147 with
  nothing else on it, and the plan tests ran about 10 times their time alone (the 20 Nov 11:24
  publish). Where every change
  alone is still past the budget, the test is cut in parts, a test each (#1560: the plan tests'
  `agent::build::tests::Part`, `an_incremental_plan_…_1_of_2` and `_2_of_2`), each taking every
  `of`th case, so the parts together check every change; its threads take the next case left as
  they finish one, the costliest first (`on_case_threads`), and its fixtures are built once.
  **The budget measured (#1553):** the bound alone let a test of 9-16 s alone (the plan tests, 20
  Nov) pass every run until the M4's load reached 108-229 and they timed out. So publish.sh, after
  a suite that passed and once a measure is due, runs `tools/dev/test-budget.py`: the slowest tests
  of the last publishes' suites (from the dev job records: each test's median there, those at or over
  the budget, the slowest few, less those measured under it in the last few measures, so the measures
  go on down the list), each run alone (`--test-threads 1`, with the threads a test takes on an
  idle M4: `RAYON_NUM_THREADS` at every core, not a test's share in a suite) in publish's slot on the test Mac, on the
  build the suite just made, within a bound of its own (its run stopped past it, by its PID, what it
  timed kept); any over the budget is flagged on the dev job dashboard (its "Test budget", the latest
  measure) and in publish's output, never failing it. Its settings, each shown with the measure, are
  `tools/dev/test-budget.json`: `budget_s` 10, `every_h` 24, `publishes` 3, `slowest` 20 (on 20 Nov,
  72 tests had a median of 10 s or more in the last 3 publishes' suites; the 20 slowest alone, a few
  minutes once a day), `rest` 3, `max_min` 10. A measure that timed nothing (refused, cut short) is
  not the last for `every_h`; with the dev job records off (`SCENIC_DEVJOB=0`) nothing is measured,
  as they hold its due time. Alone means one test at a time on a test Mac with no other run (#1563: it
  waits through `$SCENIC_TEST_MAC_ALONE` until publish's slot holds every check slot, that wait within
  `max_min`); the pool's jobs still run beside it, the test Mac's load as its run began and ended
  recorded and shown with it. Its test:
  `tools/dev/test/test_test_budget.py` (check.sh's `testbudget` part). Three tests it would have
  flagged were made smaller (#1553, alone on the M4 under the same load before and after:
  `depth::lakes::tests::the_small_lakes_resume_where_a_stop_left_them`, its empty z10 tiles no
  longer given a 64 MB canvas each; `available::built::tests::only_the_z6_tiles_a_dataset_moved_in_are_made_again`
  over a small coast, not the whole earth's land; `regions::water_tests::a_remainder_is_kept_as_a_piece`
  on its folder alone).
- **A stopped coordinator refuses at once** in a test program too: the listeners it keeps for the
  next coordinator on the port (`coord::KEPT`) take each connection and close it, as a port nothing
  listens on refuses it (#1112: its clients had waited out their 15-s timeout in the backlog, 15-60
  s of each test asking a stopped lead).
- **No signal ends a process stuck in the kernel** (`ps` state U, then E as it exits): nextest
  waits on it, its run with it. A test's run never holds the shared build folder's lock (above),
  so such a hang delays only its own run, never another worktree's build.
- **What a test calls must not block in the kernel on the NAS.** On 10 Nov
  `agent::stray`'s test, through `jobrt::sys::openers` (libproc's
  `proc_listpidspath(PROC_ALL_PIDS, …)`, which resolves the path of every open file of every
  process on the Mac), sat in state U for 7 min while the owner's work stalled the NAS's SMB share,
  then would not exit; the scan is gone (the agent's lock names its holder, docs/surface.md). Reading
  one process by its pid (`proc_pidinfo`, `proc_pidpath`) touches none of its open files. `lsof`
  without `-p` walks them all the same way (one sat 16 min in check.sh's shell part, 10 Nov, asking
  who held a port). A server a test starts takes a free port and says which (`--port 0`, its
  listening line: crates/server/tests/serves.rs), so no test asks who holds one. (`netstat -anv -p
  tcp` isn't a stand-in: started from mise's Python, as check.sh's parts are through devjob.py, it
  printed no Internet sockets at all.)

## A program that ran is kept 10 minutes (#1131, 11 Nov)

Gatekeeper scans a program after it starts: every file built or copied on these Macs carries
`com.apple.provenance` (the Claude app's), so syspolicyd scans each new program at its first run (a
fresh `cc` binary: 30-60 ms more on its first run, none after) and each library a process first
loads, in the background, after the program is already running. When the file is gone by the time
the scan reads it, syspolicyd crashes (`Security::Universal::architecture()` < `MachORep::signingData`,
"Failed checking quarantine: No such file or directory" just before). launchd restarts it with a
delay that doubles with each crash in a row, and while it is down no new process starts on the Mac:
on 11 Nov at 01:36 every running test stalled ~110 s and a publish failed. On the M4, 38 crashes
from 4 to 11 Nov; of the 17 the log still showed on 10-11 Nov, 15 came within 0.1 s of
`appupdate::tests::prune_removes_a_stale_copy_and_keeps_the_running_ones` ending, which ran a copy
of /bin/sleep from a tempdir dropped as the test ended (matched from the unified log's scans and the
dev jobs' test times). So a program (or library) that ran is never deleted for 10 minutes:
- **Scripts and tests** put a program they build or copy and then run (a `cc` or `swiftc` output, a
  copied binary, a venv whose libraries are loaded) in a kept folder, never a temp folder they remove:
  `dir=$(ran_dir <name>)` after `source tools/dev/ran.zsh` (shell), `store::testkit::ran_dir(name)`
  (Rust tests). It is `$TMPDIR/scenic-ran/<pid>.<name>.…`, `<pid>` the script's or test process's;
  each call first cleans the folder (`ran_clean`): a folder whose process is gone is marked
  (`.scenic-gone`) when first seen so and removed once marked 10 minutes (`RAN_KEEP_S`,
  `testkit::RAN_KEEP`). Not by the folder's own time: a script may run a program from its folder
  long after it last wrote there (shared-target.zsh runs for minutes). Users: shell.zsh's napper,
  guards.sh's stand-in root (its `.venv`), other-tests.zsh's Swift self-test, the icon renderer
  (tools/status/icon/build.sh), shared-target.zsh's and remote-tests.zsh's toy crates, appupdate's
  prune test, pyenv's `made_once_and_shared` (its environment's numpy and shapely loaded).
- **A program copied to run is the test's own, never one of macOS's** (#1110): macOS's launch
  constraints kill a copy of an Apple platform program as it starts (the kernel logs AMFI's
  "Launch Constraint Violation (enforcing)"; the shell's status 137), so a test that looks for
  such a copy running passes only when its look catches the copy dying. A test copies its own
  program (`std::env::current_exe()`) and runs it as a stand-in, that test alone in it, which says
  when it runs (a line on its output) and runs until its input closes: appupdate's prune test.
  guards.sh refuses a `copy("/bin/…")` (or `/sbin`, `/usr/bin`, `/usr/sbin`, `/usr/libexec`,
  `/System`, also through `Path::new`) in crates/.
- **The cargo shim's clones** (`.scenic-runs/<pid>`, above) stay after their run; each run cleans
  the folder with `ran_clean`. A shim killed outright (`kill -9`) leaves its cargo or nextest
  running; their programs started before it was seen gone, so are in the rule, but a later test
  of that run starting a removed clone fails (as it did before #1131, sooner).
- **Agents' scratch programs** (a `scenic-build` copied to try, a probe compiled in a scratch folder)
  are left for at least 10 minutes after their last run before they are deleted.
- `tools/dev/test/ran.zsh` (check.sh) checks `ran_dir` and `ran_clean`, that testkit says the same
  10 minutes and that the shim cleans with `ran_clean`; shared-target.zsh, the shim's clones kept.
Scripts a test writes and runs (the fake `ssh`, `osmium`, `caffeinate`, `scenic-build` and steps:
dozens of tests, hundreds of runs a suite) are scanned too, but every crash report's stack is the
Mach-O path (`MachORep::signingData`) and none came at their tests' end, so they stay in temp folders.
Not covered: cargo replacing a build script or proc macro in the shared folder that an earlier
build just ran (the next build, under the lock; tests run from clones), the sweep's removals under
room pressure (least recently used first), and the test Mac's slots, whose next run rebuilds the
test programs the last ran, and whose room rule removes a slot's build folder, least recently used
first.
Not changed here (the owner's): Gatekeeper and the Macs' security settings. Listing the terminal and
Claude under Developer Tools (Privacy & Security), the setting meant to exempt what they start from
these checks, is proposed to the owner (#1131).

## The shared scratchpad (#1521)

Claude Code gives every subagent of a session the session's one scratchpad folder,
`/private/tmp/claude-<uid>/<project>/<session>/scratchpad`. Each agent keeps its files in a folder
of its own there and deletes only that (tools/dev/agent-rules.md, "Scratch"). `tools/dev/shell-guard.py`,
run by the same hook, refuses a delete that would take the other agents' files too: `rm` or `trash`
of the scratchpad (under `/tmp` or `/private/tmp`), of a folder above it, or of a glob directly in it;
a `find` starting at any of those with `-delete`, `-exec`/`-execdir`/`-ok rm`, or on a line that
pipes it into an `xargs` running `rm` or `trash`. Paths are read as the shell would read them:
variables set or exported earlier on the line, `~`, an earlier `cd`/`pushd`, else the cwd. The hook's
own environment is Claude Code's, so of the rest it knows only Claude Code's variables (`HOME`,
`TMPDIR`, `CLAUDE_CODE_SESSION_ID`), never one an earlier call exported. A path it can't tell (a
substitution, a variable unknown to it) passes; Claude Code's own check on `rm` asks about such a
target. Commands in quotes, comments and heredocs are none; the scripts of substitutions, `sh -c`
and `eval` are read. Not seen: what a script run by the command deletes (a Python `shutil.rmtree`,
a zsh script); a list piped to xargs from anything but a find; for-loops; typeset/local/declare
assignments; a variable set from another (`U=$T`); `find -exec sh -c 'rm …'`. Tested in
`tools/dev/test/git-guard.zsh`.

## Setting up a Mac (tools/dev is tracked, #548)

Every script finds the repo from its own location (the main checkout from the shared `.git`, the
checkout it runs in from the top level), so a worktree has its own copy and no path is held. Per Mac, once:
- `tools/dev/install-sweep.sh` fills `local.scenic.sweep.plist` (launchd can't compute paths) with the
  main checkout's path, installs it in ~/Library/LaunchAgents and loads it; and makes `~/scenic` a
  link to `~/Library/Application Support/scenic` (`tools/dev/app-link.sh`, tested by
  `tools/dev/test/app-link.zsh`, check.sh's `applink` part): the app's home without a space, for
  agents' commands. A link to elsewhere, a file or a folder there is left as it is, with a warning.
- The hooks go in the untracked `.claude/settings.local.json`. Claude Code sets `$CLAUDE_PROJECT_DIR`
  (the session's project folder) for hook commands, so no absolute path is needed:
```json
{"env": {"CLAUDE_ENV_FILE": "<main checkout>/tools/dev/agent-env.zsh"},
 "hooks": {
  "PreToolUse": [
    {"matcher": "Bash|Agent", "hooks": [{"type": "command", "command": "\"$CLAUDE_PROJECT_DIR\"/tools/dev/test-guard.sh"}]},
    {"matcher": "Bash", "hooks": [{"type": "command", "command": "\"$CLAUDE_PROJECT_DIR\"/tools/dev/shell-guard.sh"}]}
  ],
  "SubagentStop": [
    {"hooks": [{"type": "command", "command": "\"$CLAUDE_PROJECT_DIR\"/tools/dev/report-guard.sh"}]}
  ]
}}
```

Generated state, all ignored: `.claude/health-stamp`, `.claude/sweep-targets.log`, `.claude/sweep-keep`
(hand-made), `~/Library/Logs/scenic/`, `.git/check-passed`, `.git/check-tests/`, `.git/hold-runs` (the PM's, while it holds runs).

## The build page on a phone: touch-test.mjs and safari-sim.sh (#614, 23 Oct)

Every brief that changes web/buildpage runs both and looks at the screenshots. Neither presses a button
that changes anything: the page opens from a read-only server (`touch-test.mjs --serve`,
port 8097) that serves web/buildpage (a job's page at `/job/<id>` too) and forwards only the reading
calls (swarm, steps, regions, settings with `{}`, history, live, timings, a job's `GET /api/job/<id>`)
to this Mac's agent on 127.0.0.1:8090, refusing the rest. A member's agent answers those with a 307 to
its lead: the server follows it itself, so the page reads through it alone and its Pause stays the
test's (#1397). A button the Pause checks can't find is a failed check, the run going on.
- `node tools/dev/touch-test.mjs [--out DIR]` (35–55 s on the M1): headless Chrome as a 390×844 phone (DPR 3,
  mobile, 5 touch points, iPhone user agent), real touches through CDP. Each tab: no sideways
  scroll (else the elements past the edge), no console errors, a screenshot (`chrome-<tab>.png`,
  1 px a CSS px). Then: a card pins on a tap and unpins on a tap elsewhere; a tap on the
  map pins the stack under it, each tap its own, and one off it pins nothing (#615); the world map zooms
  with a pinch (its touch-action turns `none`, its zoomed-in sign) and pans
  with a drag (pixels changed once it held still), the page staying put; the Jobs tab's stages counting done and left, no job squares; no share of a whole in the header, the Overview or the legend; a region row lighting its region on the map (a mouse); the panels' split (#685) stacked at phone width
  and side by side 2:1 at 1280 px, its bar dragged, a double click back to 2:1; the schedule's timeline (#787) pans with one finger sideways and zooms with a pinch, no dropdown; settings fields focus on a
  tap without a jump (never Set); the map (#685: in its own panel, published tiles drawn only for a step soloed, a step's legend item soloing it while hovered and holding it on a click or tap, its published tiles painted by age; the age controls' timeline, mark labels never overlapping, a mark hovered lighting its tiles, the range inputs' swap and one-span rule; `--catalogs FILE` answers `/api/catalogs` from `scenic catalogues > FILE`, `--width W --scheme dark|light --only-map` for its screenshots). At 720 px or wider (`--width`) the "no text cut off" check is skipped: a desktop keeps labels on one line, ellipsis and all (#617). `--agent H:P` reads another Mac's agent (the lead's, for its forecast's queue: an agent before #685 is asked a Mac at a time). `--member NAME --tocome FILE` checks a member's queued tiles (#622). `--job-id ID` checks job ID's page (#1105; `--agent` the lead's, which keeps the spans; `--job FILE` answers every job's view from FILE, `--timings FILE` its step's records, which a lead before #1105 refuses a page): no sideways scroll, no console errors, `chrome-job.png`, a span tapped (clicked, its card hovered, at a desktop's width) shows its log lines, a pinch zooms its timeline, the times' button kept across a reload. `--flag KIND:MAC:SAID` gives the lead's status that flag too (#1158), the Overview's alerts checked for it (`chrome-flag.png`); `--notice WHAT:WHY` a notice (#1136), the Overview's alerts checked for its line (`chrome-notice.png`). One PASS/FAIL line a check, exit 1 on a FAIL. The other Macs'
  live/settings calls fail from this test origin (CORS) or when away: counted on an INFO line.
  Chrome (tools/dev/chrome.mjs, as shot.mjs's: over its debugging pipe) is its own child, killed by PID; its profile is a temp folder, deleted.
- `tools/dev/safari-sim.sh [out-dir] [device]` (~1.5 min; this M1 only, the M4 has no simulators):
  boots the simulator (default iPhone 18 Pro), opens each tab in Mobile Safari and saves
  `safari-<tab>.png` (`xcrun simctl io`), and with `SCENIC_SIM_JOB=<id>` (`SCENIC_SIM_AGENT=<lead:8090>`) that job's page (`safari-job.png`), with `SCENIC_SIM_FLAG=<kind:mac:said>` the server's `--flag`, then shuts the server down and the simulator if it booted it (one already running, someone's, stays), on any exit. `simctl openurl` may say
  "Operation timed out" while Safari starts; the page opens anyway. For touch, set
  `SCENIC_SIM_HOLD=<s>` and drive it meanwhile with the Simulator control tools (tap, swipe,
  touch2_path for a pinch, screenshot; the first input after a boot may need a few retries). Port 8097 held
  (another agent's run): `SCENIC_SIM_PORT=<n>`; a server that can't listen fails the run, not
  showing someone else's page.

## Where test time goes (#969, measured 5 Nov)

From the dev job dashboard's 5 Nov records (48 check.sh runs, 4 publishes) and the last 9 publish
suites' nextest times (M4, loaded: three runs at nice 20 beside builds), all before #969's changes
(the single nextest run above, the shorter agent timer tests, the one live-scale forecast run, the
one source_names scan):
- **check.sh**: p50 986-2100 s a run, nearly all of it the tests part (p50 1115 s, p90 2048 s); clippy
  p50 42 s, fmt/guards 3 s each, web 11 s when it runs. In the tests part: compiles 40-60 % (each
  `cargo test` line built under its own feature set, a server line recompiling store, codecs,
  buildstore and pipeline, ~170 s), the suites 30-40 % (pipeline's lib, p50 316 s, p90 753 s, is
  nearly all of it), waits for a test-Mac slot 10-20 % (p50 188 s, p90 838 s).
- **Selection**: 84 checks ran tests, most with 100-170 filters: a change to `agent/mod.rs` or another
  widely used module reaches most of pipeline's lib one level out; any change under `crates/` runs
  the scan tests (pipeline's integration tests). The heavy modules were in most: agent::tests 63,
  agent::forecast 57, agent::build 56, depth 33 of the 84.
- **Reuse** (#950): 5 of 61 passes on 5 Nov reused a part; the rest said "no earlier pass whose tree
  plus main's changes is this tree": reuse holds only after a rebase with no own change since, so
  an agent's every check after an edit runs its whole affected set.
- **Publish** runs its whole suite whatever check.sh passed (by design: its tree is the merged one):
  "Rust tests" p50 1754 s (compile 4-14 min, then the run 700-860 s, bounded by its slowest test).
  An idler run (5 Nov 17:00, `--workspace`, 6bd14bb2): compile 247 s, run 306 s, 4135 s of CPU.
- **The slowest tests** (median of 9 publish suites, s): depth's z6 tile paused at every safe point
  718; agent::build a_key_names_exactly_its_reads 581; agent::forecast's live-scale run 425;
  polar's block paused at every safe point 289; depth's run stopped after some blocks 288;
  slope_pack's z6 tile down to its deep terrain 280; agent::tests a_job_is_reaped_while_the_nas_hangs
  225 (waiting out the NAS deadlines); terrain_task's group tiles 219; agent::tests
  beat_steady_while_planning 182 (a 3-min plan); terrain_task's z6 stopped and resumed 162;
  beat_steady_while_the_nas_hangs 143; slope_pack's 2 threads and 8 125; terrain_task's subtrees
  108 and paused mid-sampling 106; depth's fine source 104; trees' z3 pieces 64; agent::tests'
  hung NAS while planning, cancel while planning and pause on a hung NAS 62 each; source_names'
  two scans 62 and 60; offload's coordinator gone 61; trees' z3 run 59; treepacks 56; depth's
  rivers 50; trees' room making 49; depth's resumed z6 48; slope_pack's assembly 46; polar's block
  in progress 43; pool::sim's cache filled in parts 43. The top 10 are 45 % of the suite's test
  time, the top 30 70 %; the 1,909 tests under a second, 3 %.

#969's second part, measured 5 Nov on the M4 under load 120-190 (each test alone, before and after
interleaved, 3 runs each, median wall, CPU in brackets): the hung-NAS fake's short deadline, the
reaped job 223 → 13 s, the pause on a hung NAS 61 → 11 s, the hung NAS while planning 61 → 8 s;
the pause while planning (an 8-s plan) 31 → 9 s; depth's z6 tile paused at its safe points 80 → 5 s
(75 → 7 s), its run stopped 220 → 6 s (a missing grid's open no longer waited out to the end of its
retries), its resumed tile's test cut (11 s); a key names exactly its reads 57 → 20 s (50 → 20 s);
terrain_task's z6 tile stopped and resumed 25 → 15 s (159 → 95 s); slope_pack's deep tile and its
2-and-8-threads test merged (24 + 10 s, 19 + 7 s → 29 s, 22 s). The suites in the publish records
above ran three at once beside builds, their tests' walls 3 to 15 times these. The same affected
set as check.sh's (1,261 tests; 1,265 before), on main's code and on the branch's, at once: the
tests' run 658 → 343 s, CPU (with each build) 3,993 → 3,169 s. A re-check after a one-line edit of
terrain_task.rs since that pass ran 275 of the 1,261 again (its module's users,
agent::tests among them, and the scan tests): the test Mac's CPU 3,169 → 2,283 s, its wall about
the same, bound by the pipeline's compile after any Rust edit (11 min) and a flaky test's 300-s
watchdog (a_slow_plan_delays_no_grant_pause_or_heartbeat: 2 of its last 61 runs failed so; its
cause, a hold ask taken and dropped by the taker it wasn't for, fixed since: `control::take_hold_request`).

#969's third part, measured from the dev job records and `.git/check-passed` to 6 Nov 22:30 (M1's
clock), the tests parts run on the M4 only, against the same selection of 5 Nov's:
- **The tests part**: p50 1,187 → 576 s, p90 2,059 → 1,645 s (50 runs before the first part, 98 since the second
  part; every Mac's parts by the dev job records' `stats`, 4 Nov to 5 Nov 21:36 against 6 Nov 01:40 to 22:30: p50 920 → 469 s, p90 2,048 → 1,574 s). Compiles 49 → 58 % of it, waits for a slot or the key 17 → 18 %, the rest, the run, 33 → 24 %:
  compiling is now what bounds it. A new key's first build (34 of the 98) takes 664 s p50, a key's
  later ones 193 s: 60 % of all compile time.
- **Cloning a new key's build folder from another key's** was tried and dropped: third-party crates
  are cheap through sccache, and the tree's crates must compile again for its path. The same
  build-only run of the usual targets: empty, 2,351 s of CPU; cloned, 2,278 s (-3 %).
- **Reuse**: 7 of 97 passes reused tests before the second part, 59 of 119 since. Of the 92 checks since then
  running their whole set, replayed with check-reuse.py as it stood at each commit: main's Rust
  changes 40, a page coord/mod.rs compiles in 10, a crate's main.rs alone 4, an example alone 1, the rest
  manifests, Cargo.lock, runner scripts, a `#[path]` module. Under #969's first tracing of main's changes
  (one level of naming, since replaced: it could skip a test whose result changed) 60 of the 92 ran part of
  their set, their test time 157,978 → 133,920 s (-15 %). Under today's rule, each test in a program linking
  a change, 51 checks of 5 to 7 Nov sampled and replayed at their commits: 32 run part of their set and 19 all
  of it (29 and 22 under the first tracing, as today's takes a crate's root as any source), and of the 29 running part under
  both, 27 % more filters. The 7 of 97 and 59 of 119 above are under the first tracing's rule or before. Their compiles stay.
- **The costliest tests** by total time (154 runs): the forecast's live-scale run 12,355 s, terrain_task's
  groups 10,627, a key names exactly its reads 10,164, polar's paused block 9,447, slope_pack's z6
  tile 9,325, depth's fine source 9,148, terrain_task's stopped and paused tiles 8,357 and 8,110. Of
  all test time the top 10 are 28 %, the top 40 55 %. terrain_task's paused tile (four pause points)
  and groups test (two block sizes fewer), alone, interleaved, load ~130: wall 59-69 → 41-51 s and
  80-96 → 69-79 s, the two's CPU 359 → 250 s. What they give up: the tile has 18 samplings and its
  log holds a block only from the 13th, so of the seven pauses before (after 0, 1, 2, 3, 5, 8, 13)
  the cut 2, 3, 5 and 8 were each the state 0, 1 and 9 still are, nothing kept, and 13 stays the one
  with a block kept (asserted); neither list pauses with two kept (17). Blocks 1 and 3 levels up
  differ from 0 and 2 only in `blocks`' shift.
- **Publish** "Rust tests", the dev job records' passed runs: p50 1,184 s, p90 2,122 s (6, 4 and 5 Nov) → p50 802 s, p90 1,478 s (28, 6 Nov).

#969's fourth part, measured 7 Nov on the M4:
- **The tests part before it**, the dev job records of 6 Nov 01:30 to 7 Nov 01:00: the 123 passed, p50 429 s, p90 1,340 s (all 146: p50 457 s, p90 1,432 s),
  the M4 less loaded than the third part's; the 4 since each test in a program linking a change runs again: p50 327 s.
- **Why a new key rebuilt**: of a new key's 2,647 s of compiles, 2,042 s (77 %) were workspace crates (47 units; 296 third-party
  units 606 s, 155 of it GEOS's build script), every one anew as rustc's incremental state
  doesn't hold across working directories. So the build folders are the slots', above. The usual
  check set, build only, beside others' runs: a new key's folder 576 s, CPU 2,674 s (load ~100); an empty slot's 300 s, 2,391 s (load ~50-85),
  which only a first use or a removal for room meets; an older commit's tree (15 workspace crates changed or depending on one) in a slot
  last used by another's 131 s, 599 s (load ~50); back again, with terrain's test edits, 101 s, 715 s (load ~40-70). Of those 101 s,
  pipeline's lib and its tests are 150 s of the 296 s of compiles: the split (#916) is what shortens that.
- **Features**: a package set with pipeline but not server (58 of 170 check.sh runs) built tower-http without
  server's features, and so all of pipeline a second time; pipeline's manifest now names them, and the two
  sets build the same units. A set without pipeline (7 of 170, each a second run before pipeline's) still
  has its own variants of a few crates (serde_core, syn, the `testkit` features), kept in the folder after the first.
  `resolver.feature-unification` would unify them, but cargo 1.98.1 ignores it without `-Z`.
- **Tried and left**: roadcore, codecs and det at opt-level 3 gave terrain's slowest tests nothing (rivers and narrow water 5.7 s, 6.8 s of CPU, either way).
- **Terrain's tests** (each alone, interleaved, wall and CPU): slope_pack's z6 tile 21.4 → 6.5 s, 20.4 → 5.4 s, its fixture's z12 tiles 64 → 16:
  full parents at z11 and z10 as before, and a partial one at z9, all it had at a coarser level. polar's paused block 14.7 → 5.4 s, on the block with the fewest z8 tiles
  over a chunk (two stops, not four): a stop with a chunk kept, one with all kept and the run after, the states the four gave; its progress test 3.4 → 0.9 s,
  a level fewer (the same counts asserted). depth's fine source 12.1 → 6.8 s, 20.1 → 9.8 s, the survey 5 z14 tiles across, not 15:
  each level's mean checked at the same point, at z12 and z14 as before. slope_pack's pyramid 2.2 → 0.6 s, 24.0 → 6.1 s, z0-4 not z0-5: three runs and the tops as before.
- **Not touched**: the live-scale forecast (with #993) and a key names exactly its reads (agent/build.rs, with #916 6f2), the costliest left beside terrain_task's.

#1123, measured 11 Nov on the M4 (load 40-85), in a scratch shared folder, the test build of
agentcore, pipeline, store, terrain, jobrt and buildstore (340 units) with its workspace units'
fingerprints and incremental state deleted, then #1123's affected tests (1,385 + 79):
- **Opt-level 0 for the workspace's crates in tests, dependencies at 3: tried and left.** The build
  117 and 129 s → 58 and 77 s (cargo's units 334 → 153 s of compile); the tests' run 122 s → 643 s,
  25 tests slow past a minute and 4 of depth's past nextest's 3-min bound. `[profile.test]` stays at 1.
- **Fewer test binaries (pipeline's 13 integration tests in one or two): not done.** Their compile
  and link, 15 programs, 15 s of the 334 s, each 0.4-1.6 s but cli's 4.6 s, built beside the rest
  (the critical path is agentcore's lib and its unit tests, 43 + 65 s: #1025's split is the lever);
  merging them would trade per-file `//! scans:` lines, affected-tests.sh's `--test` targets and
  check-reuse.py's per-test reads for a few seconds.
