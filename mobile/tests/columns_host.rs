//! What the host says about an iPad: its name, and the room its window buttons take.
mod common;
use common::{start_sized, App};
use ma_mobile::native::{set_pad, set_window_lead};
use ma_mobile::{Action, Tab};
use rustcanvas::DrawCmd;

fn texts(app: &mut App) -> Vec<(String, f32, f32)> {
    app.rt.frame().cmds.into_iter().filter_map(|c| match c { DrawCmd::Text { text, x, y, .. } => Some((text, x, y)), _ => None }).collect()
}

#[test]
fn an_ipad_is_not_called_a_phone() {
    set_pad(true);
    let mut app = start_sized("pad-words", 393.0, 852.0);
    let said: String = texts(&mut app).into_iter().map(|t| t.0 + " ").collect();
    assert!(said.contains("your iPad") && !said.contains("phone"), "{said}");
    app.tap("sample");
    for tab in [Tab::Settings, Tab::Items] {
        app.act(Action::Tab(tab));
        let said: String = texts(&mut app).into_iter().map(|t| t.0 + " ").collect();
        assert!(!said.contains("this phone") && !said.contains("This phone") && !said.contains("the iPhone"), "{said}");
    }
}

#[test]
fn only_the_leftmost_header_steps_past_the_window_buttons() {
    set_window_lead(66.0);
    for (w, first) in [(1180.0, "Masters"), (900.0, ""), (393.0, "Masters")] {
        let mut app = start_sized(&format!("lead-{w}"), w, 800.0);
        app.tap("sample");
        let seen = texts(&mut app);
        // nothing of a header's first line is under the buttons
        let top: Vec<_> = seen.iter().filter(|t| t.2 < 59.0 + 34.0 && t.2 >= 59.0).collect();
        if w == 393.0 || w >= 1100.0 {
            let title = top.iter().find(|t| t.0 == first).expect("the title");
            assert!(title.1 >= 66.0, "{w}: {title:?}");
        }
        assert!(top.iter().all(|t| t.1 >= 66.0), "{w}: {top:?}");
    }
}
