//! The PRs and MRs a worker opened, read from its own tool hooks. A worker that starts in the main checkout and makes its own worktree and
//! PR has no branch, worktree or PR recorded, so the PR lane (sweep.rs) cannot say whose PR it is. The PostToolUse hook of a Bash (or
//! REPL) call hands this module the command that ran and what it printed; only a PR the output itself names is returned, and no other
//! tool is read. Pure: no files, no processes (the layer records what this returns, worker_prs.rs).
//!
//! * A command counts when it runs `gh pr create|ready|edit|merge` or `glab mr create|update|merge|note` at a command position: after
//!   `&&` `;` `|` a newline, `(`, a backtick, `sh -c '`, `VAR=x`, `sudo`. The text of a `grep "gh pr create"` or an `echo` does not.
//! * The PR is named by a URL `…/pull/N` or `…/merge_requests/N` (any host, any subgroup depth) alone on a line of the output (or after
//!   a label like "PR: "), by gh's "pull request #N" /
//!   "owner/repo#N", by glab's "merge request !N" (for a command that names no target, only as a status line: a commit's "Merge pull
//!   request #N" is no sign) or a line starting `!N`, or by a line holding only the number when the command asked for
//!   the number (`--json number`, `.number`, `iid`). A URL, number or branch in the command's input names nothing.
//! * A command that names its target (`gh pr ready 12`) is confirmed only by that number in the output; one that does not (the branch
//!   checked out where it ran) takes the last PR the output names.
use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Provider {
    GitHub,
    GitLab,
}

impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Provider::GitHub => "github",
            Provider::GitLab => "gitlab",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Draft,
    Ready,
    Merged,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Draft => "draft",
            State::Ready => "ready",
            State::Merged => "merged",
        }
    }
}

/// One PR or MR a command's output named.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Seen {
    pub provider: Provider,
    pub number: i64,
    pub url: Option<String>,
    /// from the command's flags (--draft, ready); None: the command says nothing about it (edit, note)
    pub state: Option<State>,
    /// The command was about the branch checked out where it ran (a create, a ready without a target): the PR is that branch's.
    pub here: bool,
    /// --head / --source-branch of a create
    pub head: Option<String>,
    /// Where it ran: the hook's cwd, moved by the last `cd X` before it in the command. None: a cd that cannot be followed (a variable, ~).
    pub dir: Option<String>,
}

struct Cmd {
    provider: Provider,
    verb: String,
    args: Vec<String>,
    dir: Option<String>,
}

fn re(cell: &'static OnceLock<Regex>, p: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(p).unwrap())
}

// -- the command ------------------------------------------------------------------------------------------------------------
const WRAPPERS: &[&str] = &["env", "sudo", "time", "command", "exec", "nohup", "then", "do", "else", "if", "while", "until", "!", "await", "return", "xargs"];

fn is_assignment(tok: &str) -> bool {
    match tok.split_once('=') {
        Some((k, _)) => !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !k.starts_with(|c: char| c.is_ascii_digit()),
        None => false,
    }
}

/// Does a command start at byte `at` of `text`? What stands before it, after env assignments and wrappers like sudo.
fn at_command_position(text: &str, at: usize) -> bool {
    let mut before = text[..at].trim_end_matches([' ', '\t']);
    // flags of a wrapper (sudo -E) are peeled only when the wrapper itself is found behind them
    let mut flags_from: Option<&str> = None;
    loop {
        let start = before.rfind(|c: char| c.is_whitespace()).map_or(0, |i| i + 1);
        let tok = &before[start..];
        if tok.len() > 1 && tok.starts_with('-') {
            flags_from.get_or_insert(before);
            before = before[..start].trim_end_matches([' ', '\t']);
        } else if !tok.is_empty() && (is_assignment(tok) || WRAPPERS.contains(&tok)) {
            before = before[..start].trim_end_matches([' ', '\t']);
            flags_from = None;
        } else {
            if let Some(b) = flags_from {
                before = b;
            }
            break;
        }
    }
    let Some(last) = before.chars().next_back() else { return true };
    match last {
        ';' | '&' | '|' | '(' | '{' | '\n' | '`' => true,
        // a quoted command: sh -c 'gh pr create', eval "gh pr create"
        '\'' | '"' => {
            let inner = before[..before.len() - 1].trim_end_matches([' ', '\t']);
            let tok = inner.rsplit(|c: char| c.is_whitespace()).next().unwrap_or("");
            // `("` is not `$("`: a script that writes a test holds bash("gh pr create")
            tok == "eval" || tok.ends_with("$(") || (tok.starts_with('-') && !tok.starts_with("--") && tok.ends_with('c'))
        }
        _ => false,
    }
}

fn is_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "/._-~".contains(c)
}

/// Split the text after a command word into arguments, up to the next separator. Quotes group; an unpaired quote is the wrapper's own.
fn args_of(tail: &str) -> Vec<String> {
    let mut args = vec![];
    let mut cur = String::new();
    let mut have = false;
    let cs: Vec<char> = tail.chars().collect();
    let mut i = 0;
    let push = |args: &mut Vec<String>, cur: &mut String, have: &mut bool| {
        if *have {
            args.push(std::mem::take(cur));
            *have = false;
        }
    };
    while i < cs.len() {
        let c = cs[i];
        match c {
            '\n' | ';' | '`' | ')' => break,
            '&' | '|' => break,
            c if c.is_whitespace() => push(&mut args, &mut cur, &mut have),
            '\\' => {
                if let Some(&n) = cs.get(i + 1) {
                    cur.push(n);
                    have = true;
                    i += 1;
                }
            }
            // an unpaired quote is the closing one of a `sh -c '…'` around the command: dropped
            '\'' | '"' => {
                if let Some(p) = cs[i + 1..].iter().position(|&x| x == c) {
                    cur.extend(&cs[i + 1..i + 1 + p]);
                    have = true;
                    i += p + 1;
                }
            }
            _ => {
                cur.push(c);
                have = true;
            }
        }
        i += 1;
    }
    push(&mut args, &mut cur, &mut have);
    args
}

/// The directory of a command: `cwd` moved by the last `cd X` in front of it.
fn dir_before(text: &str, at: usize, cwd: &str) -> Option<String> {
    static CD: OnceLock<Regex> = OnceLock::new();
    let r = re(&CD, r#"(?:^|[;&|\n({`'"]\s*)(?:cd|pushd)\s+("[^"]*"|'[^']*'|[^\s;&|)'"`]+)"#);
    let Some(m) = r.captures_iter(&text[..at]).last() else { return Some(cwd.to_string()) };
    let t = m[1].trim_matches(|c| c == '"' || c == '\'');
    if t.is_empty() || t.contains('$') || t.starts_with('~') || t == "-" {
        return None;
    }
    if t.starts_with('/') {
        Some(t.to_string())
    } else if cwd.is_empty() {
        None
    } else {
        Some(format!("{}/{t}", cwd.trim_end_matches('/')))
    }
}

fn commands(text: &str, cwd: &str) -> Vec<Cmd> {
    static CMD: OnceLock<Regex> = OnceLock::new();
    let r = re(&CMD, r"(?:^|[^A-Za-z0-9_.\-])(gh\s+pr|glab\s+mr)\s+(create|ready|edit|merge|update|note)\b");
    let mut out = vec![];
    for c in r.captures_iter(text) {
        let (word, verb) = (c.get(1).unwrap(), c.get(2).unwrap());
        // the command word starts here; a path before it (/opt/homebrew/bin/gh) belongs to it
        let mut start = word.start();
        if text[..start].ends_with('/') {
            start = text[..start].rfind(|ch: char| !is_path_char(ch)).map_or(0, |i| i + 1);
        }
        let (provider, ok) = match (word.as_str().starts_with("gh"), verb.as_str()) {
            (true, "create" | "ready" | "edit" | "merge") => (Provider::GitHub, true),
            (false, "create" | "update" | "merge" | "note") => (Provider::GitLab, true),
            (true, _) => (Provider::GitHub, false),
            (false, _) => (Provider::GitLab, false),
        };
        if !ok || !at_command_position(text, start) {
            continue;
        }
        out.push(Cmd { provider, verb: verb.as_str().to_string(), args: args_of(&text[verb.end()..]), dir: dir_before(text, start, cwd) });
    }
    out
}

// -- the output ---------------------------------------------------------------------------------------------------------------
struct Named {
    /// None: a bare number, the command's own provider
    provider: Option<Provider>,
    number: i64,
    url: Option<String>,
    at: usize,
    /// words that speak of a PR without being gh's or glab's own status line (a commit subject, a sentence): they only confirm a number
    /// the command itself named
    mention: bool,
}

/// Is what stands before "pull request" on its line the start of a status line ("✓ Squashed and merged ")? Not "Merge pull request"
/// of a commit, and never a diff's + or -.
fn status_line(output: &str, at: usize) -> bool {
    static STATUS: OnceLock<Regex> = OnceLock::new();
    let before = &output[output[..at].rfind('\n').map_or(0, |i| i + 1)..at];
    re(&STATUS, r"(?i)^[^\w+\-]{0,8}(?:(?:(?:squashed|rebased) and )?merged |updated )?$").is_match(before)
}

/// Is this URL printed as gh and glab print one: alone on its line, or after a plain label ("PR: …", "url=…")? A URL inside code, a
/// diff line, a grep hit, an assertion or JSON is only a mention.
fn stands_alone(output: &str, start: usize, end: usize) -> bool {
    static LABEL: OnceLock<Regex> = OnceLock::new();
    static TAIL: OnceLock<Regex> = OnceLock::new();
    let before = &output[output[..start].rfind('\n').map_or(0, |i| i + 1)..start];
    let after = output[end..].split('\n').next().unwrap_or("");
    re(&LABEL, r"^ {0,2}(?:[A-Za-z][A-Za-z ]{0,30}[:=]\s*)?$").is_match(before) && re(&TAIL, r#"^(?:[/#?][^\s"'\\]*|[.,])?\s*$"#).is_match(after)
}

fn named(output: &str, asked_number: bool) -> Vec<Named> {
    static URL: OnceLock<Regex> = OnceLock::new();
    static GH: OnceLock<Regex> = OnceLock::new();
    static GL: OnceLock<Regex> = OnceLock::new();
    static GLN: OnceLock<Regex> = OnceLock::new();
    static BARE: OnceLock<Regex> = OnceLock::new();
    let url = re(&URL, r#"https?://[^\s"'<>)\]]+?/(?:(pull)|(?:-/)?(merge_requests))/(\d+)(?:[/?#.,;:\s"'<>)\]]|$)"#);
    let gh = re(&GH, r"(?i)\bpull request (?:[\w.\-]+/[\w.\-]+)?#(\d+)");
    let gl = re(&GL, r"(?i)\bmerge request (?:[\w.\-/]+)?!(\d+)");
    let gln = re(&GLN, r"(?m)^\s*!(\d+)\s");
    let bare = re(&BARE, r"(?m)^\s*[#!]?(\d+)\s*$");
    let mut v: Vec<Named> = vec![];
    for c in url.captures_iter(output) {
        let m = c.get(0).unwrap();
        let full = m.as_str();
        // the URL ends before the character that closed the match
        let end = full.rfind(|ch: char| ch.is_ascii_digit()).map_or(full.len(), |i| i + 1);
        if !stands_alone(output, m.start(), m.start() + end) {
            continue;
        }
        let provider = Some(if c.get(1).is_some() { Provider::GitHub } else { Provider::GitLab });
        v.push(Named { provider, number: c[3].parse().unwrap_or(0), url: Some(full[..end].to_string()), at: m.start(), mention: false });
    }
    for c in gh.captures_iter(output) {
        let at = c.get(0).unwrap().start();
        v.push(Named { provider: Some(Provider::GitHub), number: c[1].parse().unwrap_or(0), url: None, at, mention: !status_line(output, at) });
    }
    for c in gl.captures_iter(output) {
        let at = c.get(0).unwrap().start();
        v.push(Named { provider: Some(Provider::GitLab), number: c[1].parse().unwrap_or(0), url: None, at, mention: !status_line(output, at) });
    }
    for c in gln.captures_iter(output) {
        v.push(Named { provider: Some(Provider::GitLab), number: c[1].parse().unwrap_or(0), url: None, at: c.get(0).unwrap().start(), mention: false });
    }
    if asked_number && v.is_empty() {
        for c in bare.captures_iter(output) {
            v.push(Named { provider: None, number: c[1].parse().unwrap_or(0), url: None, at: c.get(0).unwrap().start(), mention: false });
        }
    }
    v.retain(|n| n.number > 0);
    v.sort_by_key(|n| n.at);
    v
}

fn target_of(args: &[String]) -> Vec<i64> {
    // flags that take no value: the token after them can be the target
    const BOOL: &[&str] = &[
        "--draft", "--squash", "--rebase", "--merge", "--auto", "--admin", "--delete-branch", "--undo", "--fill", "--fill-first", "--fill-verbose", "--web", "--wip",
        "--ready", "--yes", "--no-editor", "--remove-source-branch", "--squash-before-merge", "--when-pipeline-succeeds", "--dry-run", "--no-maintainer-edit",
        "--allow-collaboration", "--unlink-issues", "--recover", "--draft=false",
    ];
    static NUM: OnceLock<Regex> = OnceLock::new();
    static URLN: OnceLock<Regex> = OnceLock::new();
    let num = re(&NUM, r"^[#!]?(\d+)$");
    let urln = re(&URLN, r"/(?:pull|merge_requests)/(\d+)(?:[/?#]|$)");
    let mut out = vec![];
    let mut prev_takes_value = false;
    for a in args {
        if a.starts_with('-') {
            prev_takes_value = !a.contains('=') && !BOOL.contains(&a.as_str()) && !(a.len() == 2 && ["-d", "-y", "-w"].contains(&a.as_str()));
            continue;
        }
        if !prev_takes_value {
            if let Some(c) = num.captures(a) {
                out.push(c[1].parse().unwrap_or(0));
            } else if a.starts_with("http") {
                if let Some(c) = urln.captures(a) {
                    out.push(c[1].parse().unwrap_or(0));
                }
            }
        }
        prev_takes_value = false;
    }
    out.retain(|n| *n > 0);
    out
}

fn flag(args: &[String], names: &[&str]) -> bool {
    args.iter().any(|a| names.contains(&a.as_str()))
}

fn value(args: &[String], names: &[&str]) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        for n in names {
            if a == n {
                return it.next().cloned();
            }
            if let Some(v) = a.strip_prefix(&format!("{n}=")) {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn merged_in(output: &str) -> bool {
    static YES: OnceLock<Regex> = OnceLock::new();
    static NOT_YET: OnceLock<Regex> = OnceLock::new();
    re(&YES, r"(?i)\bmerged\b").is_match(output) && !re(&NOT_YET, r"(?i)will be|automatically|when (?:the )?pipeline|queued|auto-merge").is_match(output)
}

fn state_of(c: &Cmd, output: &str) -> Option<State> {
    let draft = |names: &[&str]| flag(&c.args, names);
    match (c.provider, c.verb.as_str()) {
        (Provider::GitHub, "create") => Some(if draft(&["--draft", "-d"]) { State::Draft } else { State::Ready }),
        (Provider::GitHub, "ready") => Some(if draft(&["--undo"]) { State::Draft } else { State::Ready }),
        (Provider::GitLab, "create") => Some(if draft(&["--draft", "--wip"]) { State::Draft } else { State::Ready }),
        (Provider::GitLab, "update") if draft(&["--draft", "--wip"]) => Some(State::Draft),
        (Provider::GitLab, "update") if draft(&["--ready"]) => Some(State::Ready),
        (_, "merge") if merged_in(output) => Some(State::Merged),
        _ => None,
    }
}

/// The PRs and MRs named by what `command` printed. `cwd` is where the hook says the session was.
pub fn seen(command: &str, output: &str, cwd: &str) -> Vec<Seen> {
    // the prefilter: most tool calls have nothing to do with a PR
    if !(command.contains("gh") || command.contains("glab")) || output.trim().is_empty() {
        return vec![];
    }
    let cmds = commands(command, cwd);
    if cmds.is_empty() {
        return vec![];
    }
    let asked = command.contains("number") || command.contains("iid");
    let names = named(output, asked);
    let mut out: Vec<Seen> = vec![];
    for c in &cmds {
        let mine: Vec<&Named> = names.iter().filter(|n| n.provider.is_none_or(|p| p == c.provider)).collect();
        let target = target_of(&c.args);
        let picked: Vec<&Named> = if target.is_empty() {
            mine.iter().rev().find(|n| !n.mention).copied().into_iter().collect()
        } else {
            mine.iter().filter(|n| target.contains(&n.number)).copied().collect()
        };
        // the same PR named twice (its URL and "pull request #N"): keep the one with a URL
        let mut found: Vec<&Named> = vec![];
        for n in picked {
            // the URL of a PR that the last line names only by its number
            let n = if n.url.is_none() { mine.iter().find(|m| m.number == n.number && m.url.is_some()).copied().unwrap_or(n) } else { n };
            match found.iter().position(|f| f.number == n.number) {
                Some(i) if found[i].url.is_none() => found[i] = n,
                Some(_) => {}
                None => found.push(n),
            }
        }
        let here = target.is_empty() && matches!(c.verb.as_str(), "create" | "ready");
        let head = if c.verb == "create" { value(&c.args, &["--head", "-H", "--source-branch", "-s"]) } else { None };
        for n in found {
            let s = Seen { provider: c.provider, number: n.number, url: n.url.clone(), state: state_of(c, output), here, head: head.clone(), dir: c.dir.clone() };
            match out.iter_mut().find(|o| o.provider == s.provider && o.number == s.number) {
                Some(o) => {
                    o.url = o.url.take().or(s.url);
                    o.state = s.state.or(o.state);
                    o.here |= s.here;
                    o.head = o.head.take().or(s.head);
                    if s.here {
                        o.dir = s.dir;
                    }
                }
                None => out.push(s),
            }
        }
    }
    out
}

// -- the hook payload ---------------------------------------------------------------------------------------------------------
fn strings(v: &Value, skip: &[&str], out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(a) => a.iter().for_each(|x| strings(x, skip, out)),
        Value::Object(o) => o.iter().filter(|(k, _)| !skip.contains(&k.as_str())).for_each(|(_, x)| strings(x, skip, out)),
        _ => {}
    }
}

/// (what ran, what it printed, where) of a PostToolUse payload. Only a tool that runs commands is read: a Bash command or a REPL script.
/// A Write, Edit or Read carries text that only mentions a command and a PR. The output is what was printed (stdout, stderr, a REPL
/// result), else every string of a response that has none of these (a string, content blocks); never the input, nor the diffs of
/// changed files that come along.
pub fn io_of(payload: &Value) -> (String, String, String) {
    let input = match payload["tool_name"].as_str() {
        Some("Bash") => payload["tool_input"]["command"].as_str(),
        Some("REPL") => payload["tool_input"]["code"].as_str(),
        _ => None,
    };
    let response = &payload["tool_response"];
    let printed: Vec<&Value> = ["stdout", "stderr", "result"].iter().filter_map(|k| response.get(*k)).collect();
    let mut output = vec![];
    match printed.is_empty() {
        true => strings(response, &["command", "code", "input", "tool_input"], &mut output),
        false => printed.into_iter().for_each(|v| strings(v, &["command", "code", "input", "tool_input"], &mut output)),
    }
    (input.unwrap_or("").to_string(), output.join("\n"), payload["cwd"].as_str().unwrap_or("").to_string())
}

// -- what is kept and told ------------------------------------------------------------------------------------------------------
/// The entry of workers/<name>/meta.json `prs_opened`.
pub fn entry(s: &Seen) -> Value {
    json!({"provider": s.provider.as_str(), "number": s.number, "url": s.url.clone().unwrap_or_default(), "state": s.state.map_or("", State::as_str)})
}

/// Merge one sighting into the list: the same PR keeps its URL and takes the newer state. The newest are kept.
pub fn merge_entry(list: &mut Vec<Value>, new: &Value) {
    match list.iter_mut().find(|e| e["provider"] == new["provider"] && e["number"] == new["number"]) {
        Some(e) => {
            for k in ["url", "state"] {
                if new[k].as_str().is_some_and(|s| !s.is_empty()) {
                    e[k] = new[k].clone();
                }
            }
        }
        None => list.push(new.clone()),
    }
    let n = list.len();
    if n > 20 {
        list.drain(..n - 20);
    }
}

/// `PR #12 <url> (draft)` for GitHub, `MR !12 <url> (ready)` for GitLab; url and state only when known.
pub fn line(e: &Value, with_url: bool) -> String {
    let n = e["number"].as_i64().unwrap_or(0);
    let mut s = if e["provider"] == "gitlab" { format!("MR !{n}") } else { format!("PR #{n}") };
    if with_url {
        if let Some(u) = e["url"].as_str().filter(|u| !u.is_empty()) {
            s.push(' ');
            s.push_str(u);
        }
    }
    if let Some(st) = e["state"].as_str().filter(|u| !u.is_empty()) {
        s.push_str(&format!(" ({st})"));
    }
    s
}

/// The PRs line of a RESULT: the newest three, one per ` | `; the URLs go first when the line would be over `max` chars. None: no PRs.
pub fn result_prefix(list: &[Value], max: usize) -> Option<String> {
    let last: Vec<&Value> = list.iter().rev().take(3).rev().collect();
    if last.is_empty() {
        return None;
    }
    for with_url in [true, false] {
        let s = last.iter().map(|e| line(e, with_url)).collect::<Vec<_>>().join(" | ");
        if s.chars().count() <= max || !with_url {
            return Some(s);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(command: &str, output: &str) -> Seen {
        let v = seen(command, output, "/work/main");
        assert_eq!(v.len(), 1, "{command} / {output}: {v:?}");
        v.into_iter().next().unwrap()
    }

    #[test]
    fn a_github_create_is_named_by_the_url_it_printed() {
        let s = one("gh pr create --draft --title t --body b", "Creating pull request for feat into main in o/r\n\nhttps://github.com/o/r/pull/41\n");
        assert_eq!((s.provider, s.number, s.state, s.here), (Provider::GitHub, 41, Some(State::Draft), true));
        assert_eq!(s.url.as_deref(), Some("https://github.com/o/r/pull/41"));
        assert_eq!(one("gh pr create --fill", "https://github.com/o/r/pull/42\n").state, Some(State::Ready));
    }

    #[test]
    fn a_url_counts_alone_on_its_line_or_after_a_label_never_inside_other_text() {
        for out in ["https://github.com/o/r/pull/41", "  https://github.com/o/r/pull/41  \n", "PR: https://github.com/o/r/pull/41\n", "url=https://github.com/o/r/pull/41/\n"] {
            assert_eq!(one("gh pr create --fill", out).number, 41, "{out:?}");
        }
        for out in [
            "+https://github.com/o/r/pull/21",
            "-    t.bash(\"gh pr create\", \"https://github.com/o/r/pull/21\\n\");",
            "docs/a.md:3: https://github.com/o/r/pull/21",
            "  left: Some(\"https://github.com/o/r/pull/21\")",
            "see https://github.com/o/r/pull/21 for more",
            "+Merge pull request #21 from o/feat",
            "    https://github.com/o/r/pull/61",
            "#58 MERGED https://github.com/o/r/pull/58",
        ] {
            assert!(seen("gh pr create --fill", out, "/w").is_empty(), "{out:?}");
        }
        assert!(seen("x(\"gh pr create\")", "https://github.com/o/r/pull/21", "/w").is_empty(), "(\" is a string, $(\" runs it");
        assert_eq!(one("await $(\"gh pr create --fill\")", "https://github.com/o/r/pull/21").number, 21);
    }

    #[test]
    fn a_commit_subject_names_a_pr_only_when_the_command_named_it_too() {
        let log = "47b4689c The browser remote approves only a question it can show whole (#64)\n132a7bb Merge pull request #58 from o/hub\nMerge pull request #61 from o/pics\n";
        for c in ["gh pr create --fill; git log", "gh pr merge --merge; git log", "rg 'x|gh pr create' && git log"] {
            assert!(seen(c, log, "/w").is_empty(), "{c}");
        }
        assert_eq!(one("gh pr merge 58 --merge && git log", log).number, 58);
        assert_eq!(one("gh pr merge", "✓ Squashed and merged pull request o/r#5 (title)").number, 5);
    }

    #[test]
    fn gitlab_urls_of_any_host_and_subgroup_depth() {
        let s = one("glab mr create --fill --draft", "!7 Title\nhttps://gitlab.com/g/p/-/merge_requests/7\n\nCreating merge request for f into main in g/p\n");
        assert_eq!((s.provider, s.number, s.state), (Provider::GitLab, 7, Some(State::Draft)));
        let s = one("glab mr create --fill", "https://code.internal.example/team/sub/deep/proj/-/merge_requests/1234\n");
        assert_eq!((s.provider, s.number, s.state), (Provider::GitLab, 1234, Some(State::Ready)));
        assert_eq!(s.url.as_deref(), Some("https://code.internal.example/team/sub/deep/proj/-/merge_requests/1234"));
        // an older GitLab has no "/-/" in the path
        assert_eq!(one("glab mr update 5 --ready", "https://git.example.org/g/p/merge_requests/5").state, Some(State::Ready));
    }

    #[test]
    fn commands_chained_wrapped_or_in_a_script_are_found() {
        let out = "https://github.com/o/r/pull/9\n";
        for c in [
            "git push -u origin f && gh pr create --fill",
            "cd ../wt && git push; gh pr create --fill; echo done",
            "bash -c 'gh pr create --fill && echo ok'",
            "sh -lc \"gh pr create --fill\"",
            "GH_TOKEN=x gh pr create --fill",
            "/opt/homebrew/bin/gh pr create --fill",
            "sudo -E gh pr create --fill",
            "const r = await $`gh pr create --fill`;",
            "echo start\ngh pr create --fill | tee out.txt",
        ] {
            assert_eq!(seen(c, out, "/w").len(), 1, "{c}");
        }
    }

    #[test]
    fn a_command_that_only_mentions_gh_pr_create_is_not_one() {
        let out = "docs/a.md: https://github.com/o/r/pull/3\n";
        for c in ["grep -rn \"gh pr create\" docs", "echo gh pr create", "git commit -m 'doc: gh pr create'", "ugh pr create", "cat notes-gh pr create.txt"] {
            assert!(seen(c, out, "/w").is_empty(), "{c}");
        }
    }

    #[test]
    fn other_gh_and_glab_commands_name_nothing() {
        let out = "https://github.com/o/r/pull/3\nhttps://gitlab.com/g/p/-/merge_requests/4\n";
        for c in ["gh pr list", "gh pr view 3", "gh pr checks", "gh pr diff", "gh issue create", "glab mr list", "glab mr view 4", "gh repo view"] {
            assert!(seen(c, out, "/w").is_empty(), "{c}");
        }
    }

    #[test]
    fn a_url_in_the_input_but_not_in_the_output_names_nothing() {
        assert!(seen("gh pr merge https://github.com/o/r/pull/12 --squash", "failed: no permission\n", "/w").is_empty());
        assert!(seen("gh pr edit 12 --body 'see https://github.com/o/r/pull/99'", "", "/w").is_empty());
        assert!(seen("gh pr create --body 'closes https://github.com/o/r/pull/5'", "error: not logged in", "/w").is_empty());
        // a bare number in the output with no query for it is not a PR
        assert!(seen("gh pr merge --squash; git log --oneline | wc -l", "5\n", "/w").is_empty());
    }

    #[test]
    fn a_command_that_names_its_target_is_confirmed_only_by_that_number() {
        let out = "https://github.com/o/r/pull/12\nhttps://github.com/o/r/pull/40\n";
        let s = one("gh pr edit 12 --add-label x", out);
        assert_eq!((s.number, s.here), (12, false));
        assert!(seen("gh pr edit 13 --add-label x", out, "/w").is_empty(), "13 is not in the output");
        // a number inside a quoted value is not the target
        let s = one("gh pr edit --body 'fixes 12' --title t", "https://github.com/o/r/pull/40\n");
        assert_eq!(s.number, 40);
        assert_eq!(one("gh pr edit --milestone 12", "https://github.com/o/r/pull/40").number, 40);
    }

    #[test]
    fn ready_and_merge_print_no_url_but_name_the_number() {
        let s = one("gh pr ready 12", "✓ Pull request o/r#12 is marked as \"ready for review\"\n");
        assert_eq!((s.number, s.state, s.url, s.here), (12, Some(State::Ready), None, false));
        let s = one("gh pr ready", "✓ Pull request #12 is marked as \"ready for review\"");
        assert_eq!((s.number, s.here), (12, true));
        assert_eq!(one("gh pr ready 12 --undo", "✓ Pull request o/r#12 is converted to \"draft\"").state, Some(State::Draft));
        let s = one("gh pr merge 12 --squash --delete-branch", "✓ Squashed and merged pull request o/r#12 (title)\n");
        assert_eq!((s.number, s.state), (12, Some(State::Merged)));
        let s = one("gh pr merge 12 --auto --squash", "✓ Pull request o/r#12 will be automatically merged via squash when all requirements are met\n");
        assert_eq!(s.state, None, "queued is not merged");
        let s = one("glab mr update 7 --draft", "- Updating merge request !7\n!7 Draft: t\nhttps://gitlab.com/g/p/-/merge_requests/7\n");
        assert_eq!((s.provider, s.number, s.state), (Provider::GitLab, 7, Some(State::Draft)));
        assert_eq!(one("glab mr note 7 -m hi", "https://gitlab.com/g/p/-/merge_requests/7#note_1\n").number, 7);
        assert_eq!(one("glab mr merge 7", "✓ Merged merge request !7\n").state, Some(State::Merged));
    }

    #[test]
    fn the_number_on_its_own_line_counts_when_the_command_asked_for_it() {
        let s = one("git push && gh pr create --fill >/dev/null && gh pr view --json number -q .number", "88\n");
        assert_eq!((s.provider, s.number), (Provider::GitHub, 88));
        let s = one("glab mr create --fill -y >/dev/null && glab mr view -F json | jq .iid", "12\n");
        assert_eq!((s.provider, s.number), (Provider::GitLab, 12));
    }

    #[test]
    fn a_pr_of_the_other_tool_is_not_the_commands() {
        assert!(seen("glab mr create --fill", "https://github.com/o/r/pull/3\n", "/w").is_empty());
        assert!(seen("gh pr create --fill", "https://gitlab.com/g/p/-/merge_requests/3\n", "/w").is_empty());
    }

    #[test]
    fn where_it_ran_follows_the_cd_in_front_of_it() {
        let out = "https://github.com/o/r/pull/1";
        let dir = |c: &str| seen(c, out, "/work/main")[0].dir.clone();
        assert_eq!(dir("gh pr create --fill"), Some("/work/main".into()));
        assert_eq!(dir("cd ../wt-x && gh pr create --fill"), Some("/work/main/../wt-x".into()));
        assert_eq!(dir("cd /abs/wt && git push && gh pr create --fill"), Some("/abs/wt".into()));
        assert_eq!(dir("cd \"/abs/with space\" && gh pr create --fill"), Some("/abs/with space".into()));
        assert_eq!(dir("cd $WT && gh pr create --fill"), None, "a variable cannot be followed");
        assert_eq!(dir("cd ~/x && gh pr create --fill"), None);
    }

    #[test]
    fn head_and_here_come_from_the_command() {
        let s = one("gh pr create --head feat-x --fill", "https://github.com/o/r/pull/1");
        assert_eq!((s.head.as_deref(), s.here), (Some("feat-x"), true));
        let s = one("glab mr create --source-branch=feat-y --fill", "https://gitlab.com/g/p/-/merge_requests/1");
        assert_eq!(s.head.as_deref(), Some("feat-y"));
        assert!(!one("gh pr merge 1", "Merged pull request #1").here);
    }

    #[test]
    fn create_then_ready_in_one_chain_is_one_pr_with_the_last_state() {
        let s = one("gh pr create --draft --fill && gh pr ready", "https://github.com/o/r/pull/3\n✓ Pull request o/r#3 is marked as \"ready for review\"\n");
        assert_eq!((s.number, s.state), (3, Some(State::Ready)));
        assert_eq!(s.url.as_deref(), Some("https://github.com/o/r/pull/3"));
    }

    #[test]
    fn the_hook_payload_gives_input_output_and_cwd_and_never_the_input_as_output() {
        let p = json!({"cwd": "/w", "tool_name": "Bash", "tool_input": {"command": "gh pr create --fill"},
                       "tool_response": {"stdout": "https://github.com/o/r/pull/2\n", "stderr": "", "command": "echo https://github.com/o/r/pull/77"}});
        let (i, o, c) = io_of(&p);
        assert_eq!((i.as_str(), c.as_str()), ("gh pr create --fill", "/w"));
        assert!(o.contains("pull/2") && !o.contains("pull/77"), "{o}");
        // a REPL script, and a response that is a string or content blocks
        let p = json!({"tool_name": "REPL", "tool_input": {"code": "await $\u{60}gh pr create\u{60}"}, "tool_response": [{"type": "text", "text": "https://github.com/o/r/pull/8"}]});
        let (i, o, _) = io_of(&p);
        assert_eq!(seen(&i, &o, "/w")[0].number, 8);
        assert_eq!(io_of(&json!({"tool_name": "Bash", "tool_input": {"command": "x"}, "tool_response": "plain"})).1, "plain");
        let p = json!({"tool_name": "Write", "tool_input": {"command": "gh pr create", "content": "gh pr create"}, "tool_response": "x"});
        assert_eq!(io_of(&p).0, "", "a tool that runs no command");
    }

    #[test]
    fn the_line_of_a_result_names_number_url_and_state() {
        let gh = entry(&one("gh pr create --draft", "https://github.com/o/r/pull/41"));
        let gl = entry(&one("glab mr create", "https://gitlab.com/g/p/-/merge_requests/7"));
        assert_eq!(line(&gh, true), "PR #41 https://github.com/o/r/pull/41 (draft)");
        assert_eq!(line(&gl, true), "MR !7 https://gitlab.com/g/p/-/merge_requests/7 (ready)");
        assert_eq!(line(&gh, false), "PR #41 (draft)");
        let mut list = vec![gh.clone()];
        merge_entry(&mut list, &entry(&one("gh pr ready 41", "✓ Pull request o/r#41 is marked as \"ready for review\"")));
        assert_eq!(list.len(), 1, "the same PR once");
        assert_eq!((list[0]["state"].as_str(), list[0]["url"].as_str()), (Some("ready"), Some("https://github.com/o/r/pull/41")), "newer state, kept url");
        assert_eq!(result_prefix(&[gh, gl], 300).unwrap(), "PR #41 https://github.com/o/r/pull/41 (draft) | MR !7 https://gitlab.com/g/p/-/merge_requests/7 (ready)");
        assert_eq!(result_prefix(&[], 300), None);
    }
}
