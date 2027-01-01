//! Worker rules: the user's `workers.toml` (next to `commands.toml`) lets the user decide which account, model, args and agent a
//! worker starts with, by the task `type` the master labels and by when and where it starts. First matching rule wins. The master
//! only labels the type; a rule's account counts as the user's consent for that account.
//!
//! ```toml
//! [types]
//! release = "Shipping a version"
//!
//! [[rule]]
//! when = { type = "release", days = "mon-fri", hours = ["08:00-11:00", "13:00-17:00"], skip_dates = ["2027-01-01"], folder = "~/work/app" }
//! use = { account = "work", model = "opus", args = ["--effort", "high"], agent = "claude" }
//! ```
//!
//! A small TOML subset reader (no TOML crate in the workspace): tables `[types]` and `[[rule]]`, strings, arrays of strings and
//! single-line (or multi-line) inline tables. A bad file is a clear error, never silently ignored.
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "workers.toml";

/// `$MASTER_AGENT_CONFIG`'s folder, else `$XDG_CONFIG_HOME/master-agent/`, else `~/.config/master-agent/`, with `workers.toml`.
pub fn rules_path(get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    let set = |k: &str| get(k).filter(|v| !v.is_empty());
    if let Some(p) = set("MASTER_AGENT_CONFIG") {
        let p = PathBuf::from(p);
        return match p.parent().filter(|d| !d.as_os_str().is_empty()) {
            Some(dir) => dir.join(FILE_NAME),
            None => PathBuf::from(FILE_NAME),
        };
    }
    let base = set("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"));
    base.join("master-agent").join(FILE_NAME)
}

/// The local clock as a rule sees it (Monday = 0 .. Sunday = 6, minute of the day 0..1439).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalNow {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub weekday: u8,
    pub minute: u16,
}

impl LocalNow {
    pub fn now() -> LocalNow {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        LocalNow::from_unix(secs)
    }

    pub fn from_unix(secs: i64) -> LocalNow {
        unsafe {
            let t = secs as libc::time_t;
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&t, &mut tm);
            LocalNow {
                year: tm.tm_year + 1900,
                month: (tm.tm_mon + 1) as u32,
                day: tm.tm_mday as u32,
                weekday: ((tm.tm_wday as u8 + 6) % 7) as u8,
                minute: (tm.tm_hour as u16) * 60 + tm.tm_min as u16,
            }
        }
    }

    pub fn date(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct When {
    pub type_: Option<String>,
    pub days: Option<u8>,
    pub days_raw: Option<String>,
    pub hours: Option<Vec<(u16, u16)>>,
    pub hours_raw: Option<String>,
    pub skip_dates: Vec<String>,
    pub folder: Option<String>,
}

impl Default for When {
    fn default() -> Self {
        When { type_: None, days: None, days_raw: None, hours: None, hours_raw: None, skip_dates: vec![], folder: None }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Use {
    pub account: Option<String>,
    pub model: Option<String>,
    pub args: Option<Vec<String>>,
    pub agent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    /// 1-based, the order in the file (also its identity in the reply and the window)
    pub index: usize,
    pub line: usize,
    pub when: When,
    pub use_: Use,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rules {
    pub types: Vec<(String, String)>,
    pub rules: Vec<Rule>,
}

impl Rules {
    pub fn uses_types(&self) -> bool {
        self.rules.iter().any(|r| r.when.type_.is_some())
    }

    pub fn type_list(&self) -> String {
        if self.types.is_empty() {
            return "(none defined in [types])".into();
        }
        self.types.iter().map(|(n, d)| format!("{n}: {d}")).collect::<Vec<_>>().join("; ")
    }

    /// `type` as worker_start gave it: required when any rule uses types; any given name must be one of [types].
    pub fn check_type(&self, type_arg: Option<&str>) -> Result<Option<String>, String> {
        let given = type_arg.map(str::trim).filter(|s| !s.is_empty());
        if self.uses_types() && given.is_none() {
            return Err(format!("type is required: workers.toml has rules by type, so label the task with one of: {}", self.type_list()));
        }
        if let Some(t) = given {
            if !self.types.iter().any(|(n, _)| n == t) {
                return Err(format!("type `{t}` is not in workers.toml [types]: {}", self.type_list()));
            }
        }
        Ok(given.map(String::from))
    }

    pub fn first_match(&self, type_: Option<&str>, cwd: &str, home: &str, now: LocalNow) -> Option<&Rule> {
        self.rules.iter().find(|r| r.matches(type_, cwd, home, now))
    }
}

impl Rule {
    pub fn matches(&self, type_: Option<&str>, cwd: &str, home: &str, now: LocalNow) -> bool {
        if let Some(t) = &self.when.type_ {
            if type_ != Some(t.as_str()) {
                return false;
            }
        }
        if let Some(days) = self.when.days {
            if days & (1 << now.weekday) == 0 {
                return false;
            }
        }
        if let Some(hours) = &self.when.hours {
            if !hours.iter().any(|&(s, e)| in_window(s, e, now.minute)) {
                return false;
            }
        }
        if !self.when.skip_dates.is_empty() && self.when.skip_dates.iter().any(|d| *d == now.date()) {
            return false;
        }
        if let Some(f) = &self.when.folder {
            if !folder_matches(f, cwd, home) {
                return false;
            }
        }
        true
    }

    pub fn label(&self) -> String {
        format!("#{}", self.index)
    }

    /// One line for the reply and the window: what the rule matches and what it uses.
    pub fn summary(&self) -> String {
        let mut w: Vec<String> = vec![];
        if let Some(t) = &self.when.type_ {
            w.push(format!("type={t}"));
        }
        if let Some(d) = &self.when.days_raw {
            w.push(format!("days={d}"));
        }
        if let Some(h) = &self.when.hours_raw {
            w.push(format!("hours={h}"));
        }
        if !self.when.skip_dates.is_empty() {
            w.push(format!("skip_dates={}", self.when.skip_dates.join(",")));
        }
        if let Some(f) = &self.when.folder {
            w.push(format!("folder={f}"));
        }
        let mut u: Vec<String> = vec![];
        if let Some(a) = &self.use_.account {
            u.push(format!("account={a}"));
        }
        if let Some(m) = &self.use_.model {
            u.push(format!("model={m}"));
        }
        if let Some(a) = &self.use_.args {
            u.push(format!("args={}", a.iter().map(|x| x.replace(['\t', '\n', '\r'], " ")).collect::<Vec<_>>().join(" ")));
        }
        if let Some(a) = &self.use_.agent {
            u.push(format!("agent={a}"));
        }
        format!(
            "when {} -> use {}",
            if w.is_empty() { "always".into() } else { w.join(", ") },
            if u.is_empty() { "(nothing set)".into() } else { u.join(", ") }
        )
        .replace(['\t', '\n', '\r'], " ")
    }
}

/// Is `minute` inside `start-end`? `start > end` wraps across midnight; end is exclusive.
pub fn in_window(start: u16, end: u16, minute: u16) -> bool {
    if start < end {
        minute >= start && minute < end
    } else {
        minute >= start || minute < end
    }
}

fn expand_home(folder: &str, home: &str) -> String {
    if folder == "~" {
        return home.to_string();
    }
    match folder.strip_prefix("~/") {
        Some(rest) if !home.is_empty() => Path::new(home).join(rest).display().to_string(),
        _ => folder.to_string(),
    }
}

/// `cwd` is the folder or inside `folder` (path components, so `/a/bc` is not in `/a/b`).
pub fn folder_matches(folder: &str, cwd: &str, home: &str) -> bool {
    let f = expand_home(folder, home);
    let (cc, cf) = (std::fs::canonicalize(cwd).ok(), std::fs::canonicalize(&f).ok());
    match (cc, cf) {
        (Some(c), Some(cf)) => c.starts_with(cf),
        (Some(c), None) => c.starts_with(Path::new(&f)),
        (None, Some(cf)) => Path::new(cwd).starts_with(cf),
        (None, None) => Path::new(cwd).starts_with(Path::new(&f)),
    }
}

fn day_index(s: &str) -> Option<u8> {
    match s.trim().to_ascii_lowercase().as_str() {
        "mon" | "monday" => Some(0),
        "tue" | "tues" | "tuesday" => Some(1),
        "wed" | "wednesday" => Some(2),
        "thu" | "thur" | "thurs" | "thursday" => Some(3),
        "fri" | "friday" => Some(4),
        "sat" | "saturday" => Some(5),
        "sun" | "sunday" => Some(6),
        _ => None,
    }
}

fn parse_days(s: &str) -> Result<u8, String> {
    let mut mask = 0u8;
    for part in s.split(',') {
        let p = part.trim();
        if p.is_empty() {
            return Err(format!("days `{s}`: empty entry"));
        }
        if let Some((a, b)) = p.split_once('-') {
            let a = day_index(a).ok_or_else(|| format!("days `{s}`: `{a}` is not a day (mon, tue, wed, thu, fri, sat, sun)"))?;
            let b = day_index(b).ok_or_else(|| format!("days `{s}`: `{b}` is not a day (mon, tue, wed, thu, fri, sat, sun)"))?;
            if a > b {
                return Err(format!("days `{s}`: range {a}-{b} goes backwards (write e.g. mon-fri)"));
            }
            for d in a..=b {
                mask |= 1 << d;
            }
        } else {
            let d = day_index(p).ok_or_else(|| format!("days `{s}`: `{p}` is not a day (mon, tue, wed, thu, fri, sat, sun)"))?;
            mask |= 1 << d;
        }
    }
    if mask == 0 {
        return Err(format!("days `{s}`: no day given"));
    }
    Ok(mask)
}

fn parse_hm(s: &str) -> Result<u16, String> {
    let s = s.trim();
    let Some((h, m)) = s.split_once(':') else {
        return Err(format!("`{s}` is not HH:MM"));
    };
    if h.is_empty() || h.len() > 2 || !h.chars().all(|c| c.is_ascii_digit()) || m.len() != 2 || !m.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("`{s}` is not HH:MM"));
    }
    let (h, m): (u16, u16) = (h.parse().unwrap_or(99), m.parse().unwrap_or(99));
    if m > 59 || h > 24 || (h == 24 && m != 0) {
        return Err(format!("`{s}` is not a time of day (00:00-24:00)"));
    }
    Ok(h * 60 + m)
}

fn parse_hours_window(s: &str) -> Result<(u16, u16), String> {
    let Some((a, b)) = s.split_once('-') else {
        return Err(format!("hours `{s}`: write HH:MM-HH:MM"));
    };
    let (start, end) = (parse_hm(a).map_err(|e| format!("hours `{s}`: {e}"))?, parse_hm(b).map_err(|e| format!("hours `{s}`: {e}"))?);
    if start == 1440 {
        return Err(format!("hours `{s}`: start cannot be 24:00"));
    }
    if start == end {
        return Err(format!("hours `{s}`: empty window (start and end are the same)"));
    }
    Ok((start, end))
}

fn valid_date(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 3 || parts[0].len() != 4 || parts[1].len() != 2 || parts[2].len() != 2 {
        return false;
    }
    if !parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit())) {
        return false;
    }
    let (y, m, d): (i32, u32, u32) = match (parts[0].parse(), parts[1].parse(), parts[2].parse()) {
        (Ok(y), Ok(m), Ok(d)) => (y, m, d),
        _ => return false,
    };
    if m == 0 || m > 12 || d == 0 {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    d <= days
}

// -- a small TOML subset ------------------------------------------------------------------------------------------------
#[derive(Clone, Debug, PartialEq)]
enum Val {
    Str(String),
    Arr(Vec<Val>),
    Tab(Vec<(String, Val)>),
    Other(String),
}

fn describe(v: &Val) -> &'static str {
    match v {
        Val::Str(_) => "a string",
        Val::Arr(_) => "an array",
        Val::Tab(_) => "a table",
        Val::Other(_) => "a value",
    }
}

/// Logical statements: comments removed, newlines inside arrays / inline tables kept. Err: unterminated string or bracket.
fn statements(text: &str) -> Result<Vec<(usize, String)>, String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut start_line = 1usize;
    let mut line = 1usize;
    let mut quote: Option<char> = None;
    let mut escape = false;
    let mut depth = 0i32;
    let mut it = text.chars().peekable();
    // track whether `cur` holds anything that belongs to the statement (a comment alone is not one)
    while let Some(c) = it.next() {
        if let Some(q) = quote {
            cur.push(c);
            if q == '"' && escape {
                escape = false;
            } else if q == '"' && c == '\\' {
                escape = true;
            } else if c == q {
                quote = None;
            }
            if c == '\n' {
                line += 1;
            }
            continue;
        }
        match c {
            '#' => {
                while let Some(&n) = it.peek() {
                    if n == '\n' {
                        break;
                    }
                    it.next();
                }
                if depth > 0 {
                    cur.push(' ');
                }
            }
            '"' | '\'' => {
                if cur.trim().is_empty() {
                    start_line = line;
                }
                quote = Some(c);
                cur.push(c);
            }
            '[' | '{' => {
                if cur.trim().is_empty() {
                    start_line = line;
                }
                depth += 1;
                cur.push(c);
            }
            ']' | '}' => {
                if cur.trim().is_empty() {
                    start_line = line;
                }
                depth -= 1;
                cur.push(c);
            }
            '\n' => {
                if depth <= 0 {
                    if !cur.trim().is_empty() {
                        out.push((start_line, cur.trim().to_string()));
                    }
                    cur.clear();
                    depth = 0;
                } else {
                    cur.push('\n');
                }
                line += 1;
            }
            c => {
                if cur.trim().is_empty() && !c.is_whitespace() {
                    start_line = line;
                }
                cur.push(c);
            }
        }
    }
    if quote.is_some() {
        return Err(format!("line {start_line}: unterminated string"));
    }
    if depth != 0 {
        return Err(format!("line {start_line}: unclosed array or table"));
    }
    if !cur.trim().is_empty() {
        out.push((start_line, cur.trim().to_string()));
    }
    Ok(out)
}

struct P<'a> {
    s: &'a str,
    i: usize,
    line: usize,
}

impl<'a> P<'a> {
    fn new(s: &'a str, line: usize) -> P<'a> {
        P { s, i: 0, line }
    }
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += c.len_utf8();
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }
    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ') | Some('\t') | Some('\r') | Some('\n')) {
            self.bump();
        }
    }
    fn err(&self, what: impl AsRef<str>) -> String {
        format!("line {}: {}", self.line, what.as_ref())
    }
    fn rest(&self) -> &str {
        &self.s[self.i..]
    }
    fn at_end(&mut self) -> bool {
        self.skip_ws();
        self.i >= self.s.len()
    }
    fn expect(&mut self, c: char) -> Result<(), String> {
        self.skip_ws();
        match self.bump() {
            Some(x) if x == c => Ok(()),
            Some(x) => Err(self.err(format!("expected `{c}`, found `{x}`"))),
            None => Err(self.err(format!("expected `{c}`"))),
        }
    }
    fn parse_key(&mut self) -> Result<String, String> {
        self.skip_ws();
        match self.peek() {
            Some('"') | Some('\'') => self.parse_string(),
            _ => {
                let start = self.i;
                while let Some(c) = self.peek() {
                    if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                        self.bump();
                    } else {
                        break;
                    }
                }
                if start == self.i {
                    return Err(self.err("expected a key"));
                }
                Ok(self.s[start..self.i].to_string())
            }
        }
    }
    fn parse_string(&mut self) -> Result<String, String> {
        let start_line = self.line;
        self.skip_ws();
        let q = self.bump().ok_or_else(|| self.err("expected a string"))?;
        if q == '\'' {
            let mut out = String::new();
            loop {
                match self.bump() {
                    Some('\'') => return Ok(out),
                    Some('\n') | None => return Err(format!("line {start_line}: unterminated string")),
                    Some(c) => out.push(c),
                }
            }
        }
        if q != '"' {
            return Err(self.err("expected a string"));
        }
        let mut out = String::new();
        loop {
            match self.bump() {
                Some('"') => return Ok(out),
                Some('\\') => match self.bump() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('u') => {
                        let h: String = (0..4).filter_map(|_| self.bump()).collect();
                        let ch = u32::from_str_radix(&h, 16).ok().and_then(char::from_u32).ok_or_else(|| self.err("bad \\u escape"))?;
                        out.push(ch);
                    }
                    _ => return Err(self.err("bad escape in string")),
                },
                Some('\n') | None => return Err(format!("line {start_line}: unterminated string")),
                Some(c) => out.push(c),
            }
        }
    }
    fn parse_value(&mut self) -> Result<Val, String> {
        self.skip_ws();
        match self.peek() {
            Some('"') | Some('\'') => Ok(Val::Str(self.parse_string()?)),
            Some('[') => {
                self.bump();
                let mut out = vec![];
                loop {
                    self.skip_ws();
                    if self.peek() == Some(']') {
                        self.bump();
                        break;
                    }
                    out.push(self.parse_value()?);
                    self.skip_ws();
                    match self.peek() {
                        Some(',') => {
                            self.bump();
                        }
                        Some(']') => {
                            self.bump();
                            break;
                        }
                        Some(c) => return Err(self.err(format!("expected `,` or `]`, found `{c}`"))),
                        None => return Err(self.err("unclosed array")),
                    }
                }
                Ok(Val::Arr(out))
            }
            Some('{') => {
                self.bump();
                let mut out: Vec<(String, Val)> = vec![];
                loop {
                    self.skip_ws();
                    if self.peek() == Some('}') {
                        self.bump();
                        break;
                    }
                    let key = self.parse_key()?;
                    self.expect('=')?;
                    let val = self.parse_value()?;
                    if out.iter().any(|(k, _)| *k == key) {
                        return Err(self.err(format!("duplicate key `{key}`")));
                    }
                    out.push((key, val));
                    self.skip_ws();
                    match self.peek() {
                        Some(',') => {
                            self.bump();
                        }
                        Some('}') => {
                            self.bump();
                            break;
                        }
                        Some(c) => return Err(self.err(format!("expected `,` or `}}`, found `{c}`"))),
                        None => return Err(self.err("unclosed table")),
                    }
                }
                Ok(Val::Tab(out))
            }
            Some(_) => {
                let start = self.i;
                while let Some(c) = self.peek() {
                    if c.is_whitespace() || matches!(c, ',' | ']' | '}' | '#') {
                        break;
                    }
                    self.bump();
                }
                Ok(Val::Other(self.s[start..self.i].to_string()))
            }
            None => Err(self.err("expected a value")),
        }
    }
}

struct RuleDraft {
    line: usize,
    when: Option<(usize, Vec<(String, Val)>)>,
    use_: Option<(usize, Vec<(String, Val)>)>,
}

fn expect_str(v: Val, what: &str) -> Result<String, String> {
    match v {
        Val::Str(s) => Ok(s),
        other => Err(format!("{what} must be a string, found {}", describe(&other))),
    }
}

fn expect_str_array(v: Val, what: &str) -> Result<Vec<String>, String> {
    match v {
        Val::Arr(items) => items
            .into_iter()
            .map(|x| match x {
                Val::Str(s) => Ok(s),
                other => Err(format!("{what} must be an array of strings, found {}", describe(&other))),
            })
            .collect(),
        other => Err(format!("{what} must be an array of strings, found {}", describe(&other))),
    }
}

/// Parse `workers.toml`. Err says the line or rule and what is wrong.
pub fn parse(text: &str) -> Result<Rules, String> {
    let mut types: Vec<(String, String)> = vec![];
    let mut drafts: Vec<RuleDraft> = vec![];
    enum Cur {
        None,
        Types,
        Rule,
    }
    let mut cur = Cur::None;
    for (line, stmt) in statements(text)? {
        let stmt = stmt.trim();
        if stmt.starts_with('[') {
            if stmt == "[types]" {
                cur = Cur::Types;
                continue;
            }
            if stmt == "[[rule]]" {
                drafts.push(RuleDraft { line, when: None, use_: None });
                cur = Cur::Rule;
                continue;
            }
            return Err(format!("line {line}: unknown table `{stmt}` (only [types] and [[rule]] are known)"));
        }
        let mut p = P::new(stmt, line);
        let key = p.parse_key()?;
        p.expect('=')?;
        let val = p.parse_value()?;
        if !p.at_end() {
            return Err(p.err(format!("unexpected text after the value: `{}`", p.rest().trim())));
        }
        match &mut cur {
            Cur::None => return Err(format!("line {line}: `{key}` is outside a table (start with [types] or [[rule]])")),
            Cur::Types => {
                let desc = expect_str(val, &format!("line {line}: description of type `{key}`"))?;
                if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                    return Err(format!("line {line}: type name `{key}` may only use letters, digits, _ and -"));
                }
                if desc.trim().is_empty() {
                    return Err(format!("line {line}: type `{key}` needs a description"));
                }
                if types.iter().any(|(n, _)| n.eq_ignore_ascii_case(&key)) {
                    return Err(format!("line {line}: duplicate type `{key}`"));
                }
                types.push((key, desc));
            }
            Cur::Rule => {
                let Some(d) = drafts.last_mut() else { return Err(format!("line {line}: `{key}` is outside a rule")) };
                let slot = match key.as_str() {
                    "when" => &mut d.when,
                    "use" => &mut d.use_,
                    other => return Err(format!("line {line}: unknown key `{other}` in [[rule]] (only `when` and `use`)")),
                };
                if slot.is_some() {
                    return Err(format!("line {line}: duplicate `{key}` in the rule at line {}", d.line));
                }
                let items = match val {
                    Val::Tab(items) => items,
                    other => return Err(format!("line {line}: `{key}` must be a table like {{ ... }}, found {}", describe(&other))),
                };
                *slot = Some((line, items));
            }
        }
    }
    let mut rules = vec![];
    for (i, d) in drafts.into_iter().enumerate() {
        let index = i + 1;
        let Some((uline, use_items)) = d.use_ else {
            return Err(format!("rule {index} (line {}): needs a `use` table like {{ account = \"work\", model = \"opus\" }}", d.line));
        };
        let mut use_ = Use::default();
        for (k, v) in use_items {
            let what = format!("rule {index} (line {uline}): use.{k}");
            match k.as_str() {
                "account" => {
                    let s = expect_str(v, &what)?;
                    if s.trim().is_empty() {
                        return Err(format!("rule {index} (line {uline}): use.account cannot be empty"));
                    }
                    use_.account = Some(s.trim().to_string());
                }
                "model" => {
                    let s = expect_str(v, &what)?;
                    if s.trim().is_empty() {
                        return Err(format!("rule {index} (line {uline}): use.model cannot be empty"));
                    }
                    use_.model = Some(s.trim().to_string());
                }
                "args" => use_.args = Some(expect_str_array(v, &what)?),
                "agent" => {
                    let s = expect_str(v, &what)?;
                    if s != "claude" && s != "codex" {
                        return Err(format!("rule {index} (line {uline}): use.agent must be `claude` or `codex`, not `{s}`"));
                    }
                    use_.agent = Some(s);
                }
                other => return Err(format!("rule {index} (line {uline}): unknown key `{other}` in use (allowed: account, model, args, agent)")),
            }
        }
        let mut when = When::default();
        if let Some((wline, when_items)) = d.when {
            for (k, v) in when_items {
                let what = format!("rule {index} (line {wline}): when.{k}");
                match k.as_str() {
                    "type" => {
                        let s = expect_str(v, &what)?;
                        if !types.iter().any(|(n, _)| *n == s) {
                            return Err(format!("rule {index} (line {wline}): when.type `{s}` is not defined in [types]"));
                        }
                        when.type_ = Some(s);
                    }
                    "days" => {
                        let s = expect_str(v, &what)?;
                        let mask = parse_days(&s).map_err(|e| format!("rule {index} (line {wline}): {e}"))?;
                        when.days = Some(mask);
                        when.days_raw = Some(s.trim().to_string());
                    }
                    "hours" => {
                        let items = expect_str_array(v, &what)?;
                        if items.is_empty() {
                            return Err(format!("rule {index} (line {wline}): when.hours is empty (remove it to match all day)"));
                        }
                        let mut wins = vec![];
                        for s in &items {
                            wins.push(parse_hours_window(s).map_err(|e| format!("rule {index} (line {wline}): {e}"))?);
                        }
                        when.hours_raw = Some(items.join(","));
                        when.hours = Some(wins);
                    }
                    "skip_dates" => {
                        let items = expect_str_array(v, &what)?;
                        for s in &items {
                            if !valid_date(s) {
                                return Err(format!("rule {index} (line {wline}): skip_dates `{s}` is not a date YYYY-MM-DD"));
                            }
                        }
                        when.skip_dates = items;
                    }
                    "folder" => {
                        let s = expect_str(v, &what)?;
                        if !(s.starts_with('/') || s == "~" || s.starts_with("~/")) {
                            return Err(format!("rule {index} (line {wline}): when.folder `{s}` must be an absolute path or start with ~/"));
                        }
                        when.folder = Some(s);
                    }
                    other => return Err(format!("rule {index} (line {wline}): unknown key `{other}` in when (allowed: type, days, hours, skip_dates, folder)")),
                }
            }
        }
        rules.push(Rule { index, line: d.line, when, use_ });
    }
    Ok(Rules { types, rules })
}

/// Read `path`; None when there is no such file (behaviour as today). A file that cannot be read or is invalid is an error.
pub fn load(path: &Path) -> Result<Option<Rules>, String> {
    match std::fs::read(path) {
        Ok(bytes) => parse(&String::from_utf8_lossy(&bytes)).map(Some).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Validate `text` and write it to `path` (mode 0600, atomically). Err leaves the old file as it was.
pub fn save(path: &Path, text: &str) -> Result<(), String> {
    parse(text)?;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let body = if text.ends_with('\n') { text.to_string() } else { format!("{text}\n") };
    let mut tmp_name = path.as_os_str().to_os_string();
    tmp_name.push(format!(".tmp{}", std::process::id()));
    let tmp = PathBuf::from(tmp_name);
    let write = || -> std::io::Result<()> {
        std::fs::write(&tmp, body.as_bytes())?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&tmp, path)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot write {}: {e}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_is_next_to_commands_toml_override_then_xdg_then_home() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|(a, _)| *a == k).map(|(_, v)| v.to_string());
        assert_eq!(rules_path(&env(&[("MASTER_AGENT_CONFIG", "/x/c.toml"), ("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/h")])), PathBuf::from("/x/workers.toml"));
        assert_eq!(rules_path(&env(&[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/h")])), PathBuf::from("/xdg/master-agent/workers.toml"));
        assert_eq!(rules_path(&env(&[("XDG_CONFIG_HOME", ""), ("HOME", "/h")])), PathBuf::from("/h/.config/master-agent/workers.toml"));
        assert!(!rules_path(&env(&[("HOME", "/h")])).to_string_lossy().contains(".claude"));
    }

    #[test]
    fn parses_types_and_rules_and_first_match_wins() {
        let text = r#"
# the user's worker rules
[types]
release = "Shipping a version: build, tag, notes"
code = "Writing or fixing code"

[[rule]]
when = { type = "release" }
use = { account = "work", model = "opus", args = ["--effort", "high"] }

[[rule]]
when = { days = "mon-fri", hours = ["08:00-11:00", "13:00-17:00"], folder = "/a/b" }
use = { model = "sonnet" }

[[rule]]
use = { agent = "claude" }
"#;
        let rules = parse(text).unwrap();
        assert_eq!(rules.types.len(), 2);
        assert_eq!(rules.types[0].0, "release");
        assert!(rules.uses_types());
        assert_eq!(rules.rules.len(), 3);
        assert_eq!(rules.rules[0].index, 1);
        assert_eq!(rules.rules[0].use_.account.as_deref(), Some("work"));
        assert_eq!(rules.rules[0].use_.args.as_ref().unwrap(), &["--effort".to_string(), "high".to_string()]);
        assert!(rules.rules[0].summary().contains("type=release") && rules.rules[0].summary().contains("model=opus"));

        let now = LocalNow { year: 2027, month: 1, day: 4, weekday: 0, minute: 9 * 60 }; // Monday 09:00
        assert_eq!(rules.first_match(Some("release"), "/a/b/c", "/h", now).unwrap().index, 1);
        assert_eq!(rules.first_match(Some("code"), "/a/b/c", "/h", now).unwrap().index, 2);
        assert_eq!(rules.first_match(Some("code"), "/other", "/h", now).unwrap().index, 3);
        assert_eq!(rules.first_match(Some("code"), "/a/b", "/h", LocalNow { weekday: 5, ..now }).unwrap().index, 3);
        assert_eq!(rules.first_match(Some("code"), "/a/b", "/h", LocalNow { minute: 11 * 60, ..now }).unwrap().index, 3, "11:00 is after the window");

        assert!(rules.check_type(Some("release")).unwrap().as_deref() == Some("release"));
        let e = rules.check_type(None).unwrap_err();
        assert!(e.contains("type is required") && e.contains("release: Shipping a version") && e.contains("code: Writing"), "{e}");
        let e = rules.check_type(Some("meeting")).unwrap_err();
        assert!(e.contains("meeting") && e.contains("release: Shipping a version"), "{e}");
    }

    #[test]
    fn a_rule_with_no_when_always_matches_and_types_are_optional_without_type_rules() {
        let rules = parse("[[rule]]\nuse = { model = \"sonnet\" }\n").unwrap();
        assert!(!rules.uses_types());
        assert!(rules.check_type(None).unwrap().is_none());
        assert!(rules.check_type(Some("anything")).unwrap_err().contains("none defined"));
        let now = LocalNow { year: 2027, month: 1, day: 4, weekday: 0, minute: 0 };
        assert_eq!(rules.first_match(None, "/x", "/h", now).unwrap().index, 1);
    }

    #[test]
    fn time_windows_match_and_wrap_across_midnight() {
        assert!(in_window(8 * 60, 11 * 60, 8 * 60), "start is included");
        assert!(in_window(8 * 60, 11 * 60, 10 * 60 + 59));
        assert!(!in_window(8 * 60, 11 * 60, 11 * 60), "end is excluded");
        assert!(!in_window(8 * 60, 11 * 60, 7 * 60 + 59));
        assert!(in_window(22 * 60, 6 * 60, 23 * 60 + 30));
        assert!(in_window(22 * 60, 6 * 60, 0));
        assert!(in_window(22 * 60, 6 * 60, 5 * 60 + 59));
        assert!(!in_window(22 * 60, 6 * 60, 6 * 60));
        assert!(!in_window(22 * 60, 6 * 60, 21 * 60 + 59));
        let rules = parse("[[rule]]\nwhen = { hours = [\"22:00-06:00\"] }\nuse = { model = \"m\" }\n").unwrap();
        assert!(rules.rules[0].matches(None, "/x", "/h", LocalNow { year: 2027, month: 1, day: 1, weekday: 4, minute: 23 * 60 + 59 }));
        assert!(rules.rules[0].matches(None, "/x", "/h", LocalNow { year: 2027, month: 1, day: 2, weekday: 5, minute: 30 }));
        assert!(!rules.rules[0].matches(None, "/x", "/h", LocalNow { year: 2027, month: 1, day: 2, weekday: 5, minute: 6 * 60 }));
    }

    #[test]
    fn days_skip_dates_and_folder() {
        let rules = parse(
            "[[rule]]\nwhen = { days = \"mon-fri\", skip_dates = [\"2027-01-01\"], folder = \"/repo\" }\nuse = { model = \"m\" }\n",
        )
        .unwrap();
        let r = &rules.rules[0];
        let base = LocalNow { year: 2027, month: 1, day: 4, weekday: 0, minute: 600 }; // Monday
        assert!(r.matches(None, "/repo", "/h", base));
        assert!(r.matches(None, "/repo/sub", "/h", base), "a folder below matches too");
        assert!(!r.matches(None, "/repo-other", "/h", base), "component boundary, not a string prefix");
        assert!(!r.matches(None, "/elsewhere", "/h", base));
        assert!(!r.matches(None, "/repo", "/h", LocalNow { weekday: 5, ..base }), "saturday");
        assert!(!r.matches(None, "/repo", "/h", LocalNow { year: 2027, month: 1, day: 1, weekday: 4, ..base }), "skipped date");
        assert!(parse("[[rule]]\nwhen = { days = \"sat,sun\" }\nuse = {}\n").unwrap().rules[0].when.days == Some((1 << 5) | (1 << 6)));
        assert!(folder_matches("~/repo", "/h/repo/x", "/h"));
    }

    #[test]
    fn local_time_follows_the_timezone() {
        // timezone changes are process-wide: serialize with the one other test that sets TZ
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var("TZ").ok();
        let at = |tz: &str| {
            std::env::set_var("TZ", tz);
            unsafe { libc::tzset() };
            LocalNow::from_unix(0) // 1970-01-01 00:00:00 UTC, a Thursday
        };
        let utc = at("UTC");
        assert_eq!((utc.year, utc.month, utc.day, utc.weekday, utc.minute), (1970, 1, 1, 3, 0));
        let tokyo = at("Asia/Tokyo");
        assert_eq!((tokyo.year, tokyo.month, tokyo.day, tokyo.weekday, tokyo.minute), (1970, 1, 1, 3, 9 * 60));
        let ny = at("America/New_York");
        assert_eq!((ny.year, ny.month, ny.day, ny.weekday, ny.minute), (1969, 12, 31, 2, 19 * 60));
        // the same instant matches a Friday-none / time window differently by zone
        let rules = parse("[[rule]]\nwhen = { days = \"thu\", hours = [\"00:00-01:00\"] }\nuse = { model = \"m\" }\n").unwrap();
        std::env::set_var("TZ", "UTC");
        unsafe { libc::tzset() };
        assert!(rules.rules[0].matches(None, "/x", "/h", utc));
        assert!(!rules.rules[0].matches(None, "/x", "/h", tokyo));
        assert!(!rules.rules[0].matches(None, "/x", "/h", ny));
        match old {
            Some(v) => std::env::set_var("TZ", v),
            None => std::env::remove_var("TZ"),
        }
        unsafe { libc::tzset() };
    }

    #[test]
    fn a_bad_file_is_a_clear_error() {
        let cases: &[(&str, &str)] = &[
            ("[[rule]]\nwhen = { type = \"release\" }\nuse = {}\n", "when.type `release` is not defined"),
            ("[types]\nrelease = \"r\"\n[[rule]]\nuse = {}\nwhen = { type = \"nope\" }\n", "not defined in [types]"),
            ("[[rule]]\nwhen = { days = \"mon-funday\" }\nuse = {}\n", "is not a day"),
            ("[[rule]]\nwhen = { days = \"fri-mon\" }\nuse = {}\n", "backwards"),
            ("[[rule]]\nwhen = { hours = [\"8-9\"] }\nuse = {}\n", "is not HH:MM"),
            ("[[rule]]\nwhen = { hours = [\"08:00-08:00\"] }\nuse = {}\n", "empty window"),
            ("[[rule]]\nwhen = { hours = [\"25:00-26:00\"] }\nuse = {}\n", "not a time of day"),
            ("[[rule]]\nwhen = { skip_dates = [\"2027-02-30\"] }\nuse = {}\n", "not a date"),
            ("[[rule]]\nwhen = { folder = \"relative/path\" }\nuse = {}\n", "absolute path"),
            ("[[rule]]\nwhen = { mood = \"happy\" }\nuse = {}\n", "unknown key `mood`"),
            ("[[rule]]\nwhen = {}\n", "needs a `use` table"),
            ("[[rule]]\nuse = { agent = \"gemini\" }\n", "must be `claude` or `codex`"),
            ("[types]\na = \"x\"\na = \"y\"\n", "duplicate type"),
            ("[other]\nx = 1\n", "unknown table"),
            ("[[rule]]\nwhen = { days = \"mon\"\nuse = {}\n", "unclosed"),
            ("[[rule]]\nuse = { model = \"a }\n", "unterminated"),
        ];
        for (text, want) in cases {
            let e = parse(text).unwrap_err();
            assert!(e.contains(want), "want {want:?}, got {e:?} for {text:?}");
        }
        // bad files are never ignored on load; a missing file is None
        let dir = std::env::temp_dir().join(format!("ma-rules-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("workers.toml");
        assert!(load(&p).unwrap().is_none());
        std::fs::write(&p, "[[rule]]\nuse = { nope = 1 }\n").unwrap();
        let e = load(&p).unwrap_err();
        assert!(e.contains(&p.display().to_string()) && e.contains("unknown key `nope`"), "{e}");
        assert!(save(&p, "[[rule]]\nuse = { nope = 1 }\n").is_err(), "an invalid set never overwrites");
        assert!(std::fs::read_to_string(&p).unwrap().contains("nope"));
        save(&p, "[types]\ncode = \"code\"\n[[rule]]\nwhen = { type = \"code\" }\nuse = { model = \"x\" }\n").unwrap();
        assert_eq!(load(&p).unwrap().unwrap().rules[0].use_.model.as_deref(), Some("x"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
