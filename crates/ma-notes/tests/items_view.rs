//! `Notes::items_view`: what a window shows of the open items. It reads only, and whatever the files hold it answers (never an error, never a panic).
use ma_notes::items::ItemRow;
use ma_notes::Notes;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

struct Box_ {
    _dir: tempfile::TempDir,
    notes: Notes,
    focus: PathBuf,
}

fn notes_with_focus() -> Box_ {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap().join("notes");
    let focus = root.join("focus/f-1");
    std::fs::create_dir_all(&focus).unwrap();
    std::fs::write(root.join("config.json"), "{}").unwrap();
    let notes = Notes::open(root.to_str().unwrap()).unwrap();
    Box_ { _dir: dir, notes, focus }
}

/// every file under `root` (relative path -> bytes)
fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.insert(p.strip_prefix(base).unwrap().display().to_string(), std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn row(id: &str, kind: &str, text: &str, session: &str, due: &str) -> ItemRow {
    ItemRow { id: id.into(), kind: kind.into(), text: text.into(), session: session.into(), since: "2026-12-18T10:00:00+07:00".into(), due: due.into(), worker: String::new() }
}

#[test]
fn items_view_lists_the_items_in_file_order_and_names_the_workers() {
    let b = notes_with_focus();
    std::fs::write(
        b.focus.join("items.json"),
        r#"{"next": 4, "x-top": 1, "items": [
 {"id": "i1", "kind": "ask", "text": "who  pays", "session": "cli_a", "since": "2026-12-18T10:00:00+07:00", "due": "2026-12-19 17:00", "x-unknown": true},
 {"id": "i3", "kind": "later", "text": "tidy up", "session": "", "since": "2026-12-18T10:00:00+07:00", "due": ""}]}"#,
    )
    .unwrap();
    std::fs::write(b.focus.join("focus.json"), r#"{"id": "f-1", "workers": [{"id": "cli_a", "name": "ana"}, {"id": "cli_b"}, {"name": "no id"}, 7]}"#).unwrap();
    let before = tree(&b.notes.root);
    let v = b.notes.items_view("f-1");
    assert!(!v.unreadable);
    assert_eq!(v.items, vec![row("i1", "ask", "who pays", "cli_a", "2026-12-19 17:00"), row("i3", "later", "tidy up", "", "")], "text is squashed like the list; unknown keys are ignored");
    assert_eq!(v.workers, vec![("cli_a".to_string(), "ana".to_string()), ("cli_b".to_string(), String::new())]);
    assert_eq!(v.legacy, 0);
    assert_eq!(before, tree(&b.notes.root), "reading wrote nothing: no open-items.md, no lock, no tmp file");
}

#[test]
fn a_missing_or_foreign_folder_is_an_empty_view_and_nothing_is_made() {
    let b = notes_with_focus();
    let before = tree(&b.notes.root);
    let dirs = |p: &Path| std::fs::read_dir(p).unwrap().count();
    let (top, focus_dirs) = (dirs(&b.notes.root), dirs(&b.notes.root.join("focus")));
    for fid in ["f-1", "no-such-focus", "../etc", ""] {
        let v = b.notes.items_view(fid);
        assert_eq!((v.items.len(), v.workers.len(), v.legacy, v.unreadable), (0, 0, 0, false), "{fid:?}");
    }
    assert_eq!(before, tree(&b.notes.root));
    assert_eq!((dirs(&b.notes.root), dirs(&b.notes.root.join("focus"))), (top, focus_dirs), "no folder appeared");
}

#[test]
fn garbage_partial_and_wrong_type_items_json_give_an_empty_list_and_the_flag() {
    let b = notes_with_focus();
    std::fs::write(b.focus.join("focus.json"), r#"{"id": "f-1", "workers": [{"id": "cli_a", "name": "ana"}]}"#).unwrap();
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("half written", b"{\"items\": [{\"id\": \"i1\"".to_vec()),
        ("empty file", vec![]),
        ("not utf-8", vec![0xff, 0xfe, b'{', b'}']),
        ("a list", b"[]".to_vec()),
        ("null", b"null".to_vec()),
        ("items is a number", br#"{"items": 5}"#.to_vec()),
        ("items is missing", br#"{"next": 1}"#.to_vec()),
        ("an entry is a number", br#"{"items": [{"id": "i1", "kind": "ask", "text": "ok"}, 1]}"#.to_vec()),
        ("an entry has no id", br#"{"items": [{"kind": "ask", "text": "ok"}]}"#.to_vec()),
        ("an id of the wrong type", br#"{"items": [{"id": 1, "text": "ok"}]}"#.to_vec()),
    ];
    for (what, bytes) in cases {
        std::fs::write(b.focus.join("items.json"), &bytes).unwrap();
        let before = tree(&b.notes.root);
        let v = b.notes.items_view("f-1");
        assert!(v.items.is_empty() && v.unreadable, "{what}: {v:?}");
        assert_eq!(v.workers.len(), 1, "{what}: the workers are read apart from the items");
        assert_eq!(before, tree(&b.notes.root), "{what}: reading changed a file or made one");
    }
    // fields of the wrong type are just empty, the item stays
    std::fs::write(b.focus.join("items.json"), r#"{"items": [{"id": "i1", "kind": 3, "text": ["x"], "session": null, "since": 1, "due": {}}]}"#).unwrap();
    let v = b.notes.items_view("f-1");
    assert!(!v.unreadable);
    assert_eq!(v.items, vec![ItemRow { id: "i1".into(), ..ItemRow::default() }]);
}

#[test]
fn an_unreadable_focus_json_leaves_the_items_alone() {
    let b = notes_with_focus();
    std::fs::write(b.focus.join("items.json"), r#"{"items": [{"id": "i1", "kind": "wait", "text": "x", "session": "cli_a"}]}"#).unwrap();
    std::fs::write(b.focus.join("focus.json"), "{\"half\": ").unwrap();
    let v = b.notes.items_view("f-1");
    assert_eq!((v.items.len(), v.workers.len(), v.unreadable), (1, 0, false));
}

#[test]
fn legacy_rows_are_counted_by_the_same_rule_as_open_items() {
    let b = notes_with_focus();
    let table = "| # | Item |\n| --- | --- |\n| 1 | first |\n| 2 | second |\n";
    // no items.json: a hand-written open-items.md is the legacy rows; a generated one is not
    std::fs::write(b.focus.join("open-items.md"), table).unwrap();
    assert_eq!(b.notes.items_view("f-1").legacy, 2);
    assert_eq!(b.notes.open_items("f-1").unwrap(), 2, "the same answer as the focus listing");
    std::fs::write(b.focus.join("open-items.md"), format!("<!-- generated by items.py from items.json -->\n{table}")).unwrap();
    assert_eq!(b.notes.items_view("f-1").legacy, 0);
    // with items.json: the legacy file is counted, the items are not
    std::fs::write(b.focus.join("items.json"), r#"{"items": [{"id": "i1", "text": "x"}]}"#).unwrap();
    std::fs::write(b.focus.join("open-items.legacy.md"), table).unwrap();
    let v = b.notes.items_view("f-1");
    assert_eq!((v.items.len(), v.legacy), (1, 2));
    assert_eq!(b.notes.open_items("f-1").unwrap(), 3);
}
