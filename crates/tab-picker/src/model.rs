//! What the picker shows: Rex tabs grouped by session (from `host_rows.lua`'s
//! rows) and spawned tasks (from `switchyard task list` JSON), linked by
//! (`session_id`, `window_id`) because the two name hosts differently (`local`
//! against `hostname -s`).

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use switchyard_ui::draw::str_width;

/// A tab's most urgent agent status; Idle means it reports none.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No agent.
    Idle,
    /// An agent at its prompt.
    Ready,
    Done,
    Working,
    Error,
    Blocked,
}

impl State {
    pub fn parse(s: &str) -> Self {
        match s {
            "done" => State::Done,
            "working" => State::Working,
            "error" => State::Error,
            "blocked" => State::Blocked,
            "idle" => State::Ready,
            _ => State::Idle,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            State::Idle => "",
            State::Ready => "idle",
            State::Done => "done",
            State::Working => "working",
            State::Error => "error",
            State::Blocked => "blocked",
        }
    }
}

/// Sort key for an agent status: what needs John first. A `scheduled`
/// agent (its timer will resume it; see switchyard-server's `wakes`) needs
/// him less than a working one and more than an idle one.
pub fn urgency(state: &str) -> u8 {
    match state {
        "blocked" => 6,
        "error" => 5,
        "done" => 4,
        "working" => 3,
        "scheduled" => 2,
        "idle" => 1,
        _ => 0,
    }
}

pub struct Session {
    /// `-` for the config host, else the hex-encoded host label.
    pub target: String,
    pub host: String,
    pub id: String,
    pub label: String,
    pub tabs: Vec<usize>,
}

pub struct Tab {
    pub session: usize,
    pub window_id: String,
    pub state: State,
    pub name: String,
    pub dir: String,
    /// The open task running in this tab, if any.
    pub task: Option<usize>,
}

/// Rows from the config, tab separated:
///   S  TARGET  HOST  `SESSION_ID`  `SESSION_LABEL`
///   T  `WINDOW_ID`  STATE  NAME  DIR
///   E  HOST  MESSAGE
/// A T row belongs to the S row before it. An E row says a host's tabs are
/// missing or stale (see `failed_hosts`); pickers without them skip it.
pub fn parse_rows(input: &str) -> (Vec<Session>, Vec<Tab>) {
    let mut sessions: Vec<Session> = Vec::new();
    let mut tabs = Vec::new();
    for line in input.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f.first() {
            Some(&"S") if f.len() >= 5 => sessions.push(Session {
                target: f[1].into(),
                host: f[2].into(),
                id: f[3].into(),
                label: f[4].into(),
                tabs: Vec::new(),
            }),
            Some(&"T") if f.len() >= 4 && !sessions.is_empty() => {
                let session = sessions.len() - 1;
                sessions[session].tabs.push(tabs.len());
                tabs.push(Tab {
                    session,
                    window_id: f[1].into(),
                    state: State::parse(f[2]),
                    name: f[3].into(),
                    dir: home_relative(f.get(4).copied().unwrap_or("")),
                    task: None,
                });
            }
            _ => {}
        }
    }
    (sessions, tabs)
}

/// The hosts the rows' E rows name, in order: their tabs couldn't be
/// listed, so what's shown of them (if anything) is from earlier.
pub fn failed_hosts(input: &str) -> Vec<String> {
    input
        .lines()
        .filter_map(|line| line.strip_prefix("E\t"))
        .map(|rest| rest.split('\t').next().unwrap_or("").to_string())
        .collect()
}

/// A work item linked to a task (see core's `links`), with a PR's live
/// state and checks when known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub kind: String,
    pub system: String,
    pub reference: String,
    pub url: String,
    pub state: String,
    pub checks: String,
    /// The work item's title, when its tracker has said (see core's
    /// `titles`); empty otherwise.
    pub title: String,
    /// A card's live column and assignees (see core's `cards`).
    pub column: String,
    pub assignee: String,
}

impl Link {
    /// The `owner/repo` of a GitHub issue or PR.
    pub fn repo(&self) -> Option<&str> {
        if self.system != "github" || !matches!(self.kind.as_str(), "issue" | "pr") {
            return None;
        }
        let (repo, _) = self.reference.rsplit_once('#')?;
        (!repo.is_empty()).then_some(repo)
    }

    /// How the picker names it everywhere: its kind and number, as `PR #57`,
    /// `issue #42`, `card 1041` or a commit's `a1b2c3d`, with the repo
    /// (`issue o/r#42`) only when it isn't `home`, the task's own (see
    /// `home_repo`).
    pub fn name(&self, home: Option<&str>) -> String {
        match self.kind.as_str() {
            "pr" | "issue" | "card" => {
                format!("{} {}", kind_label(&self.kind, false), self.badge_ref(home))
            }
            _ => self.badge_ref(home),
        }
    }

    /// Its name without the repo, for a busy note or search text.
    pub fn short(&self) -> String {
        self.name(self.repo())
    }

    /// The ref a grouped badge shows after its kind's label: `#57` for
    /// `PR #57`, `1041` for `card 1041`, `o/r#57` for a PR outside `home`.
    fn badge_ref(&self, home: Option<&str>) -> String {
        let number = self
            .reference
            .rsplit_once('#')
            .map_or(self.reference.as_str(), |(_, n)| n);
        match self.kind.as_str() {
            "pr" | "issue" if self.system == "github" => match self.repo() {
                Some(repo) if home.is_some_and(|h| h != repo) => format!("{repo}#{number}"),
                _ => format!("#{number}"),
            },
            "card" => number.to_string(),
            "commit" => self.reference.chars().take(7).collect(),
            _ => self.reference.clone(),
        }
    }

    /// A PR's state or checks, or a card's assignee (`✓ Done` when
    /// closed), as a badge shows them after its ref.
    pub fn badge_state(&self) -> Option<(String, Tone)> {
        if self.kind == "card" {
            return self.card_state();
        }
        let (text, tone) = match (self.state.as_str(), self.checks.as_str()) {
            ("merged", _) => ("✓ merged", Tone::Merged),
            ("closed", _) => ("closed", Tone::Muted),
            ("draft", _) => ("draft", Tone::Muted),
            (_, "pass") => ("✓", Tone::Pass),
            (_, "fail") => ("✗", Tone::Fail),
            (_, "pending") => ("●", Tone::Pending),
            _ => return None,
        };
        Some((text.to_string(), tone))
    }

    fn card_state(&self) -> Option<(String, Tone)> {
        match self.state.as_str() {
            "closed" => {
                let column = if self.column.is_empty() {
                    "closed"
                } else {
                    &self.column
                };
                Some((format!("✓ {column}"), Tone::Merged))
            }
            // An open card's column (`Maybe?`, `Doing`) belongs to the
            // Work view and the reader, not a badge.
            "open" => {
                (!self.assignee.is_empty()).then(|| (format!("@{}", self.assignee), Tone::Muted))
            }
            _ => None,
        }
    }

    /// A Fizzy card link.
    pub fn is_fizzy_card(&self) -> bool {
        self.kind == "card" && self.system == "fizzy" && !self.reference.is_empty()
    }

    /// A card Fizzy reports closed.
    pub fn card_closed(&self) -> bool {
        self.kind == "card" && self.state == "closed"
    }

    /// A Fizzy card link whose live state is not confirmed closed (open or
    /// unverified).
    pub fn card_unclosed(&self) -> bool {
        self.is_fizzy_card() && self.state != "closed"
    }
}

/// How a piece of a badge is coloured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Ref,
    Muted,
    Merged,
    Pass,
    Fail,
    Pending,
}

fn kind_label(kind: &str, plural: bool) -> String {
    let one = match kind {
        "pr" => "PR",
        other => other,
    };
    if plural {
        format!("{one}s")
    } else {
        one.to_string()
    }
}

/// The repo a task's links are in, which their names leave out: its PR's
/// (a task's PR is in its own repo), else its first GitHub item's.
pub fn home_repo(links: &[Link]) -> Option<&str> {
    links
        .iter()
        .find(|l| l.kind == "pr")
        .and_then(Link::repo)
        .or_else(|| links.iter().find_map(Link::repo))
}

/// A row's links as compact badges, grouped by kind with the label once:
/// `PR #57 ✓ merged · cards 1041 1042 1043`. Wider than `budget`, groups
/// show their first few refs and a count (`cards 1041 1042 +3`), the
/// biggest group giving way first; then whole groups go from the end,
/// counted at the end (`PR #57 ✓ merged +4`). The first ref always shows.
pub fn badges(links: &[Link], budget: usize) -> Vec<(String, Tone)> {
    let mut groups: Vec<(&str, Vec<&Link>)> = Vec::new();
    for l in links {
        match groups.iter_mut().find(|g| g.0 == l.kind) {
            Some(g) => g.1.push(l),
            None => groups.push((&l.kind, vec![l])),
        }
    }
    let home = home_repo(links);
    let render = |shown: &[usize]| {
        let mut out: Vec<(String, Tone)> = Vec::new();
        let mut hidden = 0;
        for ((kind, group), &n) in groups.iter().zip(shown) {
            if n == 0 {
                hidden += group.len();
                continue;
            }
            if !out.is_empty() {
                out.push((" · ".into(), Tone::Muted));
            }
            out.push((kind_label(kind, group.len() > 1), Tone::Ref));
            for l in &group[..n] {
                out.push((format!(" {}", l.badge_ref(home)), Tone::Ref));
                if let Some((text, tone)) = l.badge_state() {
                    out.push((format!(" {text}"), tone));
                }
            }
            if n < group.len() {
                out.push((format!(" +{}", group.len() - n), Tone::Muted));
            }
        }
        if hidden > 0 {
            out.push((format!(" +{hidden}"), Tone::Muted));
        }
        out
    };
    let width = |pieces: &[(String, Tone)]| pieces.iter().map(|(s, _)| str_width(s)).sum::<usize>();
    let mut shown: Vec<usize> = groups.iter().map(|g| g.1.len()).collect();
    loop {
        let pieces = render(&shown);
        if width(&pieces) <= budget {
            return pieces;
        }
        // The group showing the most refs gives one up (the later on a tie).
        if let Some(i) = (0..shown.len())
            .filter(|&i| shown[i] > 1)
            .max_by_key(|&i| shown[i])
        {
            shown[i] -= 1;
        } else if let Some(i) = shown.iter().rposition(|&n| n > 0).filter(|&i| i > 0) {
            shown[i] = 0;
        } else {
            return pieces;
        }
    }
}

/// The links the ctrl-b chooser offers, most likely first: those with a
/// URL, PRs, then cards, issues and commits.
pub fn chooser_links(links: &[Link]) -> Vec<Link> {
    let rank = |k: &str| {
        ["pr", "card", "issue", "commit"]
            .iter()
            .position(|x| *x == k)
            .unwrap_or(4)
    };
    let mut out: Vec<Link> = links
        .iter()
        .filter(|l| !l.url.is_empty())
        .cloned()
        .collect();
    out.sort_by_key(|l| rank(&l.kind));
    out
}

/// Server watchdog auto-resume telemetry attached to an open task when retries
/// are active or exhausted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatchdogInfo {
    pub retries: u32,
    pub max_retries: u32,
    pub last_at: u64,
    pub reason: String,
    pub exhausted: bool,
}

pub struct Task {
    /// The registry's host label (`hostname -s`).
    pub host: String,
    pub session_id: String,
    pub window_id: String,
    pub project: String,
    pub repo: String,
    pub worktree: String,
    pub branch: String,
    pub name: String,
    /// The agent session's own title (Claude's, or one given with
    /// `/rename`; see core's `transcript::title`), or empty.
    pub title: String,
    pub profile: String,
    pub harness: String,
    pub model: String,
    /// The agent's own session ID (for mapping Atuin threads back to tasks).
    pub agent_session: String,
    /// Uncommitted files in the worktree, and the first few of their paths.
    pub dirty: u64,
    pub dirty_files: Vec<String>,
    /// Matched active `system-config` deployment layer on the task's host
    /// (empty when none).
    pub active_layer: String,
    pub state: String,
    pub msg: String,
    /// When the status last changed, or when the task started if unknown;
    /// for an ended task, when it ended.
    pub since: u64,
    /// Why an ended task ended (`archived`, `tab closed`, ...); None while open.
    pub ended: Option<String>,
    /// An ended task whose worktree is still there, for ctrl-x to remove.
    pub left: bool,
    /// Linked work items, PRs first.
    pub links: Vec<Link>,
    /// Whether the branch is merged into the default branch (`merged`,
    /// `unmerged`, `new`), when its worktree was checked.
    pub merged: String,
    /// Pinned to the top of the inbox and the tab list.
    pub pinned: bool,
    /// Snoozed in the inbox until then (Unix seconds); 0 for not snoozed.
    pub snoozed_until: u64,
    /// When a `scheduled` agent resumes (Unix seconds): its timer, or the
    /// background `sleep` it waits on; 0 when unknown or not scheduled.
    pub wake_at: u64,
    /// The listed tab it runs in, if open and listed.
    pub tab: Option<usize>,
    /// The Rex window of the agent that spawned it (`parent_window`), or
    /// empty: Inbox and Archive nest it under that parent.
    pub parent_window: String,
    /// Callback URL of the caller that spawned it (`parent_url`), or empty.
    pub parent_url: String,
    /// Human label for a callback caller (`parent_label`), or empty.
    pub parent_label: String,
    /// Calibrated Clef-flash inbox triage verdict persisted on `settled`, if any.
    pub triage: Option<switchyard_core::workers_ai::TriageResult>,
    /// Optional parking note recorded when explicitly suspended.
    pub suspended_note: String,
    /// Watchdog auto-resume telemetry for an open task, when active.
    pub watchdog: Option<WatchdogInfo>,
}

impl Task {
    pub fn label(&self) -> String {
        format!("{}/{}", self.project, self.name)
    }

    /// What its rows call it: its session's title when it has one, which
    /// says what the work is better than a name made at launch; else its
    /// name.
    pub fn shown_name(&self) -> &str {
        if self.title.is_empty() {
            &self.name
        } else {
            &self.title
        }
    }

    pub fn work(&self) -> bool {
        self.profile == "work"
    }

    /// Whether another agent or callback caller spawned this task rather than
    /// John starting it directly as a primary session.
    pub fn is_spawned(&self) -> bool {
        !self.parent_window.is_empty() || !self.parent_url.is_empty()
    }

    /// Its first open (or draft) GitHub pull request, which Inbox's ctrl-t
    /// reviews in place of the checkout's changes.
    pub fn open_pr(&self) -> Option<&Link> {
        self.links.iter().find(|l| {
            l.kind == "pr" && l.system == "github" && matches!(l.state.as_str(), "open" | "draft")
        })
    }

    /// Ended by an archive (or a discard, its old name) rather than by its
    /// tab closing or worktree going away.
    pub fn archived(&self) -> bool {
        matches!(
            self.ended.as_deref(),
            Some("archived" | "force-archived" | "merged" | "discarded" | "force-discarded")
        )
    }

    /// Linked Fizzy cards that are not confirmed closed (`"open"` or unknown).
    pub fn open_cards(&self) -> Vec<&Link> {
        self.links.iter().filter(|l| l.card_unclosed()).collect()
    }

    /// Whether the task has any linked Fizzy card not confirmed closed.
    pub fn has_open_cards(&self) -> bool {
        self.links.iter().any(Link::card_unclosed)
    }

    /// Safe to archive: open (or ended with its worktree left), nothing
    /// uncommitted, no active deployment layer pinning it, no unclosed linked
    /// Fizzy cards, and its work merged (a PR GitHub reports merged, or the
    /// branch in the default branch) or every linked card closed. Known only
    /// after the worktree check.
    pub fn safe(&self) -> bool {
        let mut cards = self.links.iter().filter(|l| l.kind == "card").peekable();
        let cards_closed = cards.peek().is_some() && cards.all(Link::card_closed);
        (self.ended.is_none() || self.left)
            && self.dirty == 0
            && self.active_layer.is_empty()
            && !self.has_open_cards()
            && (self.merged == "merged"
                || cards_closed
                || self
                    .links
                    .iter()
                    .any(|l| l.kind == "pr" && l.state == "merged"))
    }

    /// Whether archiving this task requires an extra "are you sure"
    /// confirmation: uncommitted files, an active deployment layer, or open
    /// linked Fizzy cards.
    pub fn archive_warning(&self) -> bool {
        self.dirty > 0 || !self.active_layer.is_empty() || self.has_open_cards()
    }

    /// Whether confirming the archive warning needs `force-archive` (dirty
    /// files or an active deployment layer) rather than only allowing open
    /// linked cards (`archive-open-cards`).
    pub fn archive_needs_force(&self) -> bool {
        self.dirty > 0 || !self.active_layer.is_empty()
    }

    /// An orphan worktree (see core's `orphans`) that is still there.
    pub fn is_orphan(&self) -> bool {
        self.ended.as_deref() == Some("orphaned") && self.left
    }

    /// Explicitly suspended (tab closed, worktree and session parked).
    pub fn is_suspended(&self) -> bool {
        self.ended.as_deref() == Some("suspended")
    }

    /// Open and pinned.
    pub fn is_pinned(&self) -> bool {
        self.ended.is_none() && self.pinned
    }

    /// Open and snoozed at `now`.
    pub fn is_snoozed(&self, now: u64) -> bool {
        self.ended.is_none() && self.snoozed_until > now
    }

    /// The links as search text: their short forms and refs.
    pub fn links_text(&self) -> String {
        self.links
            .iter()
            .map(|l| format!("{} {}", l.short(), l.reference))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Every task from `switchyard task list` output, open and ended.
pub fn parse_tasks(json: &str) -> Result<Vec<Task>, String> {
    let all: Vec<serde_json::Value> =
        serde_json::from_str(json).map_err(|e| format!("tasks: {e}"))?;
    let s = |t: &serde_json::Value, k: &str| t[k].as_str().unwrap_or("").to_string();
    Ok(all
        .iter()
        .map(|t| Task {
            host: s(t, "host"),
            session_id: s(t, "session_id"),
            window_id: s(t, "window_id"),
            project: s(t, "project"),
            repo: s(t, "repo"),
            worktree: s(t, "worktree"),
            branch: s(t, "branch"),
            name: s(t, "name"),
            title: s(t, "title"),
            profile: s(t, "profile"),
            harness: s(t, "harness"),
            model: s(t, "model"),
            agent_session: s(t, "agent_session"),
            dirty: t["dirty_count"].as_u64().unwrap_or(0),
            dirty_files: t["dirty_files"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|f| f.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            active_layer: s(t, "active_layer"),
            state: s(t, "status"),
            msg: s(t, "status_msg"),
            since: t["ended_at"]
                .as_u64()
                .or(t["status_at"].as_u64().filter(|&at| at > 0))
                .or(t["created_at"].as_u64())
                .unwrap_or(0),
            ended: (!t["ended_at"].is_null()).then(|| match s(t, "ended_reason") {
                r if r.is_empty() => "ended".to_string(),
                r => r,
            }),
            left: t["worktree_left"].as_bool().unwrap_or(false),
            links: parse_links(&t["links"]),
            merged: s(t, "branch_merged"),
            pinned: t["pinned"].as_bool().unwrap_or(false),
            snoozed_until: t["snoozed_until"].as_u64().unwrap_or(0),
            wake_at: t["wake_at"].as_u64().unwrap_or(0),
            tab: None,
            parent_window: s(t, "parent_window"),
            parent_url: s(t, "parent_url"),
            parent_label: s(t, "parent_label"),
            triage: t.get("triage").filter(|v| !v.is_null()).and_then(|v| {
                serde_json::from_value::<switchyard_core::workers_ai::TriageResult>(v.clone()).ok()
            }),
            suspended_note: s(t, "suspended_note"),
            watchdog: parse_watchdog(&t["watchdog"]),
        })
        .collect())
}

fn parse_watchdog(v: &serde_json::Value) -> Option<WatchdogInfo> {
    if !v.is_object() {
        return None;
    }
    let retries = u32::try_from(v["retries"].as_u64().unwrap_or(0)).unwrap_or(u32::MAX);
    let max_retries = u32::try_from(v["max_retries"].as_u64().unwrap_or(0)).unwrap_or(u32::MAX);
    let exhausted = v["exhausted"].as_bool().unwrap_or(false);
    if retries == 0 && !exhausted {
        return None;
    }
    Some(WatchdogInfo {
        retries,
        max_retries,
        last_at: v["last_at"].as_u64().unwrap_or(0),
        reason: v["reason"].as_str().unwrap_or("").to_string(),
        exhausted,
    })
}

/// A task's links, PRs first, then issues, cards and commits.
fn parse_links(v: &serde_json::Value) -> Vec<Link> {
    let s = |l: &serde_json::Value, k: &str| l[k].as_str().unwrap_or("").to_string();
    let mut links: Vec<Link> = v
        .as_array()
        .map(|a| {
            a.iter()
                .map(|l| Link {
                    kind: s(l, "kind"),
                    system: s(l, "system"),
                    reference: s(l, "ref"),
                    url: s(l, "url"),
                    state: s(l, "state"),
                    checks: s(l, "checks"),
                    title: s(l, "title"),
                    column: s(l, "column"),
                    assignee: s(l, "assignee"),
                })
                .collect()
        })
        .unwrap_or_default();
    let rank = |k: &str| {
        ["pr", "issue", "card", "commit"]
            .iter()
            .position(|x| *x == k)
            .unwrap_or(4)
    };
    links.sort_by_key(|l| rank(&l.kind));
    links
}

/// Link each open task to its listed tab, both ways.
pub fn link(tabs: &mut [Tab], sessions: &[Session], tasks: &mut [Task]) {
    for t in tabs.iter_mut() {
        t.task = None;
    }
    for (k, task) in tasks.iter_mut().enumerate() {
        task.tab = None;
        if task.ended.is_some() {
            continue;
        }
        let found = tabs.iter().position(|t| {
            t.window_id == task.window_id && sessions[t.session].id == task.session_id
        });
        if let Some(t) = found {
            tabs[t].task = Some(k);
            task.tab = Some(t);
        }
    }
}

/// Remote hosts report absolute paths; show them the way the local ones are.
fn home_relative(dir: &str) -> String {
    for root in ["/home/", "/Users/"] {
        if let Some(rest) = dir.strip_prefix(root) {
            let rest = rest
                .split_once('/')
                .map(|(_, r)| format!("/{r}"))
                .unwrap_or_default();
            return format!("~{rest}");
        }
    }
    dir.to_string()
}

/// The folders from `[inbox] exclude`, as the config host sees them: `~`
/// expanded, and symlinks followed where the folder exists.
pub fn resolve_folders(list: &[String]) -> Vec<PathBuf> {
    list.iter().map(|f| resolve_path(f)).collect()
}

/// Whether a tab's folder (home-relative, as the rows give it) is one of
/// `folders` or under one.
pub fn in_folders(dir: &str, folders: &[PathBuf]) -> bool {
    !folders.is_empty() && {
        let path = resolve_path(dir);
        folders.iter().any(|f| path.starts_with(f))
    }
}

/// Whether a remote tab's folder (home-relative, as the rows give it) is
/// one of the raw `[inbox] exclude` entries or under one, compared as
/// text: the config host can't resolve another host's paths.
pub fn in_raw_folders(dir: &str, list: &[String]) -> bool {
    list.iter()
        .map(|f| f.trim_end_matches('/'))
        .filter(|f| !f.is_empty())
        .any(|f| {
            dir.strip_prefix(f)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
}

/// `path` with `~` expanded to home, and symlinks followed when it exists,
/// so a folder compares the same however the shell reached it.
fn resolve_path(path: &str) -> PathBuf {
    let home = switchyard_core::rex::home();
    let expanded = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(path),
    };
    std::fs::canonicalize(&expanded).unwrap_or(expanded)
}

/// Whether a home-relative folder is under the work profile's project root.
pub fn work_dir(dir: &str) -> bool {
    const ROOT: &str = "~/dev/src/amfaro";
    dir == ROOT || dir.strip_prefix(ROOT).is_some_and(|r| r.starts_with('/'))
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn age(secs: u64) -> String {
    match secs {
        0..60 => "now".into(),
        60..3600 => format!("{}m", secs / 60),
        3600..86400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(kind: &str, reference: &str, state: &str) -> Link {
        let system = if kind == "card" { "fizzy" } else { "github" };
        Link {
            kind: kind.into(),
            system: system.into(),
            reference: reference.into(),
            url: format!("u/{reference}"),
            state: state.into(),
            ..Link::default()
        }
    }

    #[test]
    fn card_badges_show_assignee_or_done() {
        let open = Link {
            column: "In Progress".into(),
            assignee: "John".into(),
            ..link("card", "1156", "open")
        };
        let closed = Link {
            column: "Done".into(),
            assignee: "John".into(),
            ..link("card", "1155", "closed")
        };
        let triage = Link {
            column: "Maybe?".into(),
            ..link("card", "1157", "open")
        };
        assert_eq!(
            text(&badges(std::slice::from_ref(&open), usize::MAX)),
            "card 1156 @John"
        );
        assert_eq!(
            text(&badges(&[closed.clone(), triage], usize::MAX)),
            "cards 1155 ✓ Done 1157"
        );
        assert_eq!(closed.badge_state().unwrap().1, Tone::Merged);
        // Without a lookup a card shows just its number.
        assert_eq!(link("card", "9", "").badge_state(), None);
        assert!(closed.card_closed() && !open.card_closed());
    }

    fn text(pieces: &[(String, Tone)]) -> String {
        pieces.iter().map(|(s, _)| s.as_str()).collect()
    }

    fn cards(n: usize) -> Vec<Link> {
        (0..n)
            .map(|i| link("card", &(1041 + i).to_string(), ""))
            .collect()
    }

    #[test]
    fn badges_group_links_by_kind_with_the_label_once() {
        let mut links = vec![link("pr", "o/r#57", "merged")];
        links.extend(cards(3));
        links.push(link("issue", "o/r#42", ""));
        assert_eq!(
            text(&badges(&links, usize::MAX)),
            "PR #57 ✓ merged · cards 1041 1042 1043 · issue #42"
        );
        assert_eq!(text(&badges(&cards(1), usize::MAX)), "card 1041");
        let prs = [
            link("pr", "o/r#57", "merged"),
            link("pr", "o/r#58", "draft"),
        ];
        assert_eq!(
            text(&badges(&prs, usize::MAX)),
            "PRs #57 ✓ merged #58 draft"
        );
        assert_eq!(badges(&[], 10), [] as [(String, Tone); 0]);
    }

    #[test]
    fn badges_truncate_to_the_first_few_and_a_count() {
        let links = cards(5);
        assert_eq!(
            text(&badges(&links, usize::MAX)),
            "cards 1041 1042 1043 1044 1045"
        );
        assert_eq!(text(&badges(&links, 20)), "cards 1041 1042 +3");
        // The biggest group gives way first; the PR keeps its state.
        let mut mixed = vec![link("pr", "o/r#57", "merged")];
        mixed.extend(cards(5));
        assert_eq!(
            text(&badges(&mixed, 36)),
            "PR #57 ✓ merged · cards 1041 1042 +3"
        );
        // Then whole groups go, counted at the end; the first ref stays.
        assert_eq!(text(&badges(&mixed, 20)), "PR #57 ✓ merged +5");
        assert_eq!(text(&badges(&mixed, 3)), "PR #57 ✓ merged +5");
    }

    #[test]
    fn names_carry_the_kind_and_the_repo_only_outside_home() {
        let issue = link("issue", "o/r#42", "");
        assert_eq!(issue.name(Some("o/r")), "issue #42");
        assert_eq!(issue.name(Some("x/y")), "issue o/r#42");
        assert_eq!(issue.short(), "issue #42");
        let links = [
            link("card", "7", ""),
            issue.clone(),
            link("pr", "x/y#5", ""),
        ];
        assert_eq!(home_repo(&links), Some("x/y"), "the PR's repo");
        assert_eq!(home_repo(&links[..2]), Some("o/r"));
        assert_eq!(home_repo(&links[..1]), None);
        assert_eq!(
            text(&badges(&links, usize::MAX)),
            "card 7 · issue o/r#42 · PR #5"
        );
    }

    #[test]
    fn chooser_lists_prs_then_cards_then_issues_with_urls() {
        let mut links = vec![
            link("issue", "o/r#42", ""),
            link("commit", "abcdef0123", ""),
        ];
        links.extend(cards(2));
        links.push(link("pr", "o/r#57", ""));
        links.push(Link {
            url: String::new(),
            ..link("card", "9", "")
        });
        let refs: Vec<String> = chooser_links(&links).iter().map(Link::short).collect();
        assert_eq!(
            refs,
            ["PR #57", "card 1041", "card 1042", "issue #42", "abcdef0"]
        );
    }
}
