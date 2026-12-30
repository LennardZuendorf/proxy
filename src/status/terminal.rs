//! Terminal-only presentation. The status protocol never passes through here.
use super::{FailureCode, Snapshot, State};
use std::{env, fmt::Write, io::IsTerminal};

// Three rounded bars, offset as in assets/brand/glyph.svg.
const MARK: [&str; 5] = [
    "⢀⣶⣶⣶⣶⣶⡀    ",
    "⠈⠛⠛⠛⠛⠛⠁    ",
    "  ⢾⣿⣿⣿⣿⣿⡷  ",
    "    ⢀⣤⣤⣤⣤⣤⡀",
    "    ⠈⠿⠿⠿⠿⠿⠁",
];

struct Terminal {
    unicode: bool,
    color: bool,
    width: usize,
}

impl Terminal {
    fn stdout() -> Self {
        let tty = std::io::stdout().is_terminal();
        let term = env::var("TERM").unwrap_or_default();
        let unicode = tty
            && term != "dumb"
            && ["LC_ALL", "LC_CTYPE", "LANG"]
                .into_iter()
                .find_map(|k| env::var(k).ok().filter(|v| !v.is_empty()))
                .is_none_or(|v| v.to_ascii_lowercase().replace('-', "").contains("utf8"));
        let color = tty
            && !term.is_empty()
            && term != "dumb"
            && env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
        #[cfg(unix)]
        let width = if tty {
            // SAFETY: TIOCGWINSZ writes the terminal size to a winsize buffer.
            let mut size: libc::winsize = unsafe { std::mem::zeroed() };
            if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) } == 0
                && size.ws_col != 0
            {
                size.ws_col as usize
            } else {
                80
            }
        } else {
            80
        };
        #[cfg(not(unix))]
        let width = 80;
        Self {
            unicode,
            color,
            width: width.max(24),
        }
    }

    fn bold(&self, text: &str) -> String {
        if self.color {
            format!("\x1b[1m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    fn accent(&self, text: &str) -> String {
        if !self.color {
            return text.to_owned();
        }
        let light =
            env::var("COLORFGBG").is_ok_and(|v| matches!(v.rsplit(';').next(), Some("7" | "15")));
        let rgb = if light { "168;34;112" } else { "255;122;198" };
        format!("\x1b[38;2;{rgb}m{text}\x1b[0m")
    }

    fn header(&self, subtitle: &str) -> String {
        let title = self.bold("rproxy");
        if !self.unicode {
            return format!("{title}  {subtitle}\n");
        }
        if self.width < 60 {
            return format!("{} {title}\n", self.accent("⠳⣄"));
        }
        let mut out = String::new();
        for (i, line) in MARK.iter().enumerate() {
            out.push_str(&self.accent(line));
            if i == 1 {
                write!(out, "   {title}").unwrap();
            }
            if i == 2 {
                write!(out, "   {subtitle}").unwrap();
            }
            out.push('\n');
        }
        out
    }

    fn help(&self) -> String {
        let mut out = if self.width < 60 && !self.unicode {
            format!("{}\n", self.bold("rproxy"))
        } else {
            self.header("Route coding requests across providers.")
        };
        writeln!(out, "\n{}\n  rproxy [command]", self.bold("Usage")).unwrap();
        writeln!(out, "\n{}", self.bold("Commands")).unwrap();
        for (name, summary) in [
            (
                "status",
                "Show service, routes and quota. Use --json for the menu bar.",
            ),
            ("start", "Start the background server."),
            ("ensure", "Start the server unless you stopped it."),
            ("stop", "Stop the server."),
            ("restart", "Stop and start the server."),
            ("route", "List, edit or explain routes and targets."),
            ("mode", "Show or set the routing mode."),
            ("policy", "Set up Intelligent routing profiles and rules."),
            ("quota", "Show remaining usage per connection."),
            ("connection", "Manage provider accounts."),
            ("provider", "Connect a provider to a route."),
            (
                "login",
                "Sign in to Claude or ChatGPT, including headless Meridian ChatGPT setup.",
            ),
            (
                "aliases",
                "List mappings or use --catalog for client models.",
            ),
            ("alias", "Set a model alias."),
            ("models", "Discover provider models."),
            ("settings", "Open, validate or migrate settings."),
            ("install", "Set up OMP, OpenCode, Pi, or Codex CLI."),
            (
                "meridian",
                "Run the Meridian CLI, installing it on first use.",
            ),
        ] {
            let start = if self.width < 60 { 2 } else { 16 };
            if self.width < 60 {
                writeln!(out, "{}", self.bold(name)).unwrap();
                out.push_str("  ");
            } else {
                write!(
                    out,
                    "  {}{}",
                    self.bold(name),
                    " ".repeat(start - 2 - name.len())
                )
                .unwrap();
            }
            let mut col = start;
            for word in summary.split_whitespace() {
                if col > start && col + 1 + word.len() > self.width {
                    write!(out, "\n{}", " ".repeat(start)).unwrap();
                    col = start;
                }
                if col > start {
                    out.push(' ');
                    col += 1;
                }
                out.push_str(word);
                col += word.len();
            }
            out.push('\n');
        }
        writeln!(out, "\n{}", self.bold("Examples")).unwrap();
        out.push_str(
            "  rproxy\n  rproxy status --json\n  rproxy login meridian\n  rproxy login meridian --chatgpt",
        );
        if self.width >= 60 {
            out.push_str("\n  rproxy route explain smart\n\nRun without arguments to serve in the foreground.");
        }
        out
    }
}

pub(crate) fn help() -> String {
    Terminal::stdout().help()
}

fn age(now: u64, at: u64) -> String {
    match now.checked_sub(at).map(|ms| ms / 1000) {
        None => "age unknown".into(),
        Some(0) => "just now".into(),
        Some(s @ 1..60) => format!("{s}s ago"),
        Some(s @ 60..3600) => format!("{}m ago", s / 60),
        Some(s) => format!("{}h ago", s / 3600),
    }
}

impl Snapshot {
    pub(crate) fn human(&self) -> String {
        let term = Terminal::stdout();
        let state = match self.service.state {
            State::Running => "running",
            State::Stopped => "stopped",
            State::Starting => "starting",
            State::Recovering => "recovering",
            State::Failed => "failed",
        };
        let mut out = if term.unicode && term.width >= 60 {
            term.header(&format!("Local service  {state}"))
        } else {
            format!("rproxy is {state}\n")
        };
        if let Some(failure) = &self.service.last_failure {
            let detail = match failure.code {
                FailureCode::UnexpectedExit => "Server exited unexpectedly.",
                FailureCode::RestartLimit => "Restart limit reached.",
                FailureCode::StartupFailed => "Server could not start.",
                FailureCode::Other => "Service error.",
            };
            let when = failure
                .at_ms
                .map(|t| format!(" ({})", age(self.observed_at_ms, t)))
                .unwrap_or_default();
            writeln!(out, "\n{}\n  {detail}{when}", term.bold("Last failure")).unwrap();
        }
        if self.service.state == State::Failed {
            out.push_str("  Run rproxy settings validate to check the configuration.\n");
            if self.service.can_start == Some(true) {
                out.push_str("  Run rproxy start to retry.\n");
            }
        }
        if let Some(routes) = &self.recent_routes {
            writeln!(out, "\n{}", term.bold("Recent routes")).unwrap();
            if routes.is_empty() {
                out.push_str("  No requests served yet.\n");
            }
            for r in routes {
                let arrow = if term.unicode { "→" } else { "->" };
                writeln!(
                    out,
                    "  {} {arrow} {} / {}  ({})\n    {}",
                    term.bold(&r.alias),
                    r.provider,
                    r.model,
                    age(self.observed_at_ms, r.at_ms),
                    r.reason
                )
                .unwrap();
            }
        }
        if let Some(q) = &self.quota {
            writeln!(out, "\n{}  {}", term.bold("Quota"), q.freshness).unwrap();
            for t in &q.targets {
                let flag = if t.waiting_for_usage == Some(true) {
                    "  Waiting for safe usage"
                } else if t.blocked == Some(true) {
                    "  Blocked"
                } else {
                    ""
                };
                let ordinal = t
                    .private_ordinal
                    .map(|n| format!(" {n}"))
                    .unwrap_or_default();
                writeln!(
                    out,
                    "  {}{ordinal}  {}  {} #{}  {}{flag}",
                    t.alias, t.provider, t.list, t.position, t.freshness
                )
                .unwrap();
                for w in &t.windows {
                    let left = w
                        .remaining_percent
                        .map(|n| format!("{n:.1}% left"))
                        .unwrap_or_else(|| "unknown".into());
                    let sample = w
                        .observed_at_ms
                        .map(|ms| age(self.observed_at_ms, ms))
                        .unwrap_or_else(|| "age unknown".into());
                    let reset = w
                        .resets_at_ms
                        .map(|ms| format!("  resets {}", crate::named_routes::utc(ms / 1000)))
                        .unwrap_or_default();
                    writeln!(
                        out,
                        "    {}  {left}  {}  {sample}{reset}",
                        match w.kind.as_str() {
                            "key_limit" => "Provider key limit",
                            "budget" => "Local budget estimate",
                            "five_hour" => "Five hours",
                            "weekly" => "Weekly",
                            "weekly_family" => "Weekly model family",
                            other => other,
                        },
                        w.freshness
                    )
                    .unwrap();
                }
            }
            if q.truncated {
                out.push_str("  Partial list. Run rproxy quota for details.\n");
            }
        }
        out.trim_end().to_owned()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_private_routes_and_key_limits() {
        let row = |n| {
            serde_json::json!({
                "alias":"private", "private_ordinal":n, "list":"main", "position":1,
                "provider":"openrouter", "freshness":"fresh", "observed_at_ms":42,
                "windows":[{"kind":"key_limit", "freshness":"fresh", "remaining_percent":20,
                            "observed_at_ms":42}]
            })
        };
        let data = serde_json::json!({"schema_version":1,"observed_at_ms":42,
            "service":{"state":"running"},
            "quota":{"freshness":"fresh","observed_at_ms":42,"targets":[row(1),row(2)]}
        });
        let display = Snapshot::decode(data.to_string().as_bytes())
            .unwrap()
            .human();
        assert!(display.contains("Custom route 1") && display.contains("Custom route 2"));
        assert_eq!(display.matches("Provider key limit").count(), 2);
        assert!(!display.contains("Local budget"));
    }

    #[test]
    fn failed_service_guidance_respects_retry_permission() {
        let mut status = Snapshot::new(State::Failed);
        for permission in [None, Some(false), Some(true)] {
            status.service.can_start = permission;
            let text = status.human();
            assert!(text.contains("rproxy settings validate"));
            assert_eq!(text.contains("rproxy start"), permission == Some(true));
        }
    }

    #[test]
    fn branded_and_plain() {
        let rich = Terminal {
            unicode: true,
            color: true,
            width: 80,
        }
        .help();
        assert!(rich.contains("⣶") && rich.contains("\x1b[38;2;"));
        for width in [24, 32, 44, 59, 80] {
            for unicode in [true, false] {
                let plain = Terminal {
                    unicode,
                    color: false,
                    width,
                }
                .help();
                assert!(!plain.contains('\x1b'));
                assert_eq!(plain.is_ascii(), !unicode);
                assert!(plain.lines().all(|l| l.chars().count() <= width), "{plain}");
            }
        }
    }
}
