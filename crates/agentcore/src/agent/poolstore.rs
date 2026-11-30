//! The pool's store (docs/storage.md, The pool's store; task #1600): what the pool persists, kept on
//! the lead's disk alone and in one form each, a file a UTC day, written as it comes and kept for
//! good (never packed, never pruned, nothing of it on the NAS):
//!
//! - the build's history, `<agent>/coord/history/<day>.jsonl` (crate::coord::history);
//! - the lead's forecasts, `<agent>/coord/forecasts/<day>.jsonl.zst` (crate::agent::fcarchive);
//! - their inputs, `<agent>/coord/forecast-inputs/<day>.jsonl.zst` (crate::agent::fcinputs);
//! - each Mac's live measures' days, `<agent>/live/<host>/<day>.bin.zst` (crate::agent::live): a
//!   Mac's own on its own disk (pushed to the lead by task #1601, planned), and on the lead the
//!   days of every Mac the NAS held (crate::agent::nasimport).
//!
//! A reader of a span reads its days' files alone (`days_in`), whatever their age: there is
//! no other form of older data to look in. What the store grows by (measured 21 Nov on the NAS's
//! copies): the history ~1.5 MB a day, the forecasts 0.15–19 MB, their inputs ~23–30 MB, the live
//! days ~0.3 MB a Mac; under 20 GB a year at the most.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The history's folder in the coordinator's (crate::coord::history).
pub const HISTORY: &str = "history";
/// The forecasts' folder in the coordinator's (crate::agent::fcarchive).
pub const FORECASTS: &str = "forecasts";
/// The forecast inputs' folder in the coordinator's (crate::agent::fcinputs).
pub const INPUTS: &str = "forecast-inputs";
/// The live days' folder in the agent's, a folder a Mac (crate::agent::live).
pub const LIVE: &str = "live";

/// The history's files' ending, and the forecasts' and their inputs'.
pub const JSONL: &str = ".jsonl";
pub const JSONL_ZST: &str = ".jsonl.zst";
/// The live days' files' ending.
pub const BIN_ZST: &str = ".bin.zst";

/// The coordinator's folder of the agent whose folder is `home`: where the lead's store is.
pub fn coord_dir(home: &Path) -> PathBuf {
    home.join("coord")
}

/// Day `day`'s file in `dir`, its name ending `ext`.
pub fn day_path(dir: &Path, day: &str, ext: &str) -> PathBuf {
    dir.join(format!("{day}{ext}"))
}

/// The days' files in `dir` whose names end `ext` (day, path), in the days' order; none when the
/// folder isn't there. A temporary file (store::whole's) is no day's.
pub fn days(dir: &Path, ext: &str) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let day = name.strip_suffix(ext)?;
            crate::pool::journal::is_day(day).then(|| (day.to_string(), e.path()))
        })
        .collect();
    out.sort();
    out
}

/// The days' files in `dir` whose names end `ext` (as `days`) from `from`'s day to `to`'s (unix s),
/// both in (a time past any day's: no end): the folder listed once, whatever the span's length.
pub fn days_in(dir: &Path, ext: &str, from: u64, to: u64) -> Vec<(String, PathBuf)> {
    let Some(a) = crate::pool::journal::day(from) else { return Vec::new() };
    let b = crate::pool::journal::day(to);
    days(dir, ext).into_iter().filter(|(d, _)| *d >= a && b.as_ref().is_none_or(|b| d <= b)).collect()
}

/// `b` (zstd frames, the forecasts' and their inputs') appended as it is to the file at `p` (made,
/// its folder too) in one write: two writers' appends (the lead's own and the import's,
/// crate::agent::nasimport) never interleave on a local disk. `synced`: on the disk before it
/// returns, a file new to its folder with the folder's entry too.
pub fn append(p: &Path, b: &[u8], synced: bool) -> io::Result<()> {
    append_as(p, b, synced, false)
}

/// `b` (whole lines, the history's) appended as `append` does, the file's last line ended first
/// when a crash cut it short, so it stays apart from the new ones (two writers both seeing it: an
/// empty line, which readers pass over).
pub fn append_lines(p: &Path, b: &[u8], synced: bool) -> io::Result<()> {
    append_as(p, b, synced, true)
}

fn append_as(p: &Path, b: &[u8], synced: bool, lines: bool) -> io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).read(true).open(p)?;
    let len = f.metadata()?.len();
    let torn = lines && len > 0 && {
        use std::io::{Read, Seek, SeekFrom};
        let mut last = [0u8];
        f.seek(SeekFrom::Start(len - 1))?;
        f.read_exact(&mut last)?;
        last[0] != b'\n'
    };
    if torn {
        let mut v = Vec::with_capacity(b.len() + 1);
        v.push(b'\n');
        v.extend_from_slice(b);
        f.write_all(&v)?;
    } else {
        f.write_all(b)?;
    }
    if synced {
        f.sync_all()?;
        if len == 0 {
            if let Some(d) = p.parent() {
                std::fs::File::open(d)?.sync_all()?;
            }
        }
    }
    Ok(())
}

/// A temporary name beside `p`, this process's own and never another call's: `<name>.<pid>.<n>.tmp`.
pub fn tmp_path(p: &Path) -> PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    p.with_file_name(format!("{name}.{}.{n}.tmp", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The days listed are those named as days with the ending asked, in order; a span's are those
    /// from its start's day to its end's.
    #[test]
    fn days_are_listed_in_order_and_a_span_covers_its_ends() {
        let d = tempfile::tempdir().unwrap();
        for n in ["2026-11-02.jsonl", "2026-10-30.jsonl", "2026-11-01.jsonl.zst", "notes.jsonl", "x.tmp"] {
            std::fs::write(d.path().join(n), b"").unwrap();
        }
        let got: Vec<String> = days(d.path(), JSONL).into_iter().map(|(day, _)| day).collect();
        assert_eq!(got, ["2026-10-30", "2026-11-02"]);
        assert!(days(&d.path().join("none"), JSONL).is_empty());
        let day = 86_400;
        // (A span listed from the folder: the whole of time costs a listing, not a day's look each.)
        let all: Vec<String> = days_in(d.path(), JSONL, 0, u64::MAX).into_iter().map(|(d, _)| d).collect();
        assert_eq!(all, ["2026-10-30", "2026-11-02"]);
        // (2026-11-02 00:00 UTC.)
        let t = 1_793_577_600;
        assert_eq!(days_in(d.path(), JSONL, t, t + 10).len(), 1);
        assert_eq!(days_in(d.path(), JSONL, t - day, t - 1).len(), 0);
    }

    /// A line cut short at the file's end stays a line of its own when lines are appended after
    /// it; frames' bytes are appended as they are, whatever they end in; temporary names never
    /// repeat.
    #[test]
    fn a_torn_last_line_is_ended_before_an_append() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("h").join("2026-11-02.jsonl");
        append_lines(&p, b"{\"a\":1}\n{\"b\"", true).unwrap();
        append_lines(&p, b"{\"c\":3}\n", true).unwrap();
        append_lines(&p, b"{\"d\":4}\n", false).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"{\"a\":1}\n{\"b\"\n{\"c\":3}\n{\"d\":4}\n");
        let z = d.path().join("f.jsonl.zst");
        append(&z, b"\x28\xb5", false).unwrap();
        append(&z, b"\x2f\xfd}\n", false).unwrap();
        append(&z, b"x}\n", false).unwrap();
        assert_eq!(std::fs::read(&z).unwrap(), b"\x28\xb5\x2f\xfd}\nx}\n");
        assert_ne!(tmp_path(&p), tmp_path(&p));
        assert!(store::whole::is_tmp(&tmp_path(&p)));
    }
}
