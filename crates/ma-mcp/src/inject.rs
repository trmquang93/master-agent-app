//! The flags that give a claude its MCP server and its permission to use it, added by the `claude` shim and by `spawn_master`
//! (and by the worker spawner, which calls the same function).
//!
//! * `--mcp-config=<json>` in the `=` form (the flag is variadic: the spaced form would swallow the prompt that follows it);
//!   the user's own `--mcp-config` stays, both load.
//! * `permissions.allow: ["mcp__master__*"]` and the window's hooks go into `--settings`. claude keeps only the LAST `--settings`
//!   (measured, 2.1.348), so the user's own `--settings` (inline JSON or a file) is MERGED, never followed by a second one.
//! * Adding twice changes nothing.
//! * A single-shot claude (`-p`) gets no background hook (`asyncRewake`): it runs such a hook in the foreground, so the master's, which waits for
//!   events, would hold it before its first turn (measured, 2.1.356).
use ma_proto::tool::{ALLOW_RULE, SERVER_NAME};
use serde_json::{json, Value};
use std::path::Path;

/// First arguments after which claude is not starting a session: nothing to inject.
const NO_SESSION: &[&str] = &[
    "mcp", "config", "update", "upgrade", "doctor", "install", "setup-token", "plugin", "plugins", "migrate-installer", "auth", "agents", "--version", "-v", "-h",
    "--help",
];

/// The mod that reads the logs of cloud workers for their panes (ma_master::cloud): path in the plugin folder, and its text.
const CLOUD_READER: &[(&str, &str)] = &[
    (".claude-plugin/plugin.json", include_str!("../mods/cloud-reader/.claude-plugin/plugin.json")),
    ("hooks/hooks.json", include_str!("../mods/cloud-reader/hooks/hooks.json")),
    ("hooks/register.ts", include_str!("../mods/cloud-reader/hooks/register.ts")),
];

pub fn write_cloud_reader(dir: &Path) -> std::io::Result<()> {
    for (name, text) in CLOUD_READER {
        let f = dir.join(name);
        if let Some(p) = f.parent() {
            std::fs::create_dir_all(p)?;
        }
        if std::fs::read_to_string(&f).map_or(true, |had| had != *text) {
            std::fs::write(f, text)?;
        }
    }
    Ok(())
}

/// The master's claude loads the reader mod written to `dir`; nothing for a single-shot run, a subcommand, or a `dir` not written.
pub fn add_cloud_reader(mut args: Vec<String>, dir: &Path) -> Vec<String> {
    // inject_args put its flags in front, so the user's first word follows them
    let own = |a: &String| a == "--settings" || a.starts_with("--mcp-config=");
    let first = args.iter().enumerate().find(|(i, a)| !own(a) && !(*i > 0 && args[i - 1] == "--settings")).map(|x| x.1.as_str());
    if first.is_some_and(|f| NO_SESSION.contains(&f)) || args.iter().any(|a| a == "-p" || a == "--print") || !dir.join(CLOUD_READER[0].0).is_file() {
        return args;
    }
    let flag = format!("--plugin-dir={}", dir.display());
    if !args.contains(&flag) {
        args.insert(0, flag);
    }
    args
}

pub fn mcp_config(exe: &Path) -> Value {
    // alwaysLoad: the tools are in the model's prompt from the first turn, never behind tool search (claude 2.1.348 accepts the key)
    json!({"mcpServers": {SERVER_NAME: {"command": exe.display().to_string(), "args": ["mcp"], "alwaysLoad": true}}})
}

pub fn mcp_config_json(exe: &Path) -> String {
    mcp_config(exe).to_string()
}

/// `base` (the user's settings, or none) plus the allow rule and, when given, the window's hooks. Idempotent.
pub fn merge_settings(base: Option<Value>, hooks: Option<&Value>) -> Value {
    let mut s = match base {
        Some(Value::Object(m)) => Value::Object(m),
        _ => json!({}),
    };
    // permissions.allow
    if !s["permissions"].is_object() {
        s["permissions"] = json!({});
    }
    if !s["permissions"]["allow"].is_array() {
        s["permissions"]["allow"] = json!([]);
    }
    let allow = s["permissions"]["allow"].as_array_mut().unwrap();
    if !allow.iter().any(|a| a == ALLOW_RULE) {
        allow.push(json!(ALLOW_RULE));
    }
    // hooks: our groups after the user's, each once
    if let Some(Value::Object(ours)) = hooks.and_then(|h| h.get("hooks")).cloned() {
        if !s["hooks"].is_object() {
            s["hooks"] = json!({});
        }
        for (event, groups) in ours {
            if !s["hooks"][&event].is_array() {
                s["hooks"][&event] = json!([]);
            }
            let have = s["hooks"][&event].as_array_mut().unwrap();
            for g in groups.as_array().into_iter().flatten() {
                if !have.contains(g) {
                    have.push(g.clone());
                }
            }
        }
    }
    s
}

/// The value of a `--settings` argument: inline JSON, or the JSON file it names.
fn read_settings(v: &str) -> Option<Value> {
    let v = v.trim();
    let text = if v.starts_with('{') { v.to_string() } else { std::fs::read_to_string(v).ok()? };
    serde_json::from_str(&text).ok().filter(Value::is_object)
}

/// `args` = the arguments after `claude`. Returns them with the MCP config and the merged settings in front.
/// A user `--settings` that cannot be read is left alone (and no allow rule is added: claude would then ask, not break).
pub fn inject_args(args: &[String], hooks_json: Option<&str>, exe: &Path) -> Vec<String> {
    if args.first().map_or(false, |a| NO_SESSION.contains(&a.as_str())) {
        return args.to_vec();
    }
    let mut hooks: Option<Value> = hooks_json.and_then(|h| serde_json::from_str(h).ok());
    if args.iter().any(|a| a == "-p" || a == "--print") {
        for groups in hooks.iter_mut().filter_map(|h| h["hooks"].as_object_mut()).flat_map(|h| h.values_mut()).filter_map(Value::as_array_mut) {
            groups.retain(|g| !g["hooks"].as_array().is_some_and(|h| h.iter().any(|h| h["asyncRewake"] == true)));
        }
    }
    let mut out = args.to_vec();
    // --settings: merge into the last one (claude uses only that one), or add ours
    let last = out.iter().rposition(|a| a == "--settings" || a.starts_with("--settings="));
    match last {
        Some(i) if out[i] == "--settings" => {
            if let Some(user) = out.get(i + 1).and_then(|v| read_settings(v)) {
                out[i + 1] = merge_settings(Some(user), hooks.as_ref()).to_string();
            }
        }
        Some(i) => {
            if let Some(user) = read_settings(&out[i]["--settings=".len()..]) {
                out[i] = format!("--settings={}", merge_settings(Some(user), hooks.as_ref()));
            }
        }
        None => {
            out.insert(0, merge_settings(None, hooks.as_ref()).to_string());
            out.insert(0, "--settings".into());
        }
    }
    // --mcp-config: ours once, in front (the user's own stay where they are)
    let ours = format!("--mcp-config={}", mcp_config_json(exe));
    if !out.contains(&ours) {
        out.insert(0, ours);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn exe() -> PathBuf {
        PathBuf::from("/x/master-agent")
    }
    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }
    const HOOKS: &str = r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"'/x/master-agent' hook Stop"}]}]}}"#;

    #[test]
    fn the_master_loads_the_cloud_reader_once() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("cloud-reader");
        let base = inject_args(&v(&["--model", "opus"]), Some(HOOKS), &exe());
        assert_eq!(add_cloud_reader(base.clone(), &dir), base, "not written: not loaded");
        write_cloud_reader(&dir).unwrap();
        let out = add_cloud_reader(base.clone(), &dir);
        assert_eq!(out[0], format!("--plugin-dir={}", dir.display()));
        assert_eq!(&out[1..], &base[..]);
        assert_eq!(add_cloud_reader(out.clone(), &dir), out);
        for a in [&["-p", "hi"][..], &["mcp", "list"]] {
            let as_is = inject_args(&v(a), Some(HOOKS), &exe());
            assert_eq!(add_cloud_reader(as_is.clone(), &dir), as_is, "{a:?}");
        }
    }

    fn setting_of(args: &[String]) -> Value {
        let i = args.iter().rposition(|a| a == "--settings").unwrap();
        serde_json::from_str(&args[i + 1]).unwrap()
    }

    #[test]
    fn adds_the_mcp_config_in_the_equals_form_and_the_allow_rule() {
        let out = inject_args(&v(&["-p", "hi"]), Some(HOOKS), &exe());
        assert_eq!(out[0], format!("--mcp-config={}", mcp_config_json(&exe())));
        assert!(out[0].contains(r#""command":"/x/master-agent""#) && out[0].contains(r#""args":["mcp"]"#));
        assert_eq!(&out[1..2], ["--settings"]);
        let s = setting_of(&out);
        assert_eq!(s["permissions"]["allow"], json!(["mcp__master__*"]));
        assert_eq!(s["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(&out[3..], ["-p", "hi"], "the user's arguments follow untouched");
    }

    /// Protects: `claude -p` as the master hung, its first turn never came (0.9.0 and 0.9.1).
    #[test]
    fn a_single_shot_claude_gets_no_background_hook() {
        let hooks = r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"hook Stop"}]},{"hooks":[{"type":"command","command":"wait-events","asyncRewake":true}]}]}}"#;
        let stop = |args: &[&str]| setting_of(&inject_args(&v(args), Some(hooks), &exe()))["hooks"]["Stop"].to_string();
        for print in ["-p", "--print"] {
            let s = stop(&["--model", "haiku", print, "hi"]);
            assert!(s.contains("hook Stop") && !s.contains("wait-events"), "{print}: {s}");
        }
        assert!(stop(&["hi"]).contains("wait-events"), "an interactive one keeps it");
    }

    #[test]
    fn adding_twice_changes_nothing() {
        let once = inject_args(&v(&["-p", "hi"]), Some(HOOKS), &exe());
        let twice = inject_args(&once, Some(HOOKS), &exe());
        assert_eq!(once, twice);
        assert_eq!(twice.iter().filter(|a| a.starts_with("--mcp-config=")).count(), 1);
        assert_eq!(twice.iter().filter(|a| *a == "--settings").count(), 1);
    }

    #[test]
    fn keeps_the_users_own_mcp_config_and_merges_the_users_own_settings() {
        let user_settings = r#"{"model":"opus","permissions":{"allow":["Bash(ls:*)"],"deny":["Read(.env)"]},"hooks":{"Stop":[{"hooks":[{"type":"command","command":"mine"}]}]}}"#;
        let args = v(&["--mcp-config", "mine.json", "--settings", user_settings, "-p", "hi"]);
        let out = inject_args(&args, Some(HOOKS), &exe());
        // their flags are still there, in order, after ours
        let i = out.iter().position(|a| a == "--mcp-config").unwrap();
        assert_eq!(&out[i..i + 2], ["--mcp-config", "mine.json"]);
        assert!(out[0].starts_with("--mcp-config={"));
        // one --settings, theirs merged
        assert_eq!(out.iter().filter(|a| *a == "--settings").count(), 1);
        let s = setting_of(&out);
        assert_eq!(s["model"], "opus");
        assert_eq!(s["permissions"]["allow"], json!(["Bash(ls:*)", "mcp__master__*"]));
        assert_eq!(s["permissions"]["deny"], json!(["Read(.env)"]));
        let stop = s["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2, "their hook and the window's");
        assert_eq!(stop[0]["hooks"][0]["command"], "mine");
        assert_eq!(&out[out.len() - 2..], ["-p", "hi"]);
    }

    #[test]
    fn settings_equals_form_and_settings_file_are_merged_too() {
        let dir = std::env::temp_dir().join(format!("ma-inject-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("s.json");
        std::fs::write(&f, r#"{"env":{"A":"1"}}"#).unwrap();
        let out = inject_args(&v(&[&format!("--settings={}", f.display()), "hi"]), None, &exe());
        let a = out.iter().find(|a| a.starts_with("--settings=")).unwrap();
        let s: Value = serde_json::from_str(&a["--settings=".len()..]).unwrap();
        assert_eq!(s["env"]["A"], "1");
        assert_eq!(s["permissions"]["allow"], json!(["mcp__master__*"]));
        assert_eq!(out.last().unwrap(), "hi");
        // an unreadable file is left exactly as given
        let bad = v(&["--settings", "/nonexistent/s.json", "hi"]);
        let out = inject_args(&bad, None, &exe());
        assert_eq!(&out[1..], &bad[..]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn of_two_settings_the_last_one_is_merged() {
        let out = inject_args(&v(&["--settings", r#"{"a":1}"#, "--settings", r#"{"b":2}"#]), None, &exe());
        let idx: Vec<_> = out.iter().enumerate().filter(|(_, a)| *a == "--settings").map(|(i, _)| i).collect();
        assert_eq!(idx.len(), 2);
        assert_eq!(out[idx[0] + 1], r#"{"a":1}"#);
        assert_eq!(serde_json::from_str::<Value>(&out[idx[1] + 1]).unwrap()["b"], 2);
        assert!(out[idx[1] + 1].contains("mcp__master__*"));
    }

    #[test]
    fn subcommands_and_version_are_left_alone() {
        for a in [&["mcp", "list"][..], &["--version"], &["config", "get"], &["update"]] {
            assert_eq!(inject_args(&v(a), Some(HOOKS), &exe()), v(a), "{a:?}");
        }
    }
}
