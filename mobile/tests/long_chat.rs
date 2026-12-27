//! A long chat under a finger: a redraw must not shape the whole history again (the watchdog kill of build 13).
mod common;
use common::{start, App};
use ma_mobile::{Chat, Key};
use rustcanvas::Phase;
use serde_json::json;
use std::time::{Duration, Instant};

/// `turns` turns of a session as a worker writes them: a question, an answer in markdown, two calls.
fn long(app: &mut App, turns: u64) -> Key {
    app.act(ma_mobile::Action::Sample);
    let key = Key::new("sample-mbp", "shop", 2);
    app.chat(&key);
    let mut items = Vec::new();
    for t in 0..turns {
        let o = 1000 + t * 10;
        items.push(json!({"k": "user", "o": o, "i": 0, "text": format!("Question {t}: why does the checkout page of order {t} lose the basket after a reload?")}));
        items.push(json!({"k": "tool", "o": o + 1, "i": 0, "id": format!("c{t}"), "name": "Read", "cat": "read", "target": format!("src/cart{t}.ts")}));
        items.push(json!({"k": "result", "o": o + 2, "i": 0, "id": format!("c{t}"), "text": "ok"}));
        let text = format!("## Finding {t}\n\nThe basket of **order{t}** lives in `memory{t}` only, so a reload{t} starts from nothing. \
            Persisting it in storage{t} fixes checkout{t}, and the server{t} still validates every price{t} before payment{t}.\n\n\
            - first{t} save the lines{t} after each change\n- then{t} read them back at start{t}\n\n```ts\nconst basket{t} = load({t});\n```\n\n\
            | file | change |\n|---|---|\n| cart{t}.ts | keeps the lines{t} |\n");
        items.push(json!({"k": "assistant", "o": o + 3, "i": 0, "text": text}));
    }
    let chat = app.rt.app.chats.entry(key.clone()).or_insert_with(Chat::default);
    chat.items = serde_json::from_value(json!(items)).unwrap();
    app.rt.app.expanded.clear();
    app.settle();
    key
}

/// What the iPhone host does for one touch sample and the repaint after it.
fn frames(app: &mut App, n: u32) -> Vec<Duration> {
    let mut y = 300.0;
    app.rt.touch(1, Phase::Down, 200.0, y);
    let times = (0..n)
        .map(|_| {
            y += 8.0;
            let t = Instant::now();
            app.rt.touch(1, Phase::Move, 200.0, y);
            app.rt.wants_keyboard(); // status()
            app.rt.scene();
            t.elapsed()
        })
        .collect();
    app.rt.touch(1, Phase::Up, 200.0, y);
    times
}

#[test]
fn a_redraw_under_a_finger_does_not_shape_the_history_again() {
    let mut app = start("long-scroll");
    long(&mut app, 60);
    let open = ma_mobile::texts_laid();
    assert!(open > 60 * 5, "the history was laid out: {open}");
    frames(&mut app, 30);
    assert_eq!(ma_mobile::texts_laid() - open, 0, "texts shaped again in 30 frames of a scroll");
}

#[test]
#[ignore = "timings, run by hand: cargo test --release --test long_chat -- --ignored --nocapture"]
fn timings() {
    for turns in [10, 50, 150, 400] {
        let mut app = start(&format!("long-{turns}"));
        let t = Instant::now();
        long(&mut app, turns);
        let load = t.elapsed();
        let mut times = frames(&mut app, 30);
        times.sort();
        println!("turns={turns} load={load:?} move+status+scene median={:?} max={:?}", times[times.len() / 2], times[times.len() - 1]);
    }
}
