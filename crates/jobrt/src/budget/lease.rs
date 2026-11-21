//! The NAS writers' leases (docs/pool.md §7.7, §7.10): one holder at a time of each named lease,
//! kept by the lead (agentcore::coord::budgets, `POST /pool/lease/<name>`), asked by a job through
//! its agent's proxy (`/lease/<name>`, super::proxy), so each file a lease guards has one writer
//! at a time, on whichever Mac. The answers' (`ANSWERS`: agentcore::answers' syncs and keeps), and
//! one a to-do folder (`todo-<unit>`: inputs::inputs::Todo, the names' and timetables' to-do
//! lists).
//!
//! A holder renews its lease every `LEASE_S` / 4 on a thread of its own and checks it's still its
//! own before each write (`Lease::ours`, an ask of the proxy, not a NAS call): a lease lapsed (not
//! renewed for `LEASE_S`: a Mac asleep, a process stopped), given up, taken by another since, or one
//! the lead doesn't confirm (out of reach) stops the work it guards, nothing more written.

use super::LeaseOp;

/// The answers' lease's name.
pub const ANSWERS: &str = "answers";

/// A lease lapses this long after its holder last renewed it (s): a holder gone (a Mac asleep, a
/// process killed) costs a wait this long, never a torn file (each is written whole).
pub const LEASE_S: u64 = 600;
/// How often a waiting taker looks again (this crate's and agentcore's tests: 50 ms, so a test of
/// the wait waits moments, not 5 s a look: #1112, the lease test's 11 s).
const LEASE_AGAIN: std::time::Duration =
    std::time::Duration::from_millis(if cfg!(any(test, feature = "testkit")) { 50 } else { 5000 });

/// Whether `name` may name a lease: 1 to 64 of a–z, 0–9 and `-` (a path segment as it is, and a
/// key of the lead's store, `<name>-lease`).
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Where the leases are taken: through the agent's proxy at `proxy` (its lead's).
#[derive(Clone, Debug)]
pub struct Leasing {
    pub proxy: String,
}

impl Leasing {
    /// A job's, with the budgets on (its agent's proxy named in its environment,
    /// super::PROXY_ENV); None, off (a run outside an agent).
    pub fn for_job() -> Option<Leasing> {
        Some(Leasing { proxy: std::env::var(super::PROXY_ENV).ok()? })
    }
}

/// A lease held: the lead's through the agent's proxy (`proxy`), renewed by a thread of its own
/// while it's held, given up when dropped (only while it's still this holder's).
pub struct Lease {
    name: String,
    proxy: String,
    token: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    renewer: Option<std::thread::JoinHandle<()>>,
}

/// What the agent's proxy said of an ask of a lease (`ask`).
#[derive(Debug, PartialEq, Eq)]
pub enum Asked {
    /// Done (taken, renewed, given up).
    Done,
    /// Not done: another holds it (who, until when), or it's no longer this holder's.
    Not(super::LeaseSaid),
    /// The proxy or the lead didn't answer (its proxy has no lead yet, or the lead is down): why.
    Unreached(String),
}

/// Asks the agent's proxy at `proxy` for the lead's lease `name` (`/lease/<name>`): `op` by
/// holder `token`.
pub fn ask(proxy: &str, name: &str, op: LeaseOp, token: &str) -> Asked {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .build()
        .into();
    let url = format!(
        "{}/lease/{name}?op={}&token={token}&pid={}",
        proxy.trim_end_matches('/'),
        op.name(),
        std::process::id()
    );
    match agent.post(&url).send_empty() {
        Ok(mut r) => {
            let code = r.status().as_u16();
            let body = r.body_mut().read_to_string().unwrap_or_default();
            match code {
                200 => Asked::Done,
                409 => Asked::Not(serde_json::from_str(&body).unwrap_or_default()),
                _ => Asked::Unreached(format!("{code}: {}", body.trim())),
            }
        }
        Err(e) => Asked::Unreached(e.to_string()),
    }
}

impl Lease {
    /// Takes lease `name` at `at`: the lead's through the agent's proxy, waiting while another
    /// holds it, or while the lead doesn't answer.
    pub fn take(at: &Leasing, name: &str) -> anyhow::Result<Lease> {
        anyhow::ensure!(valid_name(name), "{name:?} can't name a lease");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let token = format!(
            "{}-{}-{}",
            now.as_secs(),
            std::process::id(),
            store::naming::hash16(format!("{:?} {}", std::time::Instant::now(), now.as_nanos()).as_bytes())
        );
        let mut said = None::<String>;
        let mut say = |s: String| {
            if said.as_ref() != Some(&s) {
                eprintln!("{name}: waiting for its lease ({s})");
                said = Some(s);
            }
        };
        loop {
            match ask(&at.proxy, name, LeaseOp::Take, &token) {
                Asked::Done => break,
                Asked::Not(h) => say(format!("{} holds it, until {} at the latest", h.by, h.until)),
                Asked::Unreached(e) => say(format!("the lead isn't answering: {e}")),
            }
            std::thread::sleep(LEASE_AGAIN);
        }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (p, n, t, s) = (at.proxy.clone(), name.to_string(), token.clone(), stop.clone());
        let renewer = std::thread::Builder::new()
            .name(format!("lease-{name}"))
            .spawn(move || {
                let mut last = std::time::Instant::now();
                while !s.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    if last.elapsed() >= std::time::Duration::from_secs(LEASE_S / 4) {
                        last = std::time::Instant::now();
                        // (A renewal that fails decides nothing: `ours`, before each write, asks
                        // again then.)
                        if ask(&p, &n, LeaseOp::Renew, &t) != Asked::Done {
                            eprintln!("{n}: its lease wasn't this process's as it renewed it (lapsed and taken, or the lead not answering): its next write checks it first");
                        }
                    }
                }
            })
            .ok();
        Ok(Lease { name: name.to_string(), proxy: at.proxy.clone(), token, stop, renewer })
    }

    /// Whether it's still this holder's: the lead renews it only while it is (and hasn't lapsed).
    /// An error to stop the work it guards, else.
    pub fn ours(&self) -> anyhow::Result<()> {
        let n = &self.name;
        match ask(&self.proxy, n, LeaseOp::Renew, &self.token) {
            Asked::Done => Ok(()),
            Asked::Not(h) if h.by.is_empty() => anyhow::bail!("the {n} lease lapsed, or was given up: nothing written"),
            Asked::Not(h) => anyhow::bail!("the {n} lease is {}'s now: nothing written", h.by),
            Asked::Unreached(e) => anyhow::bail!("the lead isn't answering ({e}): nothing written"),
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.renewer.take() {
            t.join().ok();
        }
        ask(&self.proxy, &self.name, LeaseOp::Release, &self.token);
    }
}
