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
//! A reader of a span reads its days' files alone (`days_between`), whatever their age: there is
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

/// The UTC days from `from`'s to `to`'s (unix s), both in.
pub fn days_between(from: u64, to: u64) -> Vec<String> {
    (from / 86_400..=to / 86_400).filter_map(|d| crate::pool::journal::day(d * 86_400)).collect()
}

/// `b` appended to the file at `p` (made, its folder too) in one write: two writers' appends (the
/// lead's own and the import's, crate::agent::nasimport) never interleave on a local disk.
/// `synced`: on the disk before it returns.
pub fn append(p: &Path, b: &[u8], synced: bool) -> io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p)?;
    f.write_all(b)?;
    if synced {
        f.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The days listed are those named as days with the ending asked, in order; a span's days run
    /// from its start's to its end's.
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
        let t = 1_796_000_000 / day * day;
        assert_eq!(days_between(t + 5, t + day + 5).len(), 2);
        assert_eq!(days_between(t, t + day - 1).len(), 1);
    }
}
