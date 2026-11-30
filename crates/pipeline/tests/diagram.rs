//! The pipeline diagram (docs/diagram/pipeline.html) is the code's: docs/diagram/page.py, run on the
//! steps table as this build has it (`steps::table_json`, what `scenic steps --json` prints), makes
//! the committed page byte for byte. A step renamed, moved or removed, a constant or file the page
//! reads out of the code changed, or an edit to page.py not rebuilt, fails here (consistency F79:
//! the hand-kept diagram drifted). Rebuild with `python3 docs/diagram/page.py` (README, Docs).
//!
//! scans: docs/diagram docs/storage.md docs/coordinator.md web/buildpage/theme.css crates

mod common;

use pipeline::agent::steps;

#[test]
fn the_committed_diagram_is_what_the_code_draws() {
    let d = tempfile::tempdir().unwrap();
    let table = d.path().join("steps.json");
    std::fs::write(&table, serde_json::to_string_pretty(&steps::table_json()).unwrap()).unwrap();
    let out = d.path().join("pipeline.html");
    let page = common::root().join("docs/diagram/page.py");
    let o = store::spawn::output(
        store::spawn::command("python3").arg("-I").arg(&page).arg("--steps").arg(&table).arg("--out").arg(&out),
    )
    .expect("python3 runs docs/diagram/page.py");
    assert!(
        o.status.success(),
        "docs/diagram/page.py failed: {}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let drawn = std::fs::read_to_string(&out).unwrap();
    let committed = std::fs::read_to_string(common::root().join("docs/diagram/pipeline.html")).unwrap();
    if drawn != committed {
        let at = drawn.bytes().zip(committed.bytes()).take_while(|(a, b)| a == b).count();
        let near = |s: &str| s.get(at.saturating_sub(80)..(at + 120).min(s.len())).unwrap_or("").to_string();
        panic!(
            "docs/diagram/pipeline.html isn't what the code draws: rebuild it, `python3 docs/diagram/page.py`, \
             and commit it.\nFirst difference at byte {at}:\n  drawn:     {:?}\n  committed: {:?}",
            near(&drawn),
            near(&committed)
        );
    }
}
