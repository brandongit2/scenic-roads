//! Task #1593 (docs/pool.md §7.10): names-todo, a portable own job, run with the command the lead
//! builds and with the one a member builds from the same grant (agentcore::agent::job_cmd: the
//! grant's arguments, each Mac's own home, programs and scratch), on the same inputs in a scratch
//! root laid out as the project folder, writes the same `todo/` byte for byte.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Every file under `dir`, by its path from it, with its bytes.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, d: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.insert(p.strip_prefix(base).unwrap().display().to_string(), std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    // (Its folder: within the scratch root, never the repo's.)
    std::fs::create_dir_all(p.ancestors().nth(1).unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// An accepted version of `unit` holding `files` (inputs-folder path, bytes): its copies and its
/// index under `root`; the index's content name.
fn accept(root: &Path, unit: &str, files: &[(&str, &str)]) -> String {
    let mut entries = serde_json::Map::new();
    for (path, text) in files {
        let hash = store::naming::hash16(text.as_bytes());
        let copy = inputs::inputs::copy_name(unit, path, &hash).unwrap();
        put(root, &copy, text.as_bytes());
        entries.insert(path.to_string(), serde_json::json!({ "file": copy, "size": text.len(), "keyed": hash }));
    }
    let index = serde_json::to_vec(&serde_json::json!({ "fmt": 1, "unit": unit, "files": entries })).unwrap();
    let name = format!("{}/index.{}.json", inputs::inputs::store_dir(unit), store::naming::hash16(&index));
    put(root, &name, &index);
    name
}

/// The inputs: a map holding its languages spoken (the root's own: no lead), the translations'
/// accepted version with a table of one name and the descriptions' with one written.
fn fixture(root: &Path) -> Vec<String> {
    let spoken = names::Spoken::build(&names::Table::parse("FR\tfr\n"), []).to_bytes();
    let file = format!("global/spoken.{}.bin", store::naming::hash16(&spoken));
    put(root, &file, &spoken);
    let mut cat = store::catalogue::Catalogue { fmt: store::catalogue::FMT, n: 1, ..Default::default() };
    cat.files.insert(
        "global/spoken".into(),
        store::catalogue::FileRef { file, size: spoken.len() as u64, fmt: 0, extra: Default::default() },
    );
    cat.global.insert("spoken".into(), "global/spoken".into());
    store::testkit::map_root(root, &cat);
    let tr = accept(
        root,
        inputs::inputs::translations::UNIT,
        &[("fr.jsonl", "{\"n\": \"Lac Noir\", \"kind\": \"other\", \"langs\": [\"fr\"], \"main\": null, \"sub\": \"Black Lake\", \"via\": \"test\"}\n")],
    );
    let de = accept(
        root,
        inputs::inputs::descriptions::UNIT,
        &[("landmarks.jsonl", "{\"qid\": \"Q1\", \"long\": \"A lake.\"}\n")],
    );
    vec!["--translations-index".into(), tr, "--descriptions-index".into(), de]
}

/// Mac `mac`'s command of the grant (`args` its plan's), as agentcore::agent::job_cmd builds it on
/// every Mac: its programs this test's `scenic-build`, through a folder of its own.
fn command(d: &Path, mac: &str, root: &store::nasfs::NasRoot, args: &[String]) -> Vec<String> {
    let bin = d.join(mac).join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let link = bin.join("scenic-build");
    if !link.exists() {
        std::os::unix::fs::symlink(std::env::var("CARGO_BIN_EXE_scenic-build").expect("cargo sets it"), &link).unwrap();
    }
    let o = agentcore::agent::Options {
        root: Some(root.clone()),
        the_plan: pipeline::agent::theplan::the_plan(),
        home: d.join(mac).join("agent"),
        bin,
        dry_run: false,
        once: true,
    };
    agentcore::agent::job_cmd(&o, root, "names-todo", &[("names-todo".into(), "k".into())], "2026-10-01", args)
}

/// Runs `cmd` with `home` its home (never this Mac's own lead nor its agent's) and no budgets'
/// proxy (a run outside an agent takes no lease).
fn run(cmd: &[String], home: &Path) {
    std::fs::create_dir_all(home).unwrap();
    let mut c = store::spawn::command(&cmd[0]);
    c.args(&cmd[1..]).env("HOME", home).env_remove(jobrt::budget::PROXY_ENV);
    let o = store::spawn::output(&mut c).unwrap();
    assert!(o.status.success(), "{cmd:?}: {}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn names_todo_writes_the_same_todo_on_the_lead_and_a_member() {
    let d = tempfile::tempdir().unwrap();
    let nas = d.path().join("nas");
    let args = fixture(&nas);
    let root = store::nasfs::NasRoot::local_for_test(&nas);
    let (lead, member) = (command(d.path(), "lead", &root, &args), command(d.path(), "member", &root, &args));
    assert_ne!(lead, member, "each Mac's own paths");
    assert!(lead.ends_with(&args) && member.ends_with(&args), "{lead:?}");
    let todo = |unit: &str| PathBuf::from(inputs::inputs::todo_dir(&root, unit).display().to_string());
    let both = || {
        let mut t = tree(&todo(inputs::inputs::translations::UNIT));
        t.extend(tree(&todo(inputs::inputs::descriptions::UNIT)).into_iter().map(|(k, v)| (format!("d/{k}"), v)));
        t
    };
    run(&lead, &d.path().join("lead/home"));
    let on_lead = both();
    assert!(on_lead.contains_key("README.md") && on_lead.contains_key("d/landmarks.jsonl"), "{:?}", on_lead.keys());
    for u in [inputs::inputs::translations::UNIT, inputs::inputs::descriptions::UNIT] {
        std::fs::remove_dir_all(todo(u)).unwrap();
    }
    run(&member, &d.path().join("member/home"));
    assert_eq!(both(), on_lead);
}
