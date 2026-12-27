//! A new install with nothing on the Mac: the first screen says how to set it up and carries the command over.
mod common;
use common::{start_sized, App};
use ma_mobile::{GUIDE_URL, INSTALL};
use rustcanvas::plugin::{Clipboard, Share};
use rustcanvas::DrawCmd;

const SIZES: [(&str, f32, f32); 4] = [("phone", 393.0, 852.0), ("small", 375.0, 667.0), ("tablet", 820.0, 1180.0), ("tablet-side", 1180.0, 820.0)];

fn fresh(test: &str, (name, w, h): (&str, f32, f32)) -> App {
    start_sized(&format!("{test}-{name}"), w, h)
}

fn words(app: &mut App) -> String {
    app.rt.frame().cmds.into_iter().filter_map(|c| match c { DrawCmd::Text { text, .. } => Some(text + " "), _ => None }).collect()
}

#[test]
fn a_new_install_shows_how_to_set_up_the_mac_and_keeps_both_entries() {
    for size in SIZES {
        let mut app = fresh("guide", size);
        // what is drawn at the top, then at the end of the steps; wrapped lines read as one
        let mut said = words(&mut app);
        app.cmd("scroll setup bottom");
        said += &words(&mut app);
        for part in ["Set up your Mac first", "Install it on your Mac", "Start it in a project", "Show the pairing code", "Ctrl-] then m, then s", "Tap Pair a Mac", "No account."] {
            assert!(said.contains(part), "{part} is missing at {}:\n{said}", size.0);
        }
        // the two entries stay on screen wherever the steps are scrolled to
        let seen = app.see();
        assert!(seen.contains("\"pair\"") && seen.contains("\"sample\""), "{seen}");
        app.tap("sample");
        assert!(app.rt.app.sample_on());
    }
}

#[test]
fn the_install_command_can_be_copied_and_shared() {
    for size in SIZES {
        let mut app = fresh("carry", size);
        app.tap("copy-install");
        assert_eq!(app.rt.plugin::<Clipboard>().unwrap().text.as_deref(), Some(INSTALL));
        assert!(app.see().contains("Command copied"), "{}", app.see());
        app.tap("share-install");
        let shared = app.rt.plugin::<Share>().unwrap().shared.clone();
        assert_eq!(shared.len(), 1);
        for part in [INSTALL, GUIDE_URL, "cd your-project\nmaster-agent", "Ctrl-] then m, then s"] {
            assert!(shared[0].contains(part), "{part} is not shared:\n{}", shared[0]);
        }
    }
}

/// "V=v1.2.3; rest" as ("1.2.3", "rest").
fn split_version(command: &str) -> (&str, &str) {
    command.strip_prefix("V=v").and_then(|s| s.split_once("; ")).expect("the command starts with its version")
}

/// The app must not teach a command the README does not have. A comment after a command is left out: zsh, typed into,
/// passes it on as arguments. The version is not compared: the README moves to a new one before its archives are published,
/// and the installed app updates itself. It has to be one the phone works with.
#[test]
fn the_install_command_is_the_readme_one() {
    let readme = include_str!("../../README.md");
    let block = readme.split("**Prebuilt binary**").nth(1).and_then(|s| s.split("```sh\n").nth(1)).and_then(|s| s.split("```").next()).expect("the README's prebuilt install block");
    let commands: Vec<&str> = block.lines().map(|l| l.split("  #").next().unwrap().trim_end()).collect();
    let (mine, rest) = split_version(INSTALL);
    assert_eq!(rest, split_version(&commands.join("\n")).1);
    let parts: Vec<u32> = mine.split('.').map(|n| n.parse().expect("a version")).collect();
    assert!(parts >= vec![0, 12, 0], "the phone needs master-agent 0.12.0 or later, the app installs {mine}");
}
