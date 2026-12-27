//! The command of a Codex worker.
use super::profile::PROFILE;

/// How much Codex may do without asking: the four choices of its own `/permissions` menu, least first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Mode {
    ReadOnly,
    #[default]
    Ask,
    Auto,
    Full,
}

impl Mode {
    pub const NAMES: [&'static str; 4] = ["read-only", "ask", "auto", "full"];

    pub fn name(self) -> &'static str {
        Mode::NAMES[self as usize]
    }

    pub fn parse(s: &str) -> Option<Mode> {
        [Mode::ReadOnly, Mode::Ask, Mode::Auto, Mode::Full].into_iter().find(|m| m.name() == s)
    }

    pub fn flags(self) -> &'static [&'static str] {
        match self {
            Mode::ReadOnly => &["-s", "read-only", "-a", "on-request"],
            Mode::Ask => &["-s", "workspace-write", "-a", "on-request"],
            Mode::Auto => &["--approve-for-me"],
            Mode::Full => &["-s", "danger-full-access", "-a", "never"],
        }
    }
}

/// `codex [resume] -p master-agent --no-daemon <mode> [-m model] [thread]`. `--no-daemon`: hooks and the MCP server are then children
/// of this pane (a shared background server would have another pane's environment).
pub fn argv(codex: Vec<String>, resume: Option<&str>, mode: Mode, model: Option<&str>) -> Vec<String> {
    let mut a = codex;
    if resume.is_some() {
        a.push("resume".into());
    }
    a.extend(["-p", PROFILE, "--no-daemon"].map(String::from));
    a.extend(mode.flags().iter().map(|s| s.to_string()));
    if let Some(m) = model.filter(|m| !m.is_empty()) {
        a.extend(["-m".to_string(), m.to_string()]);
    }
    a.extend(resume.map(String::from));
    a
}

/// The mode an argv of [`argv`] starts with.
pub fn mode_of(argv: &[String]) -> Mode {
    let after = |flag: &str| argv.iter().position(|a| a == flag).and_then(|i| argv.get(i + 1)).map(String::as_str);
    if argv.iter().any(|a| a == "--approve-for-me") {
        return Mode::Auto;
    }
    match after("-s") {
        Some("read-only") => Mode::ReadOnly,
        Some("danger-full-access") => Mode::Full,
        _ => Mode::Ask,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_and_a_resume() {
        let codex = || vec!["codex".to_string()];
        assert_eq!(argv(codex(), None, Mode::Ask, None).join(" "), "codex -p master-agent --no-daemon -s workspace-write -a on-request");
        assert_eq!(argv(codex(), Some("t1"), Mode::Full, Some("m")).join(" "), "codex resume -p master-agent --no-daemon -s danger-full-access -a never -m m t1");
        for m in Mode::NAMES {
            assert_eq!(Mode::parse(m).unwrap().name(), m);
        }
        for m in [Mode::ReadOnly, Mode::Ask, Mode::Auto, Mode::Full] {
            assert_eq!(mode_of(&argv(codex(), None, m, None)), m);
        }
        assert!(Mode::ReadOnly < Mode::Ask && Mode::Ask < Mode::Auto && Mode::Auto < Mode::Full);
        assert_eq!(Mode::default(), Mode::Ask);
    }
}
