//! Open items do not pile up: a stop names the ones linked to the worker, master_status warns about the ones that are likely stale.
mod mcommon;
use mcommon::*;
use serde_json::{json, Value};

/// `ITEM_LINKED` ids of a worker_stop reply.
fn linked(lines: &[String]) -> Vec<String> {
    fields(lines, "ITEM_LINKED").iter().map(|f| f[1].clone()).collect()
}

#[test]
fn worker_stop_lists_the_items_linked_by_field_or_by_name_and_no_others() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    g.ok("worker_start", json!({"name": "api", "cwd": g.repo, "brief": "say hi"}));
    let added = g.ok("items", json!({"action": "add", "text": "wait: ship the parser", "worker": "api"}));
    assert_eq!(fields(&added, "ITEM")[0][4], "api", "{added:?}");
    g.ok("items", json!({"action": "add", "text": "ask: does API need a token?"}));
    g.ok("items", json!({"action": "add", "text": "rename the apis folder and api-v2"}));
    g.ok("items", json!({"action": "add", "text": "for another one", "worker": "web"}));
    let l = g.ok("worker_stop", json!({"name": "api", "summary": "did the job"}));
    assert_eq!(linked(&l), ["i1", "i2"], "{l:?}");
    assert!(l.iter().any(|x| x.starts_with("do ITEM_LINKED:") && x.contains("action=done")), "{l:?}");
    // they are only listed: the master decides
    assert_eq!(fields(&g.ok("items", json!({"action": "list"})), "ITEM").len(), 4);
}

#[test]
fn worker_stop_says_nothing_about_items_when_none_is_linked() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    g.ok("worker_start", json!({"name": "api", "cwd": g.repo, "brief": "say hi"}));
    g.ok("items", json!({"action": "add", "text": "unrelated"}));
    let l = g.ok("worker_stop", json!({"name": "api", "summary": "did the job"}));
    assert!(!l.iter().any(|x| x.contains("ITEM_LINKED")), "{l:?}");
}

/// Items as items.json holds them, `days` old.
fn put_items(g: &G, items: &[(&str, i64, &str)]) {
    let clock = ma_notes::clock::Clock::System;
    let list: Vec<Value> = items.iter().map(|(id, days, due)| json!({"id": id, "kind": "wait", "text": "t", "session": "", "since": clock.iso_in(-days * 86400), "due": due})).collect();
    let path = g.notes_dir().join("focus/probe-work-sido/items.json");
    std::fs::write(path, json!({"next": 100, "items": list}).to_string()).unwrap();
}

fn stale(g: &G) -> Option<Vec<String>> {
    let l = g.ok("master_status", json!({}));
    let found = fields(&l, "ITEMS_STALE").into_iter().next();
    assert_eq!(found.is_some(), l.iter().any(|x| x.starts_with("do ITEMS_STALE:")), "{l:?}");
    found
}

#[test]
fn master_status_names_the_undated_items_older_than_three_days() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    assert_eq!(stale(&g), None);
    put_items(&g, &[("i1", 2, ""), ("i2", 9, "2030-01-01")]);
    assert_eq!(stale(&g), None, "young, or old with a due date");
    put_items(&g, &[("i1", 2, ""), ("i2", 9, "2030-01-01"), ("i3", 4, ""), ("i4", 9, "")]);
    let f = stale(&g).unwrap();
    assert_eq!(f[1..], ["4 open, 2 with no due date older than 3 days", "i3,i4"]);
}

#[test]
fn master_status_names_every_item_over_thirty() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    let ids: Vec<String> = (1..=31).map(|n| format!("i{n}")).collect();
    let mut items: Vec<(&str, i64, &str)> = ids.iter().map(|i| (i.as_str(), 0, "")).collect();
    put_items(&g, &items[..30]);
    assert_eq!(stale(&g), None, "thirty is not yet too many");
    put_items(&g, &items);
    let f = stale(&g).unwrap();
    assert_eq!(f[1..], ["31 open (over 30)".to_string(), ids.join(",")]);
    items[0].1 = 5;
    put_items(&g, &items);
    assert_eq!(stale(&g).unwrap()[1], "31 open (over 30), 1 with no due date older than 3 days");
}
