//! The plugin updates menu that `:pack`, `:pack-check` and `:pack-update` open: each
//! repository's progress, then its new commits, with keys to update one or
//! all, check again, and open the changes.

use std::cell::RefCell;

use rt_config::lua::{FloatSpec, Lines};

use crate::float::{self, Native};

/// Lua's float ids count up from 1, so this one is riptide's alone.
const ID: u32 = u32::MAX;

const KEYS: &[&str] = &[
    "j", "k", "<Down>", "<Up>", "<Return>", "u", "U", "C", "o", "q",
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Checking,
    Updating,
    /// New commits to review.
    Available,
    /// Moved to the new commits.
    Updated,
    Current,
    /// Shown by `:pack` with no update found since riptide started.
    Installed,
    Failed(String),
}

#[derive(Clone, Debug)]
struct Row {
    src: String,
    names: Vec<String>,
    state: State,
    /// The commit it was on, and the newest one.
    from: String,
    to: String,
    /// One-line logs, newest first.
    log: Vec<String>,
    collapsed: bool,
}

#[derive(Default)]
struct Menu {
    rows: Vec<Row>,
    /// The repository under the cursor.
    cursor: Option<String>,
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

/// A repository as last checked, for `:pack`.
pub struct Known {
    pub src: String,
    pub names: Vec<String>,
    pub from: String,
    /// The newest commit and the new commits, if a check found any.
    pub to: String,
    pub log: Vec<String>,
}

/// Show the menu with what the last check found.
pub fn open(repos: Vec<Known>) {
    MENU.with(|m| {
        let mut menu = m.borrow_mut();
        let menu = menu.get_or_insert_with(Menu::default);
        for known in repos {
            if menu.rows.iter().any(|r| r.src == known.src) {
                continue;
            }
            let state = if known.log.is_empty() {
                State::Installed
            } else {
                State::Available
            };
            menu.rows.push(Row {
                src: known.src,
                names: known.names,
                state,
                from: known.from,
                to: known.to,
                log: known.log,
                collapsed: false,
            });
        }
    });
    draw();
}

/// Show the menu, with `repos` (source and plugin names) being checked or updated.
pub fn begin(repos: &[(String, Vec<String>)], updating: bool) {
    MENU.with(|m| {
        let mut menu = m.borrow_mut();
        let menu = menu.get_or_insert_with(Menu::default);
        for (src, names) in repos {
            let state = if updating {
                State::Updating
            } else {
                State::Checking
            };
            match menu.rows.iter_mut().find(|r| &r.src == src) {
                Some(row) => {
                    row.state = state;
                    row.names = names.clone();
                }
                None => menu.rows.push(Row {
                    src: src.clone(),
                    names: names.clone(),
                    state,
                    from: String::new(),
                    to: String::new(),
                    log: Vec::new(),
                    collapsed: false,
                }),
            }
        }
    });
    draw();
}

/// A repository finished fetching. `error` is set if it failed; `moved` if
/// it's on `to` now.
pub fn fetched(src: &str, from: &str, to: &str, log: &[String], moved: bool, error: Option<&str>) {
    let open = MENU.with(|m| {
        let mut menu = m.borrow_mut();
        let Some(row) = menu
            .as_mut()
            .and_then(|m| m.rows.iter_mut().find(|r| r.src == src))
        else {
            return false;
        };
        row.state = match error {
            Some(e) => State::Failed(e.to_string()),
            None if log.is_empty() => State::Current,
            None if moved => State::Updated,
            None => State::Available,
        };
        if error.is_none() {
            row.from = from.to_string();
            row.to = to.to_string();
            row.log = log.to_vec();
        }
        true
    });
    if open {
        draw();
    }
}

/// The Update key (or the Plugins tab) moved `src` to its reviewed commit.
pub fn applied(src: &str) {
    let open = MENU.with(|m| {
        let mut menu = m.borrow_mut();
        let Some(row) = menu
            .as_mut()
            .and_then(|m| m.rows.iter_mut().find(|r| r.src == src))
        else {
            return false;
        };
        row.state = State::Updated;
        true
    });
    if open {
        draw();
    }
}

fn draw() {
    let Some(spec) = MENU.with(|m| m.borrow().as_ref().map(spec)) else {
        return;
    };
    float::show_native(
        ID,
        spec,
        Native {
            on_key: key,
            on_close: closed,
        },
    );
}

fn closed() {
    MENU.with(|m| m.borrow_mut().take());
}

fn close() {
    float::close(ID, false);
}

/// The rows in the order they're drawn: sections, then the config's order.
fn ordered(menu: &Menu) -> Vec<&Row> {
    let rank = |state: &State| match state {
        State::Failed(_) => 0,
        State::Available => 1,
        State::Updated => 2,
        State::Checking | State::Updating => 3,
        State::Current => 4,
        State::Installed => 5,
    };
    let mut rows: Vec<&Row> = menu.rows.iter().collect();
    rows.sort_by_key(|r| rank(&r.state));
    rows
}

fn heading(state: &State) -> &'static str {
    match state {
        State::Failed(_) => "Failed",
        State::Available => "Updates",
        State::Updated => "Updated",
        State::Checking => "Checking",
        State::Updating => "Updating",
        State::Current => "Up to date",
        State::Installed => "Installed",
    }
}

/// `feat!: …` or `fix(api)!: …`, the Conventional Commits mark of a breaking change.
fn breaking(subject: &str) -> bool {
    let Some((kind, _)) = subject.split_once(':') else {
        return false;
    };
    (kind.ends_with('!') && !kind.contains(' ')) || subject.contains("BREAKING CHANGE")
}

fn chunk(text: impl Into<String>, group: Option<&str>) -> (String, Option<String>) {
    (text.into(), group.map(str::to_string))
}

fn spec(menu: &Menu) -> FloatSpec {
    let mut lines: Lines = Vec::new();
    let mut hint = Vec::new();
    for (key, what) in [
        ("U", "update all"),
        ("u", "update"),
        ("C", "check"),
        ("o", "open changes"),
        ("⏎", "details"),
        ("q", "close"),
    ] {
        hint.push(chunk(key, Some("key")));
        hint.push(chunk(format!(" {what}  "), Some("muted")));
    }
    lines.push(hint);
    let rows = ordered(menu);
    let selected = menu
        .cursor
        .as_deref()
        .filter(|c| rows.iter().any(|r| r.src == *c))
        .or_else(|| rows.first().map(|r| r.src.as_str()));
    let mut cursor = None;
    let mut section = None;
    for row in &rows {
        let title = heading(&row.state);
        if section != Some(title) {
            section = Some(title);
            let count = rows.iter().filter(|r| heading(&r.state) == title).count();
            lines.push(Vec::new());
            lines.push(vec![chunk(format!("{title} ({count})"), Some("title"))]);
        }
        if selected == Some(row.src.as_str()) {
            cursor = Some(lines.len());
        }
        let (mark, group) = match &row.state {
            State::Failed(_) => ("✗", "error"),
            State::Available => ("●", "accent"),
            State::Updated => ("✓", "info"),
            State::Checking | State::Updating => ("…", "muted"),
            State::Current | State::Installed => ("✓", "muted"),
        };
        let mut line = vec![
            chunk(format!(" {mark} "), Some(group)),
            chunk(row.names.join(", "), None),
        ];
        let commits = |n: usize| format!("  {n} new commit{}", if n == 1 { "" } else { "s" });
        match &row.state {
            State::Failed(e) => line.push(chunk(format!("  {e}"), Some("error"))),
            State::Available | State::Updated => {
                line.push(chunk(commits(row.log.len()), Some("muted")));
                if row.log.iter().any(|l| breaking(subject(l))) {
                    line.push(chunk("  breaking", Some("warning")));
                }
            }
            _ => {}
        }
        lines.push(line);
        if row.collapsed || !matches!(row.state, State::Available | State::Updated) {
            continue;
        }
        for entry in &row.log {
            let (hash, subject) = entry.split_once(' ').unwrap_or((entry, ""));
            let group = breaking(subject).then_some("warning");
            lines.push(vec![
                chunk(format!("     {hash} "), Some("muted")),
                chunk(subject, group),
            ]);
        }
    }
    if rows.is_empty() {
        lines.push(Vec::new());
        lines.push(vec![chunk("No plugins from git", Some("muted"))]);
    }
    // The float's limit; a long log loses its oldest commits.
    lines.truncate(500);
    FloatSpec {
        title: "Plugins".into(),
        lines,
        width: 90,
        position: "center".into(),
        timeout: None,
        keys: KEYS.iter().map(|k| k.to_string()).collect(),
        cursor: cursor.filter(|c| *c < 500),
    }
}

fn subject(entry: &str) -> &str {
    entry.split_once(' ').map_or("", |(_, s)| s)
}

/// The page showing a repository's changes from `from` to `to`, on hosts
/// whose compare URLs are known; otherwise the repository.
fn changes_url(src: &str, from: &str, to: &str) -> Option<String> {
    let base = src.trim_end_matches('/').trim_end_matches(".git");
    if !base.starts_with("https://") {
        return None;
    }
    let host = base.trim_start_matches("https://").split('/').next()?;
    if from.is_empty() || to.is_empty() {
        return Some(base.to_string());
    }
    Some(match host {
        "github.com" | "codeberg.org" => format!("{base}/compare/{from}...{to}"),
        "gitlab.com" => format!("{base}/-/compare/{from}...{to}"),
        _ => base.to_string(),
    })
}

fn key(name: &str) {
    let target = MENU.with(|m| {
        let mut menu = m.borrow_mut();
        let menu = menu.as_mut()?;
        let order: Vec<String> = ordered(menu).iter().map(|r| r.src.clone()).collect();
        let at = menu
            .cursor
            .as_ref()
            .and_then(|c| order.iter().position(|s| s == c))
            .unwrap_or(0);
        match name {
            "j" | "<Down>" => {
                menu.cursor = order
                    .get((at + 1).min(order.len().saturating_sub(1)))
                    .cloned()
            }
            "k" | "<Up>" => menu.cursor = order.get(at.saturating_sub(1)).cloned(),
            _ => menu.cursor = order.get(at).cloned(),
        }
        let src = menu.cursor.clone()?;
        let row = menu.rows.iter_mut().find(|r| r.src == src)?;
        if name == "<Return>" {
            row.collapsed = !row.collapsed;
        }
        Some(row.clone())
    });
    match name {
        "q" => return close(),
        "U" => return crate::plugins::apply_all_updates(),
        "C" => return crate::plugins::check_updates(None),
        _ => {}
    }
    let Some(row) = target else { return };
    match name {
        "u" if row.state == State::Available => {
            if let Some(name) = row.names.first() {
                crate::plugins::apply_update(name);
            }
        }
        "u" => crate::shell::show_message(
            rt_core::engine::Level::Info,
            format!("{}: nothing to update", row.names.join(", ")),
        ),
        "o" => match changes_url(&row.src, &row.from, &row.to) {
            Some(url) => {
                if let Some(effects) =
                    crate::shell::with(|s| s.engine.execute_str(&format!("open -t {url}"), None))
                {
                    crate::shell::apply(effects);
                }
            }
            None => crate::shell::show_message(
                rt_core::engine::Level::Info,
                format!("{} has no web page to open", row.src),
            ),
        },
        _ => draw(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(src: &str, state: State, log: &[&str]) -> Row {
        Row {
            src: src.into(),
            names: vec![src.into()],
            state,
            from: "a".into(),
            to: "b".into(),
            log: log.iter().map(|l| l.to_string()).collect(),
            collapsed: false,
        }
    }

    fn text(spec: &FloatSpec) -> Vec<String> {
        spec.lines
            .iter()
            .map(|l| l.iter().map(|(t, _)| t.as_str()).collect())
            .collect()
    }

    #[test]
    fn breaking_changes_follow_conventional_commits() {
        assert!(breaking("feat!: drop the old option"));
        assert!(breaking("fix(api)!: rename"));
        assert!(breaking("refactor: x\n\nBREAKING CHANGE: y"));
        assert!(!breaking("feat: add a key"));
        assert!(!breaking("Wow! it works: really"));
        assert!(!breaking("no colon"));
    }

    #[test]
    fn rows_are_grouped_with_updates_first_and_their_logs() {
        let menu = Menu {
            rows: vec![
                row("same", State::Current, &[]),
                row(
                    "new",
                    State::Available,
                    &["abc1234 feat!: rename", "def5678 fix: typo"],
                ),
                row("busy", State::Checking, &[]),
            ],
            cursor: None,
        };
        let spec = spec(&menu);
        let text = text(&spec);
        let at = |s: &str| text.iter().position(|l| l.contains(s)).unwrap();
        assert!(at("Updates (1)") < at("Checking (1)"));
        assert!(at("Checking (1)") < at("Up to date (1)"));
        assert!(text[at("new")].contains("2 new commits"));
        assert!(text[at("new")].contains("breaking"));
        assert_eq!(text[at("new") + 1].trim(), "abc1234 feat!: rename");
        // The cursor starts on the first row.
        assert_eq!(spec.cursor, Some(at(" new")));
    }

    #[test]
    fn collapsed_rows_hide_their_log() {
        let mut new = row("new", State::Available, &["abc1234 fix: typo"]);
        new.collapsed = true;
        let menu = Menu {
            rows: vec![new],
            cursor: Some("new".into()),
        };
        assert!(!text(&spec(&menu)).iter().any(|l| l.contains("abc1234")));
    }

    #[test]
    fn changes_open_on_known_hosts() {
        assert_eq!(
            changes_url("https://github.com/me/plug.git", "a", "b").as_deref(),
            Some("https://github.com/me/plug/compare/a...b")
        );
        assert_eq!(
            changes_url("https://gitlab.com/me/plug", "a", "b").as_deref(),
            Some("https://gitlab.com/me/plug/-/compare/a...b")
        );
        assert_eq!(
            changes_url("https://example.org/plug", "a", "b").as_deref(),
            Some("https://example.org/plug")
        );
        assert_eq!(changes_url("/home/me/plug", "a", "b"), None);
        assert_eq!(changes_url("git@github.com:me/plug", "a", "b"), None);
    }
}
