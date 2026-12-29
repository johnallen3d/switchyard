//! The tab picker for Rex: tabs, agents and the task archive, run bare from
//! a shell (`switchyard`). cmd+i in the Rex config shows its tab in the
//! Mac's agents session, opening it there when there is none (see
//! lua/switchyard/tab-picker.lua). cmd+k opens it with `--quick` in a
//! float over the current tab instead: Inbox's list alone, no sidebar,
//! preview or reply box, where Enter jumps to the highlighted tab and
//! Escape closes it, quitting either way (see `quick`).
//!
//! It fetches its own data in the background (see standalone.rs), which
//! arrives as the data pastes `protocol::DATA` describes, in any order:
//!
//! - `rows`: every tab across sessions and hosts (format in model.rs),
//!   with a note for each host that couldn't be listed, named in the
//!   header; `error` when no host could.
//! - `live`: the task registry with each open task's live agent status;
//!   never replaces `tasks`.
//! - `tasks`: the same after the worktree check.
//! - `tasks-error`: the registry couldn't be read. The tabs stay, and the
//!   header says "tabs only".
//! - `usage` and `usage-error`: accounting for the Usage view.
//! - `preview`: the highlighted agent's transcript (see preview.rs).
//! - `changes`: the highlighted task's diff and commits (see changes.rs).
//!
//! cmd+i also pastes `current`, SESSION/WINDOW, the tab it was pressed on,
//! into the terminal (or passes it as `--current` when opening the picker),
//! and the picker highlights that tab again.
//!
//! The highlighted row and an armed archive survive each delivery. Tasks
//! link to tabs by (`session_id`, `window_id`). Views, picked with cmd+1-4
//! on the picker's tab:
//!
//! - Inbox (default): one flat list across every session, each row naming
//!   its project. Agents (tabs with live agent status or an open task, and
//!   open tasks with no listed tab) go under status headings in urgency
//!   order (Waiting, Failed, Done, Working, Idle, No status). Plain tabs
//!   with no agent are left out, as is the picker's own `switchyard` tab;
//!   the quick float (cmd+k) lists them under Tabs.
//!   Pinned tasks lead the list and Snoozed ones trail it, with the agents
//!   scheduled to resume themselves (a timer or background job). Orphans
//!   come last: worktrees no task owns (see core's `orphans`), whether
//!   each is clean and merged, which ctrl-x removes; not in the quick
//!   float. A task an
//!   agent spawned (through the MCP endpoint's `spawn_task`) hangs off its
//!   spawner's row as a small tree when both are listed (see `nest`),
//!   folded away by default so ctrl-j and ctrl-k pass over it: the
//!   spawner's name carries a folded status breakdown (`▸ ● 1  ⠋ 1  ✓ 1`, or a
//!   compact urgency-tinted `▸N` when narrow) and `▾N` when unfolded; Right
//!   lists them under it, and Left folds them again. A
//!   search lists every match.
//!   With the width, the list is a sidebar on the left (search over it,
//!   compact rows), and the right side shows the highlighted row: its name,
//!   work items and host over its whole status message, the agent's
//!   transcript, live, and the reply box. ctrl-s collapses the sidebar, and
//!   `/` to search brings it back. Narrower, a preview under the list
//!   shows the transcript, and ctrl-s expands it over the list. ctrl-l
//!   turns the transcript into the task's diff against its base branch,
//!   then its commits, then back (see changes.rs). ctrl-u and ctrl-d go
//!   into scrollback on it, half a page up or down, rather than paging the
//!   list, which search moves through faster. ctrl-y copies the
//!   highlighted agent's host, harness session ID and session log path,
//!   a line each.
//! - Work: one catalog project's open cards or issues, or with ctrl-f its
//!   open pull requests, the ones an open task links to dimmed; Enter starts a session from the highlighted
//!   item, switching to Inbox and highlighting the session once it lists,
//!   or goes to its task (see work.rs). With the width, the highlighted
//!   item shows on the right: its description and comments, and with
//!   ctrl-l a pull request's diff and commits (see detail.rs); ctrl-u and
//!   ctrl-d scroll it, in scrollback, as in Inbox.
//! - Usage: read-only accounting (see usage.rs).
//! - Archive (ctrl-a): ended primary sessions, newest first, each row naming
//!   its project and how it ended. Spawned child tasks are hidden by default;
//!   ctrl-s toggles showing them (nesting under their ended parent folded
//!   with a `▸N` count — Right unfolds, Left folds, and `/` searches them
//!   too — while unnested spawned tasks carry a `↳` marker and parent hint).
//!   ctrl-f hides the archived ones, leaving those whose tab or worktree
//!   went without one. Tab opens a chooser over the listed projects, as in
//!   Work, to show one project's tasks or all of them (see projects.rs).
//!   ctrl-u and ctrl-d page by half a page here instead of clearing the
//!   search.
//!
//! `?` (F1 where `?` is text) opens a float of every key, filtered with
//! `/` (see help.rs); the footer keeps outcomes and confirmations.
//!
//! ctrl-o cycles a profile filter (all, personal, work): the registry's
//! profile, else work for a tab under ~/dev/src/amfaro. ctrl-x arms an
//! archive of the highlighted task (open, or ended with its worktree left)
//! or of any agent tab, even one with no open task (an agent at its prompt
//! included); elsewhere it says in the footer why it can't. Enter runs it;
//! with uncommitted changes Enter first moves on to "are you sure". Any
//! other key disarms. ctrl-c, in Inbox, likewise arms an interrupt of the
//! highlighted agent while it's working, and Enter presses Escape in its
//! tab (see core's actions); one waiting on a prompt or idle is refused.
//!
//! Enter jumps to the highlighted tab (or resumes an ended task's agent in
//! a new tab, staying in the picker: Inbox highlights it once it lists);
//! in Inbox that's cmd+Enter, and Enter instead clears the
//! search, keeping the row it found highlighted. ctrl-r pins or unpins
//! the highlighted open task (`pinned` in the registry), which puts it
//! in a Pinned group at the top of Inbox. ctrl-z, in Inbox, opens a prompt
//! for when to wake the task (see snooze.rs); Enter snoozes it
//! into the Snoozed group until then (`snoozed_until`), and Enter on an
//! empty prompt wakes a snoozed one. Task rows show their links as badges
//! grouped by kind. ctrl-b opens the work items float on the highlighted
//! task's links (PRs, cards, then issues), even one: show each in the Work view or open it, read its description and comments in place, comment
//! on a card, issue or PR, close a card or issue, move a card to Not Now,
//! mark a draft PR ready, each
//! mutation behind its own key and a confirmation naming the item (see
//! items.rs).
//!
//! Inbox keeps a reply box at its bottom, under the preview (or the
//! transcript), expanded or not:
//! the new-session picker's prompt box (see the ui crate's `prompt_box`),
//! with its rounded corners. Tab moves into it to message the highlighted
//! agent; alt- or shift-Enter adds a line, Escape (or Tab, while it's
//! empty) leaves it, and shift with the arrows (or the page keys) scrolls
//! the preview. ctrl-j and ctrl-k leave it and move through the list;
//! ctrl-u and ctrl-d leave it for scrollback, half a page up or down;
//! ctrl-x leaves it and arms an archive, as in the list. An
//! agent waiting on a prompt is refused. Enter sends the message (see
//! core's actions).
//!
//! Each action goes through `pick`, the highlighted row as
//! `ACTION:TARGET/SESSION/WINDOW`: ACTION is `go` (a tab), `task` (a row
//! with an open task), `resume` (an ended task), or an armed `archive`,
//! `ask` or `force-archive`; TARGET is `-` for this host, else the
//! hex-encoded host label. The picker stays open after each action,
//! showing its outcome. No key quits it: it's a tab, closed like any
//! other (cmd+w).

mod changes;
mod detail;
mod fed;
mod harness;
mod help;
mod history;
mod items;
mod mermaid;
mod model;
mod move_host;
mod preview;
mod projects;
mod question;
mod scrollback;
mod search;
mod snooze;
mod standalone;
mod usage;
mod work;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::io;
use std::sync::mpsc::{self as chan, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use model::{
    Link, Session, State, Tab, Task, Tone, WatchdogInfo, age, badges, chooser_links, failed_hosts,
    home_repo, in_folders, in_raw_folders, link, now, parse_rows, parse_tasks, resolve_folders,
    urgency, work_dir,
};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher};
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{DefaultTerminal, Frame};
use switchyard_core::commands::{self, SlashCommand};
use switchyard_core::item_actions::Action;
use switchyard_core::rex::log;
use switchyard_core::server::{self, Fields};
use switchyard_ui::Palette;
use switchyard_ui::chrome;
use switchyard_ui::draw::{self, delete_word, highlight, pill, str_width};
use switchyard_ui::fuzzy::score_fields;
use switchyard_ui::glyphs::{ICON_SEARCH, SPINNER, tick};
use switchyard_ui::popup;
use switchyard_ui::prompt_box::{self, PromptBox};
use switchyard_ui::protocol::{self, hex};
use switchyard_ui::toast::{self, Toast};

const ICON_SESSION: &str = "\u{f0bdf}"; // nf-md-console_line
const ICON_INBOX: &str = "\u{f0e27}"; // nf-md-inbox_full
const ICON_PIN: &str = "\u{f0403}"; // nf-md-pin
const ICON_SNOOZE: &str = "\u{f04b2}"; // nf-md-sleep
const ICON_SUSPEND: &str = "\u{f03e4}"; // nf-md-pause

pub(crate) use switchyard_ui::draw::cells;

/// A count as a float, for display and proportions: rounding only past
/// 2^53, which no token count, byte count or row count comes near.
// There is no lossless conversion from u64 to f64; this is the one place
// that accepts the rounding, rather than a cast at every use.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn approx(n: u64) -> f64 {
    n as f64
}

/// A non-negative cell count from a float, rounded to the nearest.
// Floats have no `TryFrom` into integers; `as` saturates (NaN and
// negatives become 0), which is the clamp wanted here.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn round_cells(x: f64) -> usize {
    x.round() as usize
}

/// A `width` by `height` box in the middle of `area`, which must hold it.
pub(crate) fn centered(area: Rect, width: u16, height: u16) -> Rect {
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// Dim the float behind a popup, all but the bottom border, which keeps
/// the popup's keys.
pub(crate) fn backdrop(f: &mut Frame, p: &Palette) {
    let mut area = f.area();
    area.height = area.height.saturating_sub(1);
    popup::backdrop(f, p, area);
}

/// Inbox's sections, in order: Pinned, agents by status (the empty string is
/// no known status), the tabs with no agent (quick float only), Snoozed
/// (which takes the scheduled agents too), Suspended (parked worktree tasks,
/// not in the quick float), then Orphans: worktrees no task owns (see core's
/// `orphans`), not in the quick float.
const SECTIONS: [&str; 11] = [
    "pinned",
    "blocked",
    "error",
    "done",
    "working",
    "idle",
    "",
    "tabs",
    "snoozed",
    "suspended",
    "orphaned",
];

/// How long a pin or snooze made here holds over deliveries that don't
/// have it yet (the registry is saved, but the data was read before).
const PENDING_TTL: Duration = Duration::from_secs(15);
/// How long rows hidden by a finished archive stay hidden if a task
/// unexpectedly remains open in subsequent reads.
const GONE_TTL: Duration = Duration::from_secs(15);
/// How long after a Work view launch Inbox waits for its row to highlight.
const LAUNCHED_TTL: Duration = Duration::from_secs(30);

/// How long a fed quick float waits for the config host to act on its pick
/// (see fed.rs) before saying it didn't.
const FED_ANSWER: Duration = Duration::from_secs(5);

/// The label cmd+i gives the picker's own tab (lua/switchyard/tab-picker.lua).
const PICKER_TAB: &str = "switchyard";

/// Whether the tabs have arrived.
enum Load {
    Waiting,
    Ready,
    Failed(String),
}

/// Whether the tasks have arrived.
enum Tasks {
    Waiting,
    /// With live status; their worktrees are still being checked.
    Live,
    Ready,
    /// The registry couldn't be read: tabs only.
    Failed,
}

/// The picker's views, picked with cmd+1-5 on the picker's tab.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Inbox,
    /// One project's open work items, to start a session from (see work.rs).
    Work,
    Usage,
    Archive,
    /// Full-text search across Atuin Threads (personal and work stores; see search.rs).
    Search,
}

impl View {
    /// Every view, in the frame's view strip's order.
    const ALL: [View; 5] = [
        View::Inbox,
        View::Work,
        View::Usage,
        View::Archive,
        View::Search,
    ];

    /// Its name in the frame's view strip.
    fn name(self) -> &'static str {
        match self {
            View::Inbox => "Inbox",
            View::Work => "Work",
            View::Usage => "Usage",
            View::Archive => "Archive",
            View::Search => "Search",
        }
    }

    /// `inbox` (or the older `all`), `work`, `usage`, `archive`, or `search`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "inbox" | "all" => Some(View::Inbox),
            "archive" => Some(View::Archive),
            "work" => Some(View::Work),
            "usage" => Some(View::Usage),
            "search" => Some(View::Search),
            _ => None,
        }
    }
}

/// The footer's hint for moving along the frame's view strip.
const VIEW_HINT: (&str, &str) = ("⌘1-5", "views");

/// Columns `spans` take.
fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| str_width(&s.content)).sum()
}

/// A session the Work view is starting (see `App::launch`).
struct Launching {
    url: String,
    name: String,
    rx: Receiver<Result<(String, String, String), String>>,
}

/// Rows hidden while a standalone archive or suspend runs in the background,
/// so a parent and its open descendants leave together instead of exploding
/// out into the list and disappearing one by one.
struct Gone {
    /// The row the action started on.
    root: Key,
    /// `root` plus any open descendants hidden alongside it when cascading.
    keys: HashSet<Key>,
    /// Whether the action cascades to open descendants (`archive`/`force-archive`).
    cascade: bool,
    /// Whether the finished archive kept at least one child (e.g. uncommitted
    /// changes), so not every key in `keys` will become ended.
    partial: bool,
    /// When the background action finished, bounding how long stale entries
    /// can stay hidden if a task unexpectedly remains open.
    finished: Option<Instant>,
    /// Whether a full tasks read, begun after the action ended, no longer lists
    /// the row(s) as open. The tab list can lag behind it, so the row(s) stay
    /// hidden until it drops their tabs too (see `settle_gone`).
    tasks_settled: bool,
}

/// Add every open task in `tasks` spawned from `seeds` (at any depth) to `out`.
fn collect_open_descendants(
    tasks: &[Task],
    seeds: impl IntoIterator<Item = String>,
    out: &mut HashSet<Key>,
) {
    let mut seen: HashSet<String> = HashSet::new();
    let mut todo: Vec<String> = seeds.into_iter().collect();
    while let Some(w) = todo.pop() {
        if w.is_empty() || !seen.insert(w.clone()) {
            continue;
        }
        for t in tasks
            .iter()
            .filter(|t| t.ended.is_none() && t.parent_window == w && !t.window_id.is_empty())
        {
            if t.window_id != w {
                out.insert((t.session_id.clone(), t.window_id.clone()));
                todo.push(t.window_id.clone());
            }
        }
    }
}

/// Which profile's rows to show; ctrl-o cycles through them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Profile {
    All,
    Personal,
    Work,
}

impl Profile {
    fn next(self) -> Self {
        match self {
            Profile::All => Profile::Personal,
            Profile::Personal => Profile::Work,
            Profile::Work => Profile::All,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Profile::All => "all",
            Profile::Personal => "personal",
            Profile::Work => "work",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Armed {
    No,
    Archive,
    Force,
    /// ctrl-c on a working agent: Enter presses Escape in its tab.
    Interrupt,
    /// ctrl-f on an open task: Enter suspends it (closes tab, keeps worktree).
    Suspend,
}

impl Armed {
    fn archives(self) -> bool {
        matches!(self, Armed::Archive | Armed::Force)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Item {
    /// A heading over a section of Inbox: `pinned`, `snoozed`, an agent
    /// status (the empty string means no known status), or `tabs` for the
    /// tabs with no agent (quick float only).
    Status(&'static str),
    Tab(usize),
    /// An archive row, or an open task with no listed tab.
    Task(usize),
}

/// Highlighted character positions: the name, the project column, and a
/// tab's folder.
#[derive(Default, Clone)]
struct Hits {
    name: Vec<usize>,
    second: Vec<usize>,
    dir: Vec<usize>,
}

/// Whether a row heads Inbox's bottom groups (Snoozed, Suspended, Orphans),
/// which wrapping passes over and the free space goes above.
fn bottom_heading(r: &Item) -> bool {
    matches!(r, Item::Status("snoozed" | "suspended" | "orphaned"))
}

/// Session and status rows are headers, not picks.
fn selectable(r: &Item) -> bool {
    matches!(r, Item::Tab(_) | Item::Task(_))
}

/// A row as the flat views draw it.
#[derive(Default)]
struct Flat<'a> {
    project: &'a str,
    name: &'a str,
    msg: &'a str,
    host: &'a str,
    state: &'a str,
    ended: Option<&'a str>,
    left: bool,
    work: bool,
    dirty: u64,
    active_layer: &'a str,
    since: u64,
    /// Linked work items, PRs first, and the branch's merge state.
    links: &'a [Link],
    merged: &'a str,
    /// When a snoozed task wakes; 0 when not snoozed.
    wake: u64,
    /// When a scheduled agent resumes; 0 when unknown (a background job).
    alarm: u64,
    /// Shown as `working` because a task it spawned, or one of theirs, is
    /// working while it waits at its prompt (see `kids_working`).
    waiting: bool,
    /// Active or exhausted server watchdog telemetry for an open task.
    watchdog: Option<&'a WatchdogInfo>,
}

type Key = (String, String);

/// One level of nesting from a spawner to one of its children.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    spawner: Item,
    /// Position of this branch among `spawner`'s listed children (0-based).
    index: usize,
    /// Whether this branch is `spawner`'s last listed child.
    last: bool,
}

/// A nested row's tree guides: the chain of steps from its root spawner
/// down to itself (`│ ` while an ancestor has siblings still to come, else
/// blanks, ending in `├╴` or `╰╴`).
#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct Guide {
    steps: Vec<Step>,
}

impl Guide {
    /// Width in terminal cells of this row's tree prefix (2 columns per level).
    fn width(&self) -> usize {
        self.steps.len() * 2
    }

    /// Plain text of the row's own line: `├╴` or `╰╴` after its ancestors'.
    #[cfg(test)]
    fn branch(&self) -> String {
        let mut out = String::with_capacity(self.steps.len() * 4);
        if let Some((own, ancestors)) = self.steps.split_last() {
            for s in ancestors {
                out.push_str(if s.last { "  " } else { "│ " });
            }
            out.push_str(if own.last { "╰╴" } else { "├╴" });
        }
        out
    }

    /// The child index `active` descends through under `spawner`, if any.
    fn target_for(active: Option<&Self>, spawner: Item) -> Option<usize> {
        active?
            .steps
            .iter()
            .find(|s| s.spawner == spawner)
            .map(|s| s.index)
    }

    /// Styled spans for the row's own line: ancestor stems plus `├╴` / `╰╴`,
    /// lighting segments that lie on the path from root to `active`.
    fn branch_spans(&self, active: Option<&Self>, dim: Style, lit: Style) -> Vec<Span<'static>> {
        let mut spans = Vec::with_capacity(self.steps.len() + 1);
        let Some((own, ancestors)) = self.steps.split_last() else {
            return spans;
        };
        for s in ancestors {
            if s.last {
                spans.push(Span::styled("  ", dim));
            } else {
                let on = Self::target_for(active, s.spawner).is_some_and(|t| t > s.index);
                spans.push(Span::styled("│ ", if on { lit } else { dim }));
            }
        }
        let target = Self::target_for(active, own.spawner);
        let trunk_on = target.is_some_and(|t| t >= own.index);
        let arm_on = target == Some(own.index);
        let corner = if own.last { "╰" } else { "├" };
        if trunk_on == arm_on {
            spans.push(Span::styled(
                format!("{corner}╴"),
                if trunk_on { lit } else { dim },
            ));
        } else {
            spans.push(Span::styled(corner, if trunk_on { lit } else { dim }));
            spans.push(Span::styled("╴", if arm_on { lit } else { dim }));
        }
        spans
    }

    /// Styled spans for the row's second line: each level's continuing stem
    /// (`│ ` while siblings follow, else blanks), lighting segments on the
    /// path to `active`.
    fn stem_spans(&self, active: Option<&Self>, dim: Style, lit: Style) -> Vec<Span<'static>> {
        let mut spans = Vec::with_capacity(self.steps.len());
        for s in &self.steps {
            if s.last {
                spans.push(Span::styled("  ", dim));
            } else {
                let on = Self::target_for(active, s.spawner).is_some_and(|t| t > s.index);
                spans.push(Span::styled("│ ", if on { lit } else { dim }));
            }
        }
        spans
    }
}

/// Push `item`'s children, and theirs in turn, each with its guide, when
/// `item` is `open`.
fn descend(
    item: Item,
    prefix: &[Step],
    children: &HashMap<Item, Vec<Item>>,
    open: &HashSet<Item>,
    rows: &mut Vec<Item>,
    tree: &mut HashMap<Item, Guide>,
) {
    let Some(kids) = children.get(&item).filter(|_| open.contains(&item)) else {
        return;
    };
    for (index, &kid) in kids.iter().enumerate() {
        let mut steps = Vec::with_capacity(prefix.len() + 1);
        steps.extend_from_slice(prefix);
        steps.push(Step {
            spawner: item,
            index,
            last: index + 1 == kids.len(),
        });
        let guide = Guide {
            steps: steps.clone(),
        };
        rows.push(kid);
        tree.insert(kid, guide);
        descend(kid, &steps, children, open, rows, tree);
    }
}

/// Break any cycle in `parent` (e.g. a reused window ID) by cutting each node
/// that can reach itself.
fn break_parent_cycles(parent: &mut HashMap<Item, Item>) {
    let looped: Vec<Item> = parent
        .keys()
        .copied()
        .filter(|&start| {
            let mut seen = HashSet::new();
            let mut at = start;
            while let Some(&up) = parent.get(&at) {
                if up == start || !seen.insert(up) {
                    return up == start;
                }
                at = up;
            }
            false
        })
        .collect();
    for item in looped {
        parent.remove(&item);
    }
}

/// Every row nested under `item`, at any depth.
fn descendants(item: Item, children: &HashMap<Item, Vec<Item>>) -> Vec<Item> {
    let mut found = Vec::new();
    let mut todo = vec![item];
    while let Some(at) = todo.pop() {
        for &kid in children.get(&at).into_iter().flatten() {
            found.push(kid);
            todo.push(kid);
        }
    }
    found
}

/// A spawner's rows nested under it: folded away (the default) or listed
/// under it (Right unfolds, Left folds; a search lists them all).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Fold {
    /// Its descendants, at every depth.
    rows: usize,
    /// Whether they are listed under it.
    open: bool,
    /// Show only the compact count (` ▸N`), not a live urgency breakdown
    /// (used in Archive where every descendant has already ended).
    compact: bool,
    /// Descendants by state, in urgency order.
    error: usize,
    blocked: usize,
    working: usize,
    scheduled: usize,
    done: usize,
    other: usize,
}

impl Fold {
    /// Build a compact count-only `Fold` (for ended Archive descendants).
    fn count(open: bool, rows: usize) -> Self {
        Self {
            rows,
            open,
            compact: true,
            ..Self::default()
        }
    }

    /// Build a `Fold` from a spawner's descendants' states.
    fn from_states<'a>(open: bool, states: impl IntoIterator<Item = &'a str>) -> Self {
        let mut fold = Self {
            open,
            ..Self::default()
        };
        for state in states {
            fold.rows += 1;
            match state {
                "error" => fold.error += 1,
                "blocked" => fold.blocked += 1,
                "working" => fold.working += 1,
                "scheduled" => fold.scheduled += 1,
                "done" => fold.done += 1,
                _ => fold.other += 1,
            }
        }
        fold
    }

    /// Plain text of the badge: ` ▾N` when open, ` ▸N` when compact, else a
    /// status breakdown (` ▸ ✗ 1  ● 1  ⠋ 2  ✓ 1`).
    fn badge(self, tick: usize) -> String {
        if self.open {
            return format!(" ▾{}", self.rows);
        }
        if self.compact {
            return format!(" ▸{}", self.rows);
        }
        let mut out = String::from(" ▸");
        let spin = SPINNER[tick % SPINNER.len()];
        let mut first = true;
        for (glyph, n) in [
            ("✗", self.error),
            ("●", self.blocked),
            (spin, self.working),
            ("◷", self.scheduled),
            ("✓", self.done),
            ("·", self.other),
        ] {
            if n > 0 {
                let sep = if first { " " } else { "  " };
                first = false;
                let _ = write!(out, "{sep}{glyph} {n}");
            }
        }
        out
    }

    /// Highest-urgency colour among folded descendants, for the compact
    /// fallback badge when the full breakdown won't fit.
    fn urgency_color(self, p: &Palette) -> Color {
        if self.error > 0 {
            p.love
        } else if self.blocked > 0 {
            p.gold
        } else if self.working > 0 {
            p.foam
        } else if self.scheduled > 0 {
            p.iris
        } else if self.done > 0 {
            p.pine
        } else {
            p.muted
        }
    }

    /// Styled spans for the badge: ` ▾N` when open; ` ▸N` when compact; when
    /// folded with live states, per-state colored counts if they fit in
    /// `max_width`, else an urgency-tinted ` ▸N`.
    fn spans(self, p: &Palette, bg: Color, tick: usize, max_width: usize) -> Vec<Span<'static>> {
        if self.open {
            return vec![Span::styled(
                format!(" ▾{}", self.rows),
                Style::new().fg(p.muted).bg(bg),
            )];
        }
        if self.compact {
            return vec![Span::styled(
                format!(" ▸{}", self.rows),
                Style::new().fg(p.subtle).bg(bg),
            )];
        }
        let full = self.badge(tick);
        if str_width(&full) <= max_width {
            let mut spans = vec![Span::styled(" ▸", Style::new().fg(p.muted).bg(bg))];
            let spin = SPINNER[tick % SPINNER.len()];
            let mut first = true;
            for (glyph, n, fg) in [
                ("✗", self.error, p.love),
                ("●", self.blocked, p.gold),
                (spin, self.working, p.foam),
                ("◷", self.scheduled, p.iris),
                ("✓", self.done, p.pine),
                ("·", self.other, p.muted),
            ] {
                if n > 0 {
                    let sep = if first { " " } else { "  " };
                    first = false;
                    spans.push(Span::styled(
                        format!("{sep}{glyph} {n}"),
                        Style::new().fg(fg).bg(bg),
                    ));
                }
            }
            return spans;
        }
        vec![Span::styled(
            format!(" ▸{}", self.rows),
            Style::new().fg(self.urgency_color(p)).bg(bg),
        )]
    }
}

/// The ctrl-z prompt: when to wake the highlighted task, typed (see
/// snooze.rs). Empty, it wakes a snoozed task.
struct Snooze {
    /// The task's tab, as (`session_id`, `window_id`), which stays highlighted.
    key: Key,
    label: String,
    /// The task's current snooze, 0 for none.
    current: u64,
    text: String,
    /// When the text says, or why it can't; Ok(0) wakes.
    until: Result<u64, String>,
}

impl Snooze {
    fn update(&mut self, now: u64) {
        self.until = match self.text.trim() {
            "" if self.current > now => Ok(0),
            text => snooze::parse(text, now),
        };
    }
}

/// The reply box, while it has focus: a message for the highlighted agent, typed in the
/// prompt box the new-session picker uses and kept in a prompt file, which
/// `switchyard task act message` sends.
struct Reply {
    /// The agent's tab, as (`session_id`, `window_id`), which stays highlighted.
    key: Key,
    label: String,
    prompt: PromptBox,
    /// Where Up and Down have stepped to in the session's earlier messages.
    history: history::History,
    /// The suggestion Tab or Right took into the box, which Tab may leave
    /// while the box still holds it unedited: it shows again as ghost text.
    taken: Option<String>,
}

/// Text rows the reply box grows between; longer messages scroll.
const REPLY_MIN_ROWS: u16 = 2;
const REPLY_MAX_ROWS: u16 = 6;

/// The narrowest content Inbox splits into the sidebar and the highlighted
/// row, and the sidebar's width range (three tenths of the content).
const SIDEBAR_MIN_WIDTH: u16 = 90;
const SIDEBAR_MIN: u16 = 30;
const SIDEBAR_MAX: u16 = 46;

/// Lines a tab or task takes in the sidebar.
const SIDE_ROW_LINES: usize = 2;

/// Lines of status message the right side's header shows at most.
const DETAIL_MSG_ROWS: usize = 3;

/// Work item titles the right side's header shows at most, one a line.
const DETAIL_LINK_ROWS: usize = 3;

/// A task's links whose titles the right side's header shows.
fn titled(links: &[Link]) -> impl Iterator<Item = &Link> {
    links
        .iter()
        .filter(|l| !l.title.is_empty())
        .take(DETAIL_LINK_ROWS)
}

/// The Archive's fixed right-side columns, so every row's work items, host
/// and outcome line up under the headers: the work items column (badges
/// and any dirty count, with their gap), the widest host name, and the age
/// column (with its leading space).
#[derive(Clone, Copy)]
struct RightCols {
    links: usize,
    host: usize,
    when: usize,
}

/// The Archive's column headers over the right side `cols` lays out, as
/// wide as each row's.
fn right_header(cols: RightCols) -> String {
    let RightCols { links, host, when } = cols;
    let links = if links == 0 {
        String::new()
    } else {
        format!("{:<links$}", "work items")
    };
    format!(
        "{links} {:<host$}   {:>9}{:>when$} ",
        "host", "outcome", "age"
    )
}

/// Lines drawn under scrollback's cursor, selection and search in `text`
/// (within `screen`, which holds the scrollbar), moving it to suit them.
pub(crate) fn draw_scrollback(
    f: &mut Frame,
    p: &Palette,
    screen: Rect,
    text: Rect,
    lines: &[Line<'static>],
    sb: &mut scrollback::Scrollback,
) {
    let h = text.height as usize;
    sb.sync(lines.len(), h);
    sb.width = text.width;
    let sel = sb.selection().filter(|_| sb.linewise());
    let width = |i: usize| {
        lines
            .get(i)
            .map_or(0, |l| scrollback::line_text(l).chars().count())
    };
    let chars = sb.text_selection(width(sb.cursor));
    let query = sb.query();
    let lit = Style::new().fg(p.base).bg(p.gold);
    let picked = Style::new().bg(p.hl_med);
    let block = Style::new().fg(p.base).bg(p.text);
    let end = lines.len().min(sb.top + h);
    let shown: Vec<Line> = (sb.top..end)
        .map(|i| {
            let mut line = lines[i].clone();
            let text = scrollback::line_text(&line);
            if let Some(q) = query {
                let at = scrollback::matches(&text, q);
                line = scrollback::mark(line, &at, lit);
            }
            if let Some(((l0, c0), (l1, c1))) = chars
                && (l0..=l1).contains(&i)
            {
                let len = text.chars().count();
                let from = if i == l0 { c0 } else { 0 };
                let to = if i == l1 { (c1 + 1).min(len) } else { len };
                line = scrollback::mark(line, &[(from, to)], picked);
            }
            if i == sb.cursor {
                let c = sb.col_on(&text);
                line = scrollback::mark(line, &[(c, c + 1)], block);
            }
            let bg = if sel.is_some_and(|(a, b)| (a..=b).contains(&i)) {
                Some(p.hl_med)
            } else if i == sb.cursor {
                Some(p.overlay)
            } else {
                None
            };
            match bg {
                Some(bg) => line.style(Style::new().bg(bg)),
                None => line,
            }
        })
        .collect();
    f.render_widget(Paragraph::new(shown), text);
    // A bar in the margin marks the cursor's line, which a
    // fill alone barely sets apart.
    if let Some(row) = sb
        .cursor
        .checked_sub(sb.top)
        .and_then(|r| u16::try_from(r).ok())
        && row < text.height
        && text.width > 0
    {
        let cell = &mut f.buffer_mut()[(text.x, text.y + row)];
        if cell.symbol() == " " {
            cell.set_symbol("▌").set_fg(p.iris);
        }
    }
    if lines.len() > h {
        draw::scrollbar(f, p, screen, sb.top, lines.len());
    }
}

/// Anchors captured before re-wrapping the transcript at a new width.
#[derive(Default)]
struct TranscriptAnchors {
    remap_sb: bool,
    old_cursor: usize,
    cursor: Option<preview::Anchor>,
    selection: Option<preview::Anchor>,
    skip: Option<preview::Anchor>,
}

impl TranscriptAnchors {
    fn capture(
        pv: &mut preview::Preview,
        sb: Option<&scrollback::Scrollback>,
        scroll: (usize, u16),
        old_h: usize,
        new_w: u16,
        p: &Palette,
    ) -> Self {
        let mut out = Self::default();
        if let Some(sb) = sb {
            if sb.width == 0 || sb.width == new_w {
                return out;
            }
            out.remap_sb = true;
            out.old_cursor = sb.cursor;
            if sb.at_bottom() && sb.anchor.is_none() {
                return out;
            }
            if pv.lines(sb.width, p).is_err() {
                return out;
            }
            let cursor_idx = (!sb.at_bottom()).then_some(sb.cursor);
            let sel_idx = sb.anchor.map(|a| a.line);
            out.cursor = cursor_idx.and_then(|i| pv.anchor_drawn(i));
            out.selection = sel_idx.and_then(|i| pv.anchor_drawn(i));
            return out;
        }
        let (back, old_w) = scroll;
        if back == 0 || old_w == 0 || old_w == new_w {
            return out;
        }
        let Ok(old_base) = pv.lines(old_w, p) else {
            return out;
        };
        let old_skip = old_base.len().saturating_sub(old_h).saturating_sub(back);
        out.skip = pv.anchor_drawn(old_skip);
        out
    }

    fn apply(
        &self,
        pv: &preview::Preview,
        total: usize,
        text: Rect,
        sb: Option<&mut scrollback::Scrollback>,
        scroll_back: &mut usize,
    ) {
        let h = text.height as usize;
        if let Some(sb) = sb {
            if self.remap_sb {
                sb.remap(text.width, total, h, |old| {
                    let anchor = if old == self.old_cursor {
                        self.cursor.as_ref()
                    } else {
                        self.selection.as_ref()
                    };
                    anchor.map_or(old, |a| pv.resolve(a).unwrap_or(0))
                });
            }
            return;
        }
        if let Some(a) = &self.skip {
            let new_skip = pv.resolve(a).unwrap_or(0);
            let new_top = total.saturating_sub(h);
            *scroll_back = new_top.saturating_sub(new_skip);
        }
    }
}

/// Anchors captured before re-wrapping `Changes` (`Diff`/`Commits`) at a new width.
#[derive(Default)]
struct ChangesAnchors {
    remap_sb: bool,
    old_cursor: usize,
    cursor: Option<scrollback::ContentAnchor>,
    selection: Option<scrollback::ContentAnchor>,
    top: Option<scrollback::ContentAnchor>,
}

impl ChangesAnchors {
    fn capture(
        ch: &mut changes::Changes,
        lens: changes::Lens,
        now: u64,
        sb: Option<&scrollback::Scrollback>,
        changes_top: (usize, u16),
        new_w: u16,
        p: &Palette,
    ) -> Self {
        let mut out = Self::default();
        if let Some(sb) = sb {
            if sb.width == 0 || sb.width == new_w {
                return out;
            }
            out.remap_sb = true;
            out.old_cursor = sb.cursor;
            if lens == changes::Lens::Commits || (sb.at_bottom() && sb.anchor.is_none()) {
                return out;
            }
            let Ok(old_lines) = ch.lines(lens, sb.width, now, p) else {
                return out;
            };
            if !sb.at_bottom() {
                out.cursor = Some(scrollback::ContentAnchor::capture(old_lines, sb.cursor, 0));
            }
            if let Some(a) = sb.anchor {
                out.selection = Some(scrollback::ContentAnchor::capture(old_lines, a.line, 0));
            }
            return out;
        }
        let (top, old_w) = changes_top;
        if lens == changes::Lens::Commits || top == 0 || old_w == 0 || old_w == new_w {
            return out;
        }
        if let Ok(old_lines) = ch.lines(lens, old_w, now, p) {
            out.top = Some(scrollback::ContentAnchor::capture(old_lines, top, 0));
        }
        out
    }

    fn apply(
        &self,
        lines: &[Line<'static>],
        text: Rect,
        sb: Option<&mut scrollback::Scrollback>,
        top: &mut usize,
        width: &mut u16,
    ) {
        if let Some(sb) = sb {
            if self.remap_sb {
                sb.remap(text.width, lines.len(), text.height as usize, |old| {
                    let anchor = if old == self.old_cursor {
                        self.cursor
                    } else {
                        self.selection
                    };
                    anchor.map_or(old, |a| a.resolve(lines, 0))
                });
            }
            return;
        }
        if let Some(a) = self.top {
            *top = a.resolve(lines, 0);
        }
        *width = text.width;
    }
}

/// How wide a row's work-item badges may be in a list `width` wide.
fn badge_budget(width: u16) -> usize {
    (width as usize / 3).clamp(16, 48)
}

/// The harness session ID a log is named for: Claude names its logs
/// `ID.jsonl`, Pi `TIMESTAMP_ID.jsonl`.
fn log_session_id(log: &str) -> &str {
    let name = log.rsplit('/').next().unwrap_or(log);
    let stem = name.strip_suffix(".jsonl").unwrap_or(name);
    stem.rsplit_once('_').map_or(stem, |(_, id)| id)
}

/// The help float's sections for the transcript, scrollback and the
/// floats, which say the same whatever is highlighted.
fn help_float_sections() -> Vec<help::Section> {
    use help::Section;
    let mut sections = vec![
        Section::new(
            "Transcript",
            &[
                ("⌃V", "scroll back"),
                ("⇧↑ ⇧PgUp", "scroll back from here"),
                ("⌃L", "the task's diff, commits, then back"),
                ("⌃U ⌃D", "scroll back, half a page"),
                ("⌃Y", "host, session ID and log path to the clipboard"),
                ("⇥", "message the agent"),
            ],
        ),
        Section::new(
            "Scrollback",
            &[
                ("j k ↑↓", "move a line"),
                ("⌃D ⌃U", "half a page"),
                ("⌃F ⌃B PgDn PgUp", "a page"),
                ("{ }", "previous, next blank line"),
                ("[ ]", "previous, next file in a diff, or comment"),
                ("⏎ on a listed file", "go to its patch"),
                ("g G Home End", "top, bottom"),
                ("/ ?", "search forward, back"),
                ("n N", "next, previous match"),
                ("h l ← →", "move a char"),
                ("w b e", "next word, word start, word end"),
                ("W B E", "the same by blank-separated WORDs"),
                ("0 ^ $", "line start, first non-blank, line end"),
                ("f F t T", "to, or just before, a char on the line"),
                ("; ,", "repeat that find, either way"),
                ("count", "repeat a motion, as 3w (NG: line N)"),
                ("v", "select text (again: drop it)"),
                ("V Space", "select lines (again: drop them)"),
                ("iw aw i\" i( …", "select a word, quote, brackets"),
                ("y", "copy the selection, then reply"),
                ("y + motion", "copy what it covers: yw ye y$ yiw yt)"),
                ("yy Y ⏎", "copy the line, then reply"),
                ("esc", "drop y, selection, search, then leave"),
                ("q ⌃C ⌃V", "leave"),
                ("⇥", "leave for the reply box"),
                ("⌃J ⌃K", "leave for the list, next or previous"),
                ("⌃S", "collapse or expand the sidebar"),
            ],
        ),
    ];
    sections.extend(help_popup_sections());
    sections
}

/// The help float's sections for the reply box and modal popups.
fn help_popup_sections() -> Vec<help::Section> {
    use help::Section;
    vec![
        Section::new(
            "Reply box",
            &[
                ("⏎", "send (empty: Claude's suggestion)"),
                ("⇥ →", "take Claude's suggestion"),
                ("⌥⏎ ⇧⏎", "new line"),
                ("↑↓", "earlier messages, at the first or last line"),
                ("⇧↑↓ PgUp PgDn", "scroll the transcript"),
                ("⌃V", "scroll back, then back here"),
                ("⌃J ⌃K", "leave for the list, next or previous"),
                ("⌃U ⌃D", "leave for scrollback, half a page"),
                ("⌃X", "leave and arm an archive"),
                ("⌃G", "edit in the editor"),
                ("⌃S", "collapse or expand the sidebar"),
                ("⌃C", "clear, then leave"),
                ("esc", "leave"),
            ],
        ),
        Section::new(
            "Question card",
            &[
                ("↑↓ j k ⌃P ⌃N", "move between options"),
                ("1-9", "pick option (or toggle in multi-select)"),
                ("space", "toggle option in multi-select, or open write-in"),
                ("⏎", "advance, submit, or open write-in"),
                ("← → h l", "previous, next question"),
                ("s", "skip the question (asks first)"),
                ("⇧↑↓ PgUp PgDn", "scroll the transcript"),
                ("⌃V", "scroll back, then back here"),
                ("⌃J ⌃K", "leave for the list, next or previous"),
                ("⌃U ⌃D", "leave for scrollback, half a page"),
                ("⌃X", "leave and arm an archive"),
                ("⌃S", "collapse or expand the sidebar"),
                ("esc ⇥", "leave, keeping your draft"),
            ],
        ),
        Section::new(
            "Snooze prompt",
            &[
                ("⏎", "snooze (empty: wake)"),
                ("⌃U", "clear"),
                ("esc", "cancel"),
            ],
        ),
        Section::new(
            "Work items",
            &[
                ("⏎ o", "open in the browser"),
                ("v", "read description and comments here"),
                ("j k ␣ b g G", "scroll the reader; esc q back"),
                ("c", "comment on a card, issue or PR (asks first)"),
                ("⌥⏎", "new line in a comment"),
                ("x", "close a card or issue (asks first)"),
                ("n", "move a card to Not Now (asks first)"),
                ("r", "mark a draft PR ready (asks first)"),
                ("⏎ y", "confirm; other keys go back"),
                ("↑↓ j k", "move"),
                ("esc ⌃B", "dismiss"),
            ],
        ),
        Section::new(
            "Switch harness",
            &[
                ("⏎", "continue in highlighted harness/model (asks first)"),
                ("⏎ y", "confirm; other keys go back"),
                ("↑↓ j k", "choose"),
                ("esc ⌃E", "dismiss"),
            ],
        ),
        Section::new(
            "Move host",
            &[
                ("⏎", "move task to highlighted host or auto (asks first)"),
                ("⏎ y", "confirm; other keys go back"),
                ("↑↓ j k", "choose"),
                ("esc ⌃H", "dismiss"),
            ],
        ),
        Section::new(
            "This float",
            &[
                ("/", "filter"),
                ("⌃U", "clear the filter"),
                ("j k ↑↓", "scroll"),
                ("esc q", "close"),
            ],
        ),
    ]
}

// ---------------------------------------------------------------- app

// The picker's whole state: its flags (follow, kept, expanded, sidebar,
// quick, ...) are independent toggles of separate features, not states of
// one machine, so folding them into enums would only obscure them.
#[allow(clippy::struct_excessive_bools)]
struct App {
    p: Palette,
    sessions: Vec<Session>,
    tabs: Vec<Tab>,
    tasks: Vec<Task>,
    /// The tab the picker opened from, as (`session_id`, `window_id`); the
    /// selection follows it until John moves.
    current: Key,
    follow: bool,
    view: View,
    profile: Profile,
    /// In the archive, hide the tasks an archive ended (ctrl-f).
    kept: bool,
    /// In the archive, show only primary sessions, hiding tasks spawned by
    /// another agent or callback (default; ctrl-s toggles showing them).
    primary_only: bool,
    /// In the archive, a `g` was typed outside search: another jumps to
    /// the first row, as vim's `gg` does.
    g_typed: bool,
    /// In the archive, only this project's tasks (chosen with Tab); None
    /// lists all.
    project: Option<String>,
    /// The Archive's open project chooser; Enter picks, Escape closes it.
    projects: Option<projects::Chooser>,
    query: String,
    /// Whether `/` has focused the search box, so letters type into it;
    /// Escape or Enter leaves it. The quick float is always searching.
    searching: bool,
    matcher: Matcher,
    rows: Vec<Item>,
    hits: HashMap<Item, Hits>,
    /// Inbox rows nested under the agent that spawned them (see `nest`),
    /// with the tree guides they are drawn with.
    tree: HashMap<Item, Guide>,
    /// Each Inbox row with rows nested under it: how many, folded or not
    /// (see `Fold`).
    folds: HashMap<Item, Fold>,
    /// The spawners whose children John unfolded (Right); the rest fold
    /// theirs away, so ctrl-j and ctrl-k pass over them.
    unfolded: HashSet<Key>,
    selected: Option<usize>,
    offset: usize,
    /// What ctrl-x has armed for the selected task; Enter confirms it.
    armed: Armed,
    /// The open ctrl-b work items float (see items.rs).
    items: Option<items::Items>,
    /// The open ctrl-e switch-harness float (see harness.rs).
    harness: Option<harness::Chooser>,
    /// The open ctrl-h move-host float (see `move_host.rs`).
    move_host: Option<move_host::Chooser>,
    /// The open ctrl-z snooze prompt; Enter snoozes, Escape closes it.
    snooze: Option<Snooze>,
    /// The reply box while Tab has moved into it; Enter sends, Escape
    /// leaves it. Unfocused, it is drawn from `idle`.
    reply: Option<Reply>,
    /// The interactive question card while Tab has focused a pending `agy`
    /// `ask_question` prompt.
    question: Option<question::QuestionCard>,
    /// Unsubmitted question drafts, by agent, kept when leaving the card.
    question_drafts: HashMap<Key, question::QuestionCard>,
    /// The reply box as drawn while it doesn't have focus.
    idle: PromptBox,
    /// Messages typed into the reply box but neither sent nor cleared, by
    /// agent: leaving the box (Escape, scrollback, the list) keeps them, and
    /// it opens on them again.
    drafts: HashMap<Key, String>,
    /// Each agent's slash commands, by where it runs, once the reply box
    /// has been on it (None while they're being fetched), and the
    /// fetches' results.
    commands: HashMap<preview::Agent, Option<Vec<SlashCommand>>>,
    commands_tx: Sender<(preview::Agent, Result<Vec<SlashCommand>, String>)>,
    commands_rx: Receiver<(preview::Agent, Result<Vec<SlashCommand>, String>)>,
    /// Where the focused reply box was last drawn, and within what, for its
    /// slash-command menu.
    reply_card: Option<(Rect, Rect)>,
    /// Smooth prompt-box corners, when the terminal does kitty graphics, and
    /// the cell size they were drawn at, to draw them again after an editor.
    corners: Option<chrome::Corners>,
    cell: Option<chrome::CellSize>,
    /// Whether ctrl-g asked for the reply box's message in `$EDITOR`.
    edit_requested: bool,
    /// Pins and snoozes made here, by (host, `window_id)`: (pinned,
    /// `snoozed_until`, when), kept over deliveries until they agree.
    pending: HashMap<Key, (bool, u64, Instant)>,
    list_area: Rect,
    started: Instant,
    now: u64,
    load: Load,
    /// Hosts whose tabs the last rows lack or have from earlier.
    failed: Vec<String>,
    tasks_load: Tasks,
    /// The last standalone action's outcome, refusal, or in-progress status,
    /// shown as a floating toast notification in the top-right corner so it
    /// never blocks the footer's keybind hints.
    note: Option<Toast>,
    /// Sequence id of the last server-broadcast alert shown as a toast, so
    /// repeated snapshots don't re-pop the same alert.
    seen_alert: Option<u64>,
    /// The picker's data, as pastes (see `standalone::Feed`).
    feed: Option<standalone::Feed>,
    /// A standalone archive running on its own thread, so the picker stays
    /// live meanwhile; its outcome becomes the note.
    archiving: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// The row(s) a standalone archive or suspend is taking away, by their
    /// (session, window) keys: left out of the lists from the moment John
    /// asks, so a parent and its open descendants go at once rather than
    /// exploding out and vanishing one by one. Cleared by the first full read
    /// once the action has ended and settled (see `deliver`).
    gone: Option<Gone>,
    usage: usage::Usage,
    /// The Work view (see work.rs).
    work: work::Work,
    /// The Search view (ctrl-q / cmd+5; see search.rs).
    search: search::Search,
    /// The view open before ctrl-q entered Search, so ctrl-q toggles back.
    before_search: View,
    /// Sessions the Work view is starting: the item's URL and name, and
    /// the launch's outcome to come.
    launching: Vec<Launching>,
    /// A session the Work view started, to highlight in Inbox once its
    /// row is listed, and when it started.
    launched: Option<(Key, Instant)>,
    /// The last pane capture (see preview.rs), shown while its row is
    /// highlighted.
    preview: Option<preview::Preview>,
    /// The pane a standalone picker last asked its feed to capture.
    asked: Option<preview::Pane>,
    /// What the preview shows of the highlighted agent (ctrl-l).
    lens: changes::Lens,
    /// The last changes fetched (see changes.rs), shown while their row is
    /// highlighted and a lens other than the transcript is on.
    changes: Option<changes::Changes>,
    /// The tab a standalone picker last asked its feed for changes of.
    asked_changes: Option<preview::Pane>,
    /// Whether the feed knows Usage is shown.
    asked_usage: bool,
    /// The first line of the changes shown, from the top, the tab and
    /// lens that is for, and the width in columns it was last drawn at.
    changes_top: (usize, Option<(preview::Pane, changes::Lens)>, u16),
    /// The preview fills the picker (ctrl-s), for reading: with the
    /// sidebar, it is collapsed.
    expanded: bool,
    /// Inbox is drawn as the sidebar and the highlighted row (see
    /// `draw_split`), as of the last frame.
    sidebar: bool,
    /// How far the preview is scrolled back from its bottom, in lines,
    /// the pane that is for, and the width in columns it was last drawn at.
    scroll: (usize, Option<preview::Pane>, u16),
    /// Scrollback over the transcript (ctrl-v; see scrollback.rs), while
    /// it has the keys.
    scrollback: Option<scrollback::Scrollback>,
    /// The transcript's text area as last drawn, which scrollback moves in.
    transcript: Rect,
    /// Text scrollback copied, for the run loop to send to the clipboard.
    copied: Option<String>,
    /// The keys float (`?` or F1; see help.rs), over everything else.
    help: Option<help::Help>,
    /// The cmd+k quick jump float (`--quick`): Inbox's list alone, which
    /// Enter jumps from and Escape closes, quitting either way.
    quick: bool,
    /// A quick float on a host other than the config host, which feeds it
    /// and acts on its picks (see fed.rs): it fetches nothing itself.
    fed: bool,
    /// When a fed float reported its pick, until the config host answers.
    fed_pick: Option<Instant>,
    /// The config host answered a fed float's pick: quit.
    quit: bool,
    /// Folders the Inbox leaves out (`[inbox] exclude`), resolved.
    excluded: Vec<std::path::PathBuf>,
    /// The same folders as written, for tabs on other hosts.
    excluded_raw: Vec<String>,
    /// The config's `[harnesses_off]`, which ctrl-e leaves out.
    harnesses_off: switchyard_core::config::HarnessesOff,
    /// Queued `(pick, dir, rex_direction)` from a `rex-data:split` paste.
    pending_split: Option<(String, String, &'static str)>,
}

impl App {
    fn new(current: Key, view: View) -> Self {
        let (commands_tx, commands_rx) = chan::channel();
        App {
            p: Palette::load(),
            sessions: Vec::new(),
            tabs: Vec::new(),
            tasks: Vec::new(),
            current,
            follow: true,
            view,
            profile: Profile::All,
            kept: false,
            primary_only: true,
            g_typed: false,
            project: None,
            projects: None,
            query: String::new(),
            searching: false,
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            rows: Vec::new(),
            hits: HashMap::new(),
            tree: HashMap::new(),
            folds: HashMap::new(),
            unfolded: HashSet::new(),
            selected: None,
            offset: 0,
            armed: Armed::No,
            items: None,
            harness: None,
            move_host: None,
            snooze: None,
            reply: None,
            question: None,
            question_drafts: HashMap::new(),
            idle: PromptBox::new(),
            drafts: HashMap::new(),
            commands: HashMap::new(),
            commands_tx,
            commands_rx,
            reply_card: None,
            corners: None,
            cell: None,
            edit_requested: false,
            excluded: Vec::new(),
            excluded_raw: Vec::new(),
            harnesses_off: switchyard_core::config::HarnessesOff::default(),
            pending: HashMap::new(),
            list_area: Rect::default(),
            started: Instant::now(),
            now: now(),
            load: Load::Waiting,
            failed: Vec::new(),
            tasks_load: Tasks::Waiting,
            note: None,
            seen_alert: None,
            feed: None,
            archiving: None,
            gone: None,
            usage: usage::Usage::default(),
            work: work::Work::default(),
            search: search::Search::new(view == View::Search),
            before_search: View::Inbox,
            launching: Vec::new(),
            launched: None,
            preview: None,
            asked: None,
            lens: changes::Lens::Transcript,
            changes: None,
            asked_changes: None,
            asked_usage: false,
            changes_top: (0, None, 0),
            scroll: (0, None, 0),
            scrollback: None,
            transcript: Rect::default(),
            copied: None,
            help: None,
            expanded: false,
            sidebar: false,
            quick: false,
            fed: false,
            fed_pick: None,
            quit: false,
            pending_split: None,
        }
    }

    // ------------------------------------------------------------ data

    /// A bracketed paste: tabs, tasks, or a failure to get either.
    fn paste(&mut self, text: &str) {
        let Some((kind, body)) = protocol::data(text) else {
            // Anything else John pasted goes into a comment being typed, the
            // transcript search bar, or the reply box, if open.
            if self.items.as_mut().is_some_and(|i| i.paste(text)) {
                return;
            }
            if self.view == View::Search && self.search.paste(text) {
                return;
            }
            if self.question.as_mut().is_some_and(|q| q.paste(text)) {
                return;
            }
            if let Some(r) = &mut self.reply {
                r.prompt.paste(text);
            }
            return;
        };
        match kind {
            "rows" => {
                let (sessions, tabs) = parse_rows(body);
                let failed = failed_hosts(body);
                self.deliver(|app| {
                    app.sessions = sessions;
                    app.tabs = tabs;
                    app.failed = failed;
                    app.load = Load::Ready;
                    app.settle_gone();
                });
            }
            "error" => self.load = Load::Failed(body.trim().to_string()),
            // The worktree check can't come before the live tasks it improves on.
            "live" if matches!(self.tasks_load, Tasks::Ready) => {}
            "live" | "tasks" => match parse_tasks(body) {
                Ok(tasks) => {
                    let next = if kind == "live" {
                        Tasks::Live
                    } else {
                        Tasks::Ready
                    };
                    // Only the full read, begun after the archive ended, can
                    // settle the row: the live read, and any read begun
                    // before the archive, still lists the task as open.
                    let settled =
                        kind == "tasks" && self.archiving.is_none() && !self.gone_open(&tasks);
                    self.deliver(|app| {
                        app.tasks = tasks;
                        app.tasks_load = next;
                        if settled {
                            if let Some(gone) = &mut app.gone {
                                gone.tasks_settled = true;
                            }
                            app.settle_gone();
                        } else if app.archiving.is_some()
                            && let Some(gone) = &mut app.gone
                            && gone.cascade
                        {
                            let seeds: Vec<String> =
                                gone.keys.iter().map(|(_, w)| w.clone()).collect();
                            collect_open_descendants(&app.tasks, seeds, &mut gone.keys);
                        }
                    });
                }
                Err(_) => self.tasks_failed(),
            },
            "tasks-error" => self.tasks_failed(),
            "usage" => self.usage.paste(body),
            "usage-error" => self.usage.error = Some(body.trim().to_string()),
            "preview" => self.preview = preview::parse(body).or(self.preview.take()),
            "changes" => self.changes = changes::parse(body).or(self.changes.take()),
            "current" => self.set_current(body),
            // cmd+1-4 on the picker's tab (see lua/switchyard/tab-picker.lua).
            "view" if !self.quick => {
                if let Some(view) = View::parse(body.trim()) {
                    self.set_view(view);
                }
            }
            "split" if !self.quick => {
                let direction = match body.trim() {
                    "right" => "right",
                    "down" => "below",
                    _ => return,
                };
                match self.split_target() {
                    Some((pick, dir)) => self.pending_split = Some((pick, dir, direction)),
                    None => self.note = Some(Toast::error("nothing splittable highlighted")),
                }
            }
            // A fed float's pick: done, or why not (see fed.rs).
            "quit" if self.fed => self.quit = true,
            "note" if self.fed => {
                self.fed_pick = None;
                protocol::clear_title();
                self.note = Some(Toast::error(body.trim()));
            }
            // Server-broadcast alerts (e.g. autoname harness failures).
            "alert" if !self.quick => {
                if let Some((id, text)) = body.trim().split_once('\t')
                    && let Ok(id) = id.parse::<u64>()
                    && self.seen_alert.is_none_or(|seen| id > seen)
                {
                    self.seen_alert = Some(id);
                    let text = text.trim();
                    if !text.is_empty() {
                        self.note = Some(Toast::error(text));
                    }
                }
            }
            _ => {}
        }
    }

    /// cmd+i came from the tab `current` (SESSION/WINDOW): highlight it, as
    /// a fresh picker would, unless a prompt is open over another row.
    /// Without a tab, just clear the search, keeping the highlighted row.
    fn set_current(&mut self, current: &str) {
        let current = current.trim();
        if current.is_empty() {
            if self.projects.is_none()
                && self.items.is_none()
                && self.harness.is_none()
                && self.move_host.is_none()
                && self.snooze.is_none()
                && self.reply.is_none()
                && self.question.is_none()
            {
                self.clear_search();
            }
            return;
        }
        let (s, w) = current.split_once('/').unwrap_or((current, ""));
        self.current = (s.to_string(), w.to_string());
        if self.projects.is_some()
            || self.items.is_some()
            || self.harness.is_some()
            || self.move_host.is_some()
            || self.snooze.is_some()
            || self.reply.is_some()
            || self.question.is_some()
        {
            return;
        }
        self.follow = true;
        self.query.clear();
        self.searching = false;
        // cmd+i shows Inbox, where the tab is a row: from Archive or Usage,
        // switch there first, or the highlight lands on nothing visible.
        self.set_view(View::Inbox);
        self.refilter_to(Some(self.current.clone()));
    }

    /// Empty and leave the search, keeping the highlighted row.
    fn clear_search(&mut self) {
        self.searching = false;
        if !self.query.is_empty() {
            self.query.clear();
            self.refilter();
        }
    }

    fn split_target(&self) -> Option<(String, String)> {
        if self.view != View::Inbox || self.selected_task().is_some_and(|t| t.ended.is_some()) {
            return None;
        }
        let pick = self.pick();
        if pick.is_empty() {
            return None;
        }
        let dir = self
            .selected_task()
            .map(|t| t.worktree.as_str())
            .filter(|d| !d.is_empty())
            .or_else(|| match self.selected_item()? {
                Item::Tab(t) => Some(self.tabs[t].dir.as_str()).filter(|d| !d.is_empty()),
                _ => None,
            })?;
        Some((pick, dir.to_string()))
    }

    /// Before any tasks, show tabs only; after, keep them (only their
    /// worktree check failed).
    fn tasks_failed(&mut self) {
        self.tasks_load = match self.tasks_load {
            Tasks::Waiting | Tasks::Failed => Tasks::Failed,
            _ => Tasks::Ready,
        };
    }

    /// Take new data, keeping the highlighted row and what ctrl-x armed for it.
    fn deliver(&mut self, take: impl FnOnce(&mut App)) {
        let keep = self.selected_key();
        let armed = self.armed;
        take(self);
        self.apply_pending();
        link(&mut self.tabs, &self.sessions, &mut self.tasks);
        let want = if self.follow {
            Some(self.current.clone())
        } else {
            keep.clone()
        };
        self.refilter_to(want.clone());
        // Following the current tab that isn't shown yet: keep the old row.
        if self.follow && self.selected_key() != want {
            self.select_key(keep.clone());
        }
        self.armed = if self.selected_key() == keep && self.can_arm(armed) {
            armed
        } else {
            Armed::No
        };
        // The snooze prompt goes with its task.
        if self
            .snooze
            .as_ref()
            .is_some_and(|z| self.selected_key().as_ref() != Some(&z.key))
        {
            self.snooze = None;
        }
        // As does the work items float.
        if self
            .items
            .as_ref()
            .is_some_and(|i| self.selected_key().as_ref() != Some(&i.key))
        {
            self.items = None;
        }
        // As does the switch-harness float.
        if self
            .harness
            .as_ref()
            .is_some_and(|h| self.selected_key().as_ref() != Some(&h.key))
        {
            self.harness = None;
        }
        // As does the move-host float.
        if self
            .move_host
            .as_ref()
            .is_some_and(|m| self.selected_key().as_ref() != Some(&m.key))
        {
            self.move_host = None;
        }
        // The reply box stays on its agent, closing only when it's gone.
        if let Some(key) = self.reply.as_ref().map(|r| r.key.clone())
            && self.selected_key().as_ref() != Some(&key)
        {
            self.select_key(Some(key.clone()));
            if self.selected_key().as_ref() != Some(&key) {
                self.close_reply();
            }
        }
        // The question card stays on its agent while it's still blocked.
        if let Some(key) = self.question.as_ref().map(|q| q.key.clone()) {
            if self.selected_key().as_ref() != Some(&key) {
                self.select_key(Some(key.clone()));
            }
            let still_blocked = self.selected_key().as_ref() == Some(&key)
                && self
                    .selected_item()
                    .is_some_and(|i| self.flat(i).state == "blocked");
            if !still_blocked {
                self.close_question(false);
            }
        }
        self.focus_launched();
    }

    /// Highlight the session the Work view started, once Inbox lists it.
    /// Leaving Inbox gives up on it, as does its row not showing in time;
    /// an open prompt or float keeps its row until it closes.
    fn focus_launched(&mut self) {
        let Some((key, at)) = self.launched.clone() else {
            return;
        };
        if self.view != View::Inbox || at.elapsed() > LAUNCHED_TTL {
            self.launched = None;
            return;
        }
        if self.projects.is_some()
            || self.items.is_some()
            || self.harness.is_some()
            || self.move_host.is_some()
            || self.snooze.is_some()
            || self.reply.is_some()
            || self.question.is_some()
        {
            return;
        }
        if let Some(row) = self
            .rows
            .iter()
            .position(|&i| self.key_of(i).as_ref() == Some(&key))
        {
            self.selected = Some(row);
            self.follow = false;
            self.armed = Armed::No;
            self.launched = None;
        }
    }

    /// Hold the pins and snoozes made here over data from before them.
    fn apply_pending(&mut self) {
        let tasks = &mut self.tasks;
        self.pending.retain(|(host, window), (pinned, until, at)| {
            if at.elapsed() > PENDING_TTL {
                return false;
            }
            match tasks
                .iter_mut()
                .find(|t| t.ended.is_none() && &t.host == host && &t.window_id == window)
            {
                Some(t) if t.pinned == *pinned && t.snoozed_until == *until => false,
                Some(t) => {
                    t.pinned = *pinned;
                    t.snoozed_until = *until;
                    true
                }
                None => true,
            }
        });
    }

    // ------------------------------------------------------------ rows

    fn item(&self, row: usize) -> Option<Item> {
        self.rows.get(row).copied()
    }

    fn selected_item(&self) -> Option<Item> {
        self.selected.and_then(|r| self.item(r))
    }

    /// The (`session_id`, `window_id`) a row stands for.
    fn key_of(&self, item: Item) -> Option<Key> {
        match item {
            Item::Status(_) => None,
            Item::Tab(t) => {
                let tab = &self.tabs[t];
                Some((self.sessions[tab.session].id.clone(), tab.window_id.clone()))
            }
            Item::Task(k) => Some((
                self.tasks[k].session_id.clone(),
                self.tasks[k].window_id.clone(),
            )),
        }
    }

    fn selected_key(&self) -> Option<Key> {
        if self.view == View::Search {
            return self.search.selected_task_index(&self.tasks).map(|k| {
                (
                    self.tasks[k].session_id.clone(),
                    self.tasks[k].window_id.clone(),
                )
            });
        }
        self.selected_item().and_then(|i| self.key_of(i))
    }

    /// Highlight `want`'s row; for a row folded away under its spawner
    /// (see `Fold`), the spawner's, else the first row.
    fn select_key(&mut self, want: Option<Key>) {
        let at = want.and_then(|w| self.row_of_key(&w));
        self.selected = at.or_else(|| self.rows.iter().position(selectable));
    }

    /// The row with this key, or, folded away, its nearest listed spawner's.
    fn row_of_key(&self, want: &Key) -> Option<usize> {
        let at = self
            .rows
            .iter()
            .position(|&i| self.key_of(i).as_ref() == Some(want));
        if at.is_some() || !matches!(self.view, View::Inbox | View::Archive) {
            return at;
        }
        let mut up = self.item_of_key(want).and_then(|i| self.parent_of(i));
        let mut seen = HashSet::new();
        while let Some(i) = up.filter(|&i| seen.insert(i)) {
            if let Some(at) = self.rows.iter().position(|&r| r == i) {
                return Some(at);
            }
            up = self.parent_of(i);
        }
        None
    }

    /// The listed tab, else the open task, with this key.
    fn item_of_key(&self, key: &Key) -> Option<Item> {
        (0..self.tabs.len())
            .map(Item::Tab)
            .chain((0..self.tasks.len()).map(Item::Task))
            .find(|&i| self.key_of(i).as_ref() == Some(key))
    }

    /// The task a row stands for: a tab's open task, or the row's own.
    fn task_of(&self, item: Item) -> Option<&Task> {
        match item {
            Item::Status(_) => None,
            Item::Tab(t) => self.tabs[t].task.map(|k| &self.tasks[k]),
            Item::Task(k) => Some(&self.tasks[k]),
        }
    }

    fn selected_task(&self) -> Option<&Task> {
        if self.view == View::Search {
            return self
                .search
                .selected_task_index(&self.tasks)
                .map(|k| &self.tasks[k]);
        }
        self.selected_item().and_then(|i| self.task_of(i))
    }

    /// The index of the task a row stands for.
    fn task_index(&self, item: Item) -> Option<usize> {
        match item {
            Item::Status(_) => None,
            Item::Tab(t) => self.tabs[t].task,
            Item::Task(k) => Some(k),
        }
    }

    /// The highlighted open task, which ctrl-r can pin (not in the archive)
    /// and ctrl-z snooze (in Inbox).
    fn selected_open_task(&self) -> Option<usize> {
        self.selected_item()
            .and_then(|i| self.task_index(i))
            .filter(|&k| self.tasks[k].ended.is_none())
    }

    fn can_pin(&self) -> bool {
        self.view != View::Archive && self.selected_open_task().is_some()
    }

    fn can_snooze(&self) -> bool {
        self.view == View::Inbox && self.selected_open_task().is_some()
    }

    /// The Agents group a row goes in: `pinned`, `snoozed` (which wins), or
    /// its status (empty when unknown). A scheduled agent, which will resume
    /// itself, is snoozed unless pinned.
    fn agent_group(&self, item: Item) -> &'static str {
        let task = self.task_of(item);
        if task.is_some_and(|t| t.is_snoozed(self.now)) {
            return "snoozed";
        }
        if task.is_some_and(Task::is_pinned) {
            return "pinned";
        }
        match self.flat(item).state {
            "blocked" => "blocked",
            "error" => "error",
            "done" => "done",
            "working" => "working",
            "scheduled" => "snoozed",
            "idle" => "idle",
            _ => "",
        }
    }

    /// Whether ctrl-x can arm an archive for the highlighted row: any agent
    /// tab, whether or not it has an open task (the archive adopts one
    /// without, or reopens an ended one whose tab is still open), an open
    /// task, or an ended one that left its worktree behind.
    fn armable(&self) -> bool {
        self.selected_agent_tab().is_some()
            || self
                .selected_task()
                .is_some_and(|t| t.ended.is_none() || t.left)
    }

    /// The highlighted row's tab, when it is an agent with no open task.
    fn selected_agent_tab(&self) -> Option<usize> {
        match self.selected_item()? {
            item @ Item::Tab(t) if self.tabs[t].task.is_none() && self.is_agent(item) => Some(t),
            _ => None,
        }
    }

    /// Whether `armed` still applies to the highlighted row.
    fn can_arm(&self, armed: Armed) -> bool {
        match armed {
            Armed::No => true,
            Armed::Archive | Armed::Force => self.armable(),
            Armed::Interrupt => self.interruptible(),
            Armed::Suspend => self.suspendable(),
        }
    }

    /// Whether the highlighted row is an open task that ctrl-f can suspend.
    fn suspendable(&self) -> bool {
        self.selected_task().is_some_and(|t| t.ended.is_none())
    }

    /// The tab whose agent to preview: the highlighted agent's, in Inbox.
    fn preview_want(&self) -> Option<preview::Pane> {
        if self.view != View::Inbox {
            return None;
        }
        let item = self.selected_item()?;
        let Item::Tab(t) = item else { return None };
        if !self.is_agent(item) {
            return None;
        }
        let tab = &self.tabs[t];
        let s = &self.sessions[tab.session];
        Some(preview::Pane {
            target: s.target.clone(),
            session: s.id.clone(),
            window: tab.window_id.clone(),
        })
    }

    fn is_current(&self, t: usize) -> bool {
        let tab = &self.tabs[t];
        self.sessions[tab.session].id == self.current.0 && tab.window_id == self.current.1
    }

    fn profile_passes(&self, work: bool) -> bool {
        match self.profile {
            Profile::All => true,
            Profile::Personal => !work,
            Profile::Work => work,
        }
    }

    /// Whether a row is an agent: a tab with live agent status or an open
    /// task, or an open task with no listed tab. This is the one place that
    /// says what an agent is.
    fn is_agent(&self, item: Item) -> bool {
        match item {
            Item::Tab(t) => self.tabs[t].state != State::Idle || self.tabs[t].task.is_some(),
            Item::Task(k) => self.tasks[k].ended.is_none(),
            Item::Status(_) => false,
        }
    }

    /// Whether a row is the picker's own tab: the plain tab cmd+i opens on
    /// the config host, labelled `switchyard` (see
    /// lua/switchyard/tab-picker.lua). Inbox leaves it out, as it is always
    /// there and cmd+i already shows it.
    fn is_picker_tab(&self, item: Item) -> bool {
        let Item::Tab(t) = item else { return false };
        let tab = &self.tabs[t];
        tab.name == PICKER_TAB
            && self.sessions[tab.session].target == "-"
            && self.is_plain_tab(item)
    }

    /// Whether a row is a tab with no agent.
    fn is_plain_tab(&self, item: Item) -> bool {
        matches!(item, Item::Tab(_)) && !self.is_agent(item)
    }

    /// Whether Inbox lists a row: never the picker's own tab (cmd+i shows
    /// it already), and a plain tab only in the quick float, which jumps to
    /// any tab.
    fn listed(&self, item: Item) -> bool {
        !self.is_gone(item)
            && !self.is_picker_tab(item)
            && (self.quick || !self.is_plain_tab(item))
            && !self.left_out(item)
    }

    /// Whether a tab sits in a folder `[inbox] exclude` names, or under
    /// one: resolved on the config host, compared as written elsewhere.
    fn left_out(&self, item: Item) -> bool {
        let Item::Tab(t) = item else { return false };
        let tab = &self.tabs[t];
        if self.sessions[tab.session].target == "-" {
            in_folders(&tab.dir, &self.excluded)
        } else {
            in_raw_folders(&tab.dir, &self.excluded_raw)
        }
    }

    /// Open tasks with no listed tab.
    fn tabless(&self) -> impl Iterator<Item = Item> + '_ {
        (0..self.tasks.len())
            .filter(|&k| self.tasks[k].ended.is_none() && self.tasks[k].tab.is_none())
            .map(Item::Task)
    }

    /// Explicitly suspended tasks, for Inbox's Suspended group; none in the
    /// quick float.
    fn suspended_tasks(&self) -> impl Iterator<Item = Item> + '_ {
        (0..self.tasks.len())
            .filter(|&k| !self.quick && self.tasks[k].is_suspended())
            .map(Item::Task)
    }

    /// Orphan worktrees still there, for Inbox's Orphans group; none in the
    /// quick float.
    fn orphan_worktrees(&self) -> impl Iterator<Item = Item> + '_ {
        (0..self.tasks.len())
            .filter(|&k| !self.quick && self.tasks[k].is_orphan())
            .map(Item::Task)
    }

    /// The listed session a row belongs to: a tab's, or for a task with
    /// no listed tab, the session it ran in if that is listed.
    fn session_of(&self, item: Item) -> Option<usize> {
        match item {
            Item::Tab(t) => Some(self.tabs[t].session),
            Item::Task(k) => self
                .sessions
                .iter()
                .position(|s| s.id == self.tasks[k].session_id),
            Item::Status(_) => None,
        }
    }

    /// Where an agent goes among others in its group: most urgent first
    /// and, within a state that wants John, the one waiting longest first
    /// (unknown times last); the snoozed by when they wake (a snooze, else a
    /// scheduled agent's timer; unknown times last). Working and idle
    /// agents go by name: their status time moves with every status
    /// message, and rows that swap as agents report are hard to pick. Ties
    /// go by name too, so the order never depends on which host answered
    /// first.
    fn agent_key(&self, i: Item) -> (std::cmp::Reverse<u8>, u64, (String, String, String)) {
        let f = self.flat(i);
        let name = (
            f.project.to_string(),
            f.name.to_string(),
            f.host.to_string(),
        );
        if self.agent_group(i) == "snoozed" {
            let at = match (f.wake, f.alarm) {
                (wake, _) if wake > 0 => wake,
                (_, alarm) if f.state == "scheduled" && alarm > 0 => alarm,
                _ => u64::MAX,
            };
            return (std::cmp::Reverse(0), at, name);
        }
        let at = match f.state {
            "working" | "idle" => 0,
            _ if f.since == 0 => u64::MAX,
            _ => f.since,
        };
        (std::cmp::Reverse(urgency(f.state)), at, name)
    }

    /// The Archive view's rows, before search: ended tasks, most recent first.
    fn archive(&self) -> Vec<Item> {
        let mut rows: Vec<usize> = (0..self.tasks.len())
            .filter(|&k| self.tasks[k].ended.is_some())
            .filter(|&k| !(self.kept && self.tasks[k].archived()))
            .filter(|&k| !(self.primary_only && self.tasks[k].is_spawned()))
            .filter(|&k| !self.is_gone(Item::Task(k)))
            .collect();
        rows.sort_by_key(|&k| std::cmp::Reverse(self.tasks[k].since));
        rows.into_iter().map(Item::Task).collect()
    }

    /// The projects the Archive's project filter cycles through, sorted: the
    /// projects of the archive's rows that the profile lets through. A row
    /// with no project is listed only under all.
    fn archive_projects(&self) -> Vec<String> {
        let projects: BTreeSet<String> = self
            .archive()
            .into_iter()
            .filter_map(|item| {
                let f = self.flat(item);
                (self.profile_passes(f.work) && !f.project.is_empty())
                    .then(|| f.project.to_string())
            })
            .collect();
        projects.into_iter().collect()
    }

    /// Tab in the Archive: open the project chooser on the shown project.
    fn open_projects(&mut self) {
        let projects = self.archive_projects();
        if projects.is_empty() {
            self.note = Some(Toast::error("no ended tasks name a project"));
            return;
        }
        self.projects = Some(projects::Chooser::new(projects, self.project.clone()));
    }

    /// Keys while the project chooser is open; its pick filters the Archive.
    fn projects_key(&mut self, k: KeyEvent) {
        let Some(c) = &mut self.projects else { return };
        match c.key(k) {
            projects::Outcome::Stay => {}
            projects::Outcome::Close => self.projects = None,
            projects::Outcome::Pick(project) => {
                self.projects = None;
                self.project = project;
                self.refilter();
            }
        }
    }

    /// A tab or task row as the flat views show it: an idle, done or
    /// scheduled agent whose child tasks are working is waiting on them, so
    /// shown as working.
    fn flat(&self, item: Item) -> Flat<'_> {
        let mut f = self.flat_own(item);
        let window = match item {
            Item::Tab(i) => self.tabs[i].window_id.as_str(),
            Item::Task(k) => self.tasks[k].window_id.as_str(),
            Item::Status(_) => "",
        };
        if f.ended.is_none()
            && matches!(f.state, "idle" | "done" | "scheduled")
            && self.kids_working(window)
        {
            f.state = "working";
            f.waiting = true;
        }
        f
    }

    /// Whether an open task the agent in `window` spawned, or one of
    /// theirs in turn, is working.
    fn kids_working(&self, window: &str) -> bool {
        let mut seen = HashSet::new();
        let mut todo = vec![window];
        while let Some(w) = todo.pop() {
            if w.is_empty() || !seen.insert(w) {
                continue;
            }
            for t in self
                .tasks
                .iter()
                .filter(|t| t.ended.is_none() && t.parent_window == w)
            {
                if self.is_gone_key(&t.session_id, &t.window_id) {
                    continue;
                }
                // The tab's own status is newer than the task's.
                let state = match t.tab.map(|i| self.tabs[i].state) {
                    Some(State::Idle) | None => t.state.as_str(),
                    Some(s) => s.name(),
                };
                if state == "working" {
                    return true;
                }
                todo.push(&t.window_id);
            }
        }
        false
    }

    /// A tab or task row with its agent's own status.
    fn flat_own(&self, item: Item) -> Flat<'_> {
        match item {
            Item::Tab(i) => {
                let tab = &self.tabs[i];
                let session = &self.sessions[tab.session];
                match tab.task.map(|k| &self.tasks[k]) {
                    Some(t) => Flat {
                        project: &t.project,
                        name: t.shown_name(),
                        msg: &t.msg,
                        host: &t.host,
                        // The tab's own status is newer, but an idle or
                        // done agent with a timer pending is scheduled.
                        state: match tab.state {
                            State::Ready | State::Done if t.state == "scheduled" => &t.state,
                            State::Idle => &t.state,
                            s => s.name(),
                        },
                        ended: None,
                        left: false,
                        work: t.work(),
                        dirty: t.dirty,
                        active_layer: &t.active_layer,
                        since: t.since,
                        links: &t.links,
                        merged: &t.merged,
                        wake: if t.is_snoozed(self.now) {
                            t.snoozed_until
                        } else {
                            0
                        },
                        alarm: t.wake_at,
                        waiting: false,
                        watchdog: t.watchdog.as_ref(),
                    },
                    None => Flat {
                        project: &session.label,
                        name: &tab.name,
                        msg: "",
                        host: &session.host,
                        state: tab.state.name(),
                        ended: None,
                        left: false,
                        work: work_dir(&tab.dir),
                        dirty: 0,
                        active_layer: "",
                        since: 0,
                        links: &[],
                        merged: "",
                        wake: 0,
                        alarm: 0,
                        waiting: false,
                        watchdog: None,
                    },
                }
            }
            // Headers aren't flat rows.
            Item::Status(_) => Flat::default(),
            Item::Task(k) => {
                let t = &self.tasks[k];
                let msg = if t.is_suspended() && t.msg.is_empty() && !t.suspended_note.is_empty() {
                    t.suspended_note.as_str()
                } else {
                    t.msg.as_str()
                };
                Flat {
                    project: &t.project,
                    name: t.shown_name(),
                    msg,
                    host: &t.host,
                    state: &t.state,
                    ended: t.ended.as_deref(),
                    left: t.left,
                    work: t.work(),
                    dirty: t.dirty,
                    active_layer: &t.active_layer,
                    since: t.since,
                    links: &t.links,
                    merged: &t.merged,
                    wake: if t.is_snoozed(self.now) {
                        t.snoozed_until
                    } else {
                        0
                    },
                    alarm: t.wake_at,
                    waiting: false,
                    watchdog: t.watchdog.as_ref(),
                }
            }
        }
    }

    fn refilter(&mut self) {
        let keep = self.selected_key();
        self.refilter_to(keep);
    }

    /// Rebuild the rows for the view, profile and search, then highlight
    /// `want` (or, while searching, the best match).
    fn refilter_to(&mut self, want: Option<Key>) {
        self.rows.clear();
        self.hits.clear();
        self.tree.clear();
        self.folds.clear();
        let pattern = Pattern::parse(&self.query, CaseMatching::Smart, Normalization::Smart);
        let filtering = !self.query.trim().is_empty();
        let best = match self.view {
            View::Inbox => self.filter_merged(&pattern, filtering),
            View::Archive => self.filter_archive(&pattern, filtering),
            View::Work => {
                self.work.refilter(&self.query, &self.tasks);
                None
            }
            View::Usage | View::Search => None,
        };
        let want = if filtering {
            best.and_then(|i| self.key_of(i))
        } else {
            want
        };
        self.select_key(want);
        self.offset = 0;
    }

    /// Score an Inbox row against the search, recording its highlights;
    /// None when it doesn't match. Matches name (or title), folder,
    /// project, session, host, work items and a titled task's name.
    fn score_row(&mut self, item: Item, pattern: &Pattern) -> Option<u32> {
        let (name, project, host) = {
            let f = self.flat(item);
            (
                f.name.to_string(),
                f.project.to_string(),
                f.host.to_string(),
            )
        };
        let dir = match item {
            Item::Tab(t) => self.tabs[t].dir.clone(),
            _ => String::new(),
        };
        let label = self
            .session_of(item)
            .map(|s| self.sessions[s].label.clone())
            .unwrap_or_default();
        let links = self.task_of(item).map(Task::links_text).unwrap_or_default();
        // A task shown by its title is still found by its name.
        let branch = self
            .task_of(item)
            .map(|t| t.name.clone())
            .unwrap_or_default();
        let (score, f) = score_fields(
            &mut self.matcher,
            pattern,
            &[&name, &dir, &project, &label, &host, &links, &branch],
        )?;
        self.hits.insert(
            item,
            Hits {
                name: f[0].clone(),
                second: f[2].clone(),
                dir: f[1].clone(),
            },
        );
        Some(score)
    }

    /// The Inbox section a row goes in (see `SECTIONS`): an agent's group,
    /// or `tabs` for a tab with no agent.
    fn section(&self, item: Item) -> &'static str {
        if self.task_of(item).is_some_and(Task::is_orphan) {
            "orphaned"
        } else if self.task_of(item).is_some_and(Task::is_suspended) {
            "suspended"
        } else if self.is_agent(item) {
            self.agent_group(item)
        } else {
            "tabs"
        }
    }

    /// Inbox: one flat list across every session, in sections under
    /// headings (see `SECTIONS`). Agents go by urgency and age within
    /// theirs (see `agent_key`); tabs with no agent keep Rex's order. Each
    /// row carries its project, so no session headings are needed. Returns
    /// the best match.
    fn filter_merged(&mut self, pattern: &Pattern, filtering: bool) -> Option<Item> {
        let mut best: Option<(u32, Item)> = None;
        let mut sections: Vec<Vec<Item>> = vec![Vec::new(); SECTIONS.len()];
        let items: Vec<Item> = (0..self.tabs.len())
            .map(Item::Tab)
            .chain(self.tabless())
            .chain(self.suspended_tasks())
            .chain(self.orphan_worktrees())
            .collect();
        for item in items {
            if !self.listed(item) || !self.profile_passes(self.flat(item).work) {
                continue;
            }
            if filtering {
                let Some(score) = self.score_row(item, pattern) else {
                    continue;
                };
                if best.is_none_or(|(b, _)| score > b) {
                    best = Some((score, item));
                }
            }
            let section = self.section(item);
            let at = SECTIONS
                .iter()
                .position(|&s| s == section)
                .unwrap_or(SECTIONS.len() - 1);
            sections[at].push(item);
        }
        for (&heading, mut rows) in SECTIONS.iter().zip(sections) {
            if rows.is_empty() {
                continue;
            }
            if heading != "tabs" {
                rows.sort_by_cached_key(|&i| self.agent_key(i));
            }
            self.rows.push(Item::Status(heading));
            self.rows.extend(rows);
        }
        self.nest(filtering);
        best.map(|(_, i)| i)
    }

    /// The row for the agent that spawned `item`'s task: in Inbox, the tab in
    /// its `parent_window` or the open task there; in Archive, the ended task
    /// in its `parent_window`.
    fn parent_of(&self, item: Item) -> Option<Item> {
        let window = self
            .task_of(item)
            .map(|t| t.parent_window.as_str())
            .filter(|w| !w.is_empty())?;
        if self.view == View::Archive {
            return (0..self.tasks.len())
                .find(|&k| self.tasks[k].ended.is_some() && self.tasks[k].window_id == window)
                .map(Item::Task);
        }
        if let Some(t) = self.tabs.iter().position(|t| t.window_id == window) {
            return Some(Item::Tab(t));
        }
        (0..self.tasks.len())
            .find(|&k| self.tasks[k].ended.is_none() && self.tasks[k].window_id == window)
            .map(Item::Task)
    }

    /// The task record (open or ended) that spawned `task`, when its
    /// `parent_window` is tracked in `self.tasks`.
    fn parent_task(&self, task: &Task) -> Option<&Task> {
        if task.parent_window.is_empty() {
            return None;
        }
        self.tasks
            .iter()
            .find(|t| t.window_id == task.parent_window)
    }

    /// Whether `item` is an Archive row for a spawned task that isn't nested
    /// under a listed parent (parent is open, in another project, callback-
    /// based, untracked, or filtered out).
    fn is_unnested_archive_child(&self, item: Item) -> bool {
        self.view == View::Archive
            && !self.tree.contains_key(&item)
            && self.task_of(item).is_some_and(Task::is_spawned)
    }

    /// Origin label for an unnested spawned Archive row (e.g.
    /// `← marvin/siri-sync`, `← ios-icons`, or `spawned` when parent isn't
    /// tracked).
    fn archive_origin_hint(&self, item: Item) -> Option<String> {
        if !self.is_unnested_archive_child(item) {
            return None;
        }
        let task = self.task_of(item)?;
        if let Some(parent) = self.parent_task(task) {
            let name = parent.shown_name();
            if parent.project.is_empty() || parent.project == task.project {
                Some(format!("← {name}"))
            } else {
                Some(format!("← {}/{name}", parent.project))
            }
        } else if !task.parent_label.is_empty() {
            Some(format!("← {}", task.parent_label))
        } else {
            Some("spawned".to_string())
        }
    }

    /// Ancestor spawners of `item`, from root down to its direct spawner,
    /// stopping if a spawner cycle is encountered.
    fn lineage_of(&self, item: Item) -> Vec<Item> {
        let mut chain = Vec::new();
        let mut seen = HashSet::from([item]);
        let mut at = item;
        while let Some(up) = self.parent_of(at) {
            if !seen.insert(up) {
                break;
            }
            chain.push(up);
            at = up;
        }
        chain.reverse();
        chain
    }

    /// Whether a nested row is in its direct spawner's project.
    fn same_project_as_parent(&self, item: Item) -> bool {
        let project = self.project_of(item).0;
        !project.is_empty()
            && self.tree.contains_key(&item)
            && self
                .parent_of(item)
                .is_some_and(|up| self.project_of(up).0 == project)
    }

    /// Whether `item` belongs to an expanded subtree (an unfolded spawner or
    /// one of its listed descendants).
    fn in_expanded_tree(&self, item: Item) -> bool {
        self.tree.contains_key(&item) || self.folds.get(&item).is_some_and(|f| f.open)
    }

    /// The tree guide of the currently highlighted nested row, if any, used
    /// to illuminate the branch leading down to it.
    fn active_guide(&self) -> Option<&Guide> {
        self.selected_item().and_then(|sel| self.tree.get(&sel))
    }

    /// Move each Inbox row whose spawner is listed too under it, as a tree
    /// (see `Guide`), most urgent child first. A pinned or snoozed child
    /// stays in its group unless its spawner is in that group too, so a pin
    /// or snooze still says where the row goes. Headings left with no rows
    /// go. A spawner's children stay folded away under it (see `Fold`)
    /// unless John unfolded it or a search (`filtering`) is listing rows.
    fn nest(&mut self, filtering: bool) {
        let listed: HashSet<Item> = self.rows.iter().copied().filter(selectable).collect();
        let mut parent: HashMap<Item, Item> = HashMap::new();
        for &item in &listed {
            let Some(up) = self
                .parent_of(item)
                .filter(|p| *p != item && listed.contains(p))
            else {
                continue;
            };
            let group = self.agent_group(item);
            if matches!(group, "pinned" | "snoozed") && self.agent_group(up) != group {
                continue;
            }
            parent.insert(item, up);
        }
        // A loop of spawners (a resumed tab's window reused, say) has no
        // root: cut it at each row found on its own way up.
        break_parent_cycles(&mut parent);
        if parent.is_empty() {
            return;
        }
        let mut children: HashMap<Item, Vec<Item>> = HashMap::new();
        for (&child, &up) in &parent {
            children.entry(up).or_default().push(child);
        }
        for kids in children.values_mut() {
            kids.sort_by_cached_key(|&i| self.agent_key(i));
        }
        let open: HashSet<Item> = children
            .keys()
            .copied()
            .filter(|&up| filtering || self.key_of(up).is_some_and(|k| self.unfolded.contains(&k)))
            .collect();
        for &up in children.keys() {
            let below = descendants(up, &children);
            let fold = Fold::from_states(
                open.contains(&up),
                below.iter().map(|&i| self.flat(i).state),
            );
            self.folds.insert(up, fold);
        }
        let old = std::mem::take(&mut self.rows);
        let mut rows = Vec::with_capacity(old.len());
        for item in old {
            match item {
                Item::Status(_) => {
                    // A heading whose rows all moved under others goes.
                    if rows.last().is_some_and(|r| !selectable(r)) {
                        rows.pop();
                    }
                    rows.push(item);
                }
                _ if parent.contains_key(&item) => {}
                _ => {
                    rows.push(item);
                    descend(item, &[], &children, &open, &mut rows, &mut self.tree);
                }
            }
        }
        if rows.last().is_some_and(|r| !selectable(r)) {
            rows.pop();
        }
        self.rows = rows;
    }

    /// Archive: one flat list of ended tasks, each row naming its project,
    /// newest first, with no headings. Matches project, name, host and the task's work items
    /// (`#42`, `card 1041`, `PR #57`), so an ended task can be found by its
    /// issue or card and resumed. Returns the best match.
    fn filter_archive(&mut self, pattern: &Pattern, filtering: bool) -> Option<Item> {
        // A project whose last task has left the archive is no longer
        // listed, so the filter goes back to all.
        let projects = self.archive_projects();
        if self.project.as_ref().is_some_and(|p| !projects.contains(p)) {
            self.project = None;
        }
        let mut best: Option<(u32, Item)> = None;
        // Newest first, as archive() sorts.
        for item in self.archive() {
            let (project, name, host, work) = {
                let f = self.flat(item);
                (
                    f.project.to_string(),
                    f.name.to_string(),
                    f.host.to_string(),
                    f.work,
                )
            };
            if !self.profile_passes(work) {
                continue;
            }
            if self.project.as_deref().is_some_and(|p| p != project) {
                continue;
            }
            if filtering {
                let links = self.task_of(item).map(Task::links_text).unwrap_or_default();
                let Some((score, f)) = score_fields(
                    &mut self.matcher,
                    pattern,
                    &[&project, &name, &host, &links],
                ) else {
                    continue;
                };
                self.hits.insert(
                    item,
                    Hits {
                        name: f[1].clone(),
                        second: f[0].clone(),
                        dir: Vec::new(),
                    },
                );
                if best.is_none_or(|(b, _)| score > b) {
                    best = Some((score, item));
                }
            }
            self.rows.push(item);
        }
        self.nest_archive(filtering);
        best.map(|(_, i)| i)
    }

    /// Nest ended Archive rows whose ended spawner is listed too under that
    /// spawner, newest child first, folded away by default unless unfolded
    /// (Right) or searching (`filtering`).
    fn nest_archive(&mut self, filtering: bool) {
        let listed: HashSet<Item> = self.rows.iter().copied().filter(selectable).collect();
        let mut parent: HashMap<Item, Item> = HashMap::new();
        for &item in &listed {
            if let Some(up) = self
                .parent_of(item)
                .filter(|p| *p != item && listed.contains(p))
            {
                parent.insert(item, up);
            }
        }
        break_parent_cycles(&mut parent);
        if parent.is_empty() {
            return;
        }
        let mut children: HashMap<Item, Vec<Item>> = HashMap::new();
        for (&child, &up) in &parent {
            children.entry(up).or_default().push(child);
        }
        for kids in children.values_mut() {
            kids.sort_by_key(|&i| std::cmp::Reverse(self.flat(i).since));
        }
        let open: HashSet<Item> = children
            .keys()
            .copied()
            .filter(|&up| filtering || self.key_of(up).is_some_and(|k| self.unfolded.contains(&k)))
            .collect();
        for &up in children.keys() {
            let below = descendants(up, &children);
            self.folds
                .insert(up, Fold::count(open.contains(&up), below.len()));
        }
        let old = std::mem::take(&mut self.rows);
        let mut rows = Vec::with_capacity(old.len());
        for item in old {
            if parent.contains_key(&item) {
                continue;
            }
            rows.push(item);
            descend(item, &[], &children, &open, &mut rows, &mut self.tree);
        }
        self.rows = rows;
    }

    // ------------------------------------------------------------ moving

    fn moved(&mut self) {
        self.follow = false;
    }

    fn step(&mut self, delta: isize) {
        let Some(at) = self.selected else { return };
        self.moved();
        self.selected = Some(draw::step(&self.rows, at, delta, selectable));
    }

    /// As `step`, but past either end of the list it wraps to the other.
    /// In Inbox it passes over the Snoozed and Orphans sections (the last), rows nested
    /// there included, unless nothing else is left to pick.
    fn wrap_step(&mut self, delta: isize) {
        let Some(at) = self.selected else { return };
        self.moved();
        let snoozed = if self.view == View::Inbox {
            self.rows.iter().position(bottom_heading)
        } else {
            None
        }
        .unwrap_or(self.rows.len());
        let indexed: Vec<(usize, Item)> = self.rows.iter().copied().enumerate().collect();
        let awake = |&(i, r): &(usize, Item)| i < snoozed && selectable(&r);
        self.selected = Some(if indexed.iter().any(awake) {
            draw::step_wrapping(&indexed, at, delta, awake)
        } else {
            draw::step_wrapping(&self.rows, at, delta, selectable)
        });
    }

    /// Right: list the highlighted spawner's children under it (see
    /// `Fold`), or, already listed, move to the first.
    fn unfold(&mut self) {
        let Some(item) = self.selected_item() else {
            return;
        };
        match self.folds.get(&item) {
            Some(f) if f.open => self.step(1),
            Some(_) => {
                if let Some(k) = self.key_of(item) {
                    self.unfolded.insert(k);
                }
                self.refilter();
            }
            None => {}
        }
    }

    /// Left: fold the highlighted spawner's children away, or a nested
    /// row's siblings, highlighting their spawner. While searching, every
    /// row stays listed.
    fn fold(&mut self) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let up = if self.folds.get(&item).is_some_and(|f| f.open) {
            item
        } else if self.tree.contains_key(&item)
            && let Some(up) = self.parent_of(item)
        {
            up
        } else {
            return;
        };
        let Some(key) = self.key_of(up) else { return };
        self.moved();
        self.unfolded.remove(&key);
        self.refilter_to(Some(key));
    }

    /// Move to the first pick of the next group, or back to the first pick
    /// of this group (then the one before).
    fn jump_group(&mut self, forward: bool) {
        let Some(at) = self.selected else { return };
        let first_pick =
            |i: usize| selectable(&self.rows[i]) && i > 0 && !selectable(&self.rows[i - 1]);
        let found = if forward {
            (at + 1..self.rows.len()).find(|&i| first_pick(i))
        } else {
            (0..at).rev().find(|&i| first_pick(i))
        };
        if let Some(i) = found {
            self.moved();
            self.selected = Some(i);
        }
    }

    fn edge(&mut self, end: bool) {
        self.moved();
        self.selected = if end {
            self.rows.iter().rposition(selectable)
        } else {
            self.rows.iter().position(selectable)
        };
    }

    fn set_view(&mut self, view: View) {
        // Only a picker with a feed lists anything (tests have none).
        if view == View::Work && self.view != View::Work && self.feed.is_some() {
            // On the highlighted row's project, when it's in the catalog.
            let project = self
                .selected_item()
                .map(|i| self.project_of(i).0)
                .or_else(|| self.selected_task().map(|t| t.project.clone()))
                .filter(|p| !p.is_empty());
            self.work.open(project.as_deref());
        }
        if view == View::Search && self.view != View::Search {
            self.before_search = self.view;
            // Focus the query bar when opening Search without results yet.
            if !self.search.has_searched {
                self.search.typing = true;
            }
        }
        self.armed = Armed::No;
        self.projects = None;
        self.items = None;
        self.harness = None;
        self.move_host = None;
        self.snooze = None;
        self.close_reply();
        if view != self.view {
            self.leave_scrollback();
        }
        self.view = view;
        self.usage.offset = 0;
        // A search typed here carries over; an empty one ends.
        self.searching &= !self.query.is_empty();
        self.refilter();
    }

    /// The Atuin store(s) searched by the Search view for the current profile
    /// filter (`all` queries both personal and work stores in parallel).
    fn search_stores(&self) -> &'static [switchyard_core::atuin::Store] {
        use switchyard_core::atuin::Store;
        match self.profile {
            Profile::All => &Store::ALL,
            Profile::Personal => &[Store::Personal],
            Profile::Work => &[Store::Work],
        }
    }

    /// Toggle into the Search view (focusing its query box) or back to the
    /// view open before it. From Archive with an active filter query, carries
    /// that query into Search and runs it immediately.
    fn toggle_search(&mut self) {
        if self.view == View::Search {
            let back = if self.before_search == View::Search {
                View::Inbox
            } else {
                self.before_search
            };
            self.set_view(back);
        } else {
            let carry = (self.view == View::Archive)
                .then(|| self.query.trim().to_string())
                .filter(|q| !q.is_empty());
            self.set_view(View::Search);
            if let Some(q) = carry {
                self.search.query = q;
                if self.feed.is_some() {
                    let stores = self.search_stores();
                    self.search.start(stores);
                    self.search.typing = false;
                } else {
                    self.search.typing = true;
                }
            } else {
                self.search.typing = true;
            }
        }
    }

    // ------------------------------------------------------------ the pick

    /// What Enter would do with the highlighted row, as standalone.rs's
    /// `parse_pick` reads it.
    fn pick(&self) -> String {
        if self.view == View::Search {
            let Some(t) = self.selected_task() else {
                return String::new();
            };
            let action = if t.ended.is_some() { "resume" } else { "task" };
            return format!("{action}:{}/{}/{}", hex(&t.host), t.session_id, t.window_id);
        }
        let Some(item) = self.selected_item() else {
            return String::new();
        };
        let task = self.task_of(item);
        let warn = task.is_some_and(Task::archive_warning);
        let needs_force = task.is_some_and(Task::archive_needs_force);
        let action = match self.armed {
            Armed::Archive if warn => "ask",
            Armed::Archive => "archive",
            Armed::Force if needs_force => "force-archive",
            Armed::Force => "archive-open-cards",
            Armed::Interrupt => "interrupt",
            Armed::Suspend => "suspend",
            Armed::No => match task {
                Some(t) if t.ended.is_some() => "resume",
                Some(_) => "task",
                None => "go",
            },
        };
        match item {
            Item::Status(_) => String::new(),
            Item::Tab(t) => {
                let tab = &self.tabs[t];
                let s = &self.sessions[tab.session];
                format!("{action}:{}/{}/{}", s.target, s.id, tab.window_id)
            }
            Item::Task(k) => {
                let t = &self.tasks[k];
                format!("{action}:{}/{}/{}", hex(&t.host), t.session_id, t.window_id)
            }
        }
    }

    /// Open the work items float (ctrl-b) on the highlighted task's links,
    /// even just one; a toast says why when there are none.
    fn open_items(&mut self) {
        if self.view == View::Usage {
            return;
        }
        let Some(t) = self.selected_task() else {
            self.note = Some(Toast::error("highlight a task to act on its work items"));
            return;
        };
        let (label, profile, links) = (t.label(), t.profile.clone(), chooser_links(&t.links));
        let Some(key) = self.selected_key() else {
            return;
        };
        match items::Items::new(key, label.clone(), profile, links) {
            Some(i) => {
                self.armed = Armed::No;
                self.moved();
                self.items = Some(i);
            }
            None => self.note = Some(Toast::error(format!("{label} has no linked work items"))),
        }
    }

    /// A key for the work items float: what it does to the float here, and
    /// what it asks the picker to run (opening or an action), if anything.
    fn items_key(&mut self, k: KeyEvent) -> Option<items::Outcome> {
        let i = self.items.as_mut()?;
        self.note = None;
        match i.key(k) {
            items::Outcome::Stay => None,
            items::Outcome::Close => {
                self.items = None;
                None
            }
            items::Outcome::Help => {
                self.help = Some(help::Help::default());
                None
            }
            items::Outcome::Refuse(why) => {
                self.note = Some(Toast::error(why));
                None
            }
            run => Some(run),
        }
    }

    /// Open the switch-harness float (ctrl-e) for the highlighted task, in
    /// Inbox, Archive or Search; a toast says why when it can't be switched.
    fn open_harness(&mut self) {
        if !matches!(self.view, View::Inbox | View::Archive | View::Search) {
            return;
        }
        let Some(t) = self.selected_task() else {
            self.note = Some(Toast::error("highlight a task to switch its harness"));
            return;
        };
        let label = t.label();
        if t.is_orphan() {
            self.note = Some(Toast::error(format!(
                "{label} is an orphan worktree with no agent session to continue"
            )));
            return;
        }
        let source = if t.harness.is_empty() {
            "claude".to_string()
        } else {
            t.harness.clone()
        };
        if switchyard_core::atuin::store_program(&t.profile).is_none() {
            self.note = Some(Toast::error(format!(
                "Atuin doesn't capture the {} profile, so {label} can't continue in another harness",
                t.profile
            )));
            return;
        }
        if switchyard_core::atuin::harness_name(&source).is_none() {
            self.note = Some(Toast::error(format!(
                "Atuin doesn't capture {source} sessions, so {label} can't continue in another harness"
            )));
            return;
        }
        let (model, ended) = (t.model.clone(), t.ended.is_some());
        let available = self.harnesses_off.available(&t.profile);
        let Some(key) = self.selected_key() else {
            return;
        };
        self.armed = Armed::No;
        self.moved();
        self.harness =
            harness::Chooser::new(key, label.clone(), source, model, ended).only(&available);
        if self.harness.is_none() {
            self.note = Some(Toast::error(format!(
                "no other harness is turned on for {label}'s profile"
            )));
        }
    }

    /// A key for the switch-harness float: what it does here, and what it
    /// asks the picker to run, if anything.
    fn harness_key(&mut self, k: KeyEvent) -> Option<harness::Outcome> {
        let h = self.harness.as_mut()?;
        self.note = None;
        match h.key(k) {
            harness::Outcome::Stay => None,
            harness::Outcome::Close => {
                self.harness = None;
                None
            }
            harness::Outcome::Help => {
                self.help = Some(help::Help::default());
                None
            }
            harness::Outcome::Refuse(why) => {
                self.note = Some(Toast::error(why));
                None
            }
            run @ harness::Outcome::Switch(_) => Some(run),
        }
    }

    /// Open the move-host float (ctrl-h) for the highlighted task, in Inbox,
    /// Archive or Search; a toast says why when it can't be moved.
    fn open_move_host(&mut self) {
        if !matches!(self.view, View::Inbox | View::Archive | View::Search) {
            return;
        }
        let Some(t) = self.selected_task() else {
            self.note = Some(Toast::error("highlight a task to move it to another host"));
            return;
        };
        let label = t.label();
        if t.is_orphan() {
            self.note = Some(Toast::error(format!(
                "{label} is an orphan worktree with no agent session to move"
            )));
            return;
        }
        if !t.worktree.is_empty()
            && t.worktree.trim_end_matches('/') == t.repo.trim_end_matches('/')
        {
            self.note = Some(Toast::error(format!(
                "{label} is in the primary checkout, not a task worktree"
            )));
            return;
        }
        let source = if t.harness.is_empty() {
            "claude".to_string()
        } else {
            t.harness.clone()
        };
        if let Err(why) = switchyard_core::atuin::move_plan(&t.profile, &source) {
            self.note = Some(Toast::error(format!("{label}: {why}")));
            return;
        }
        let projects = match switchyard_core::hosts::catalog() {
            Ok(p) => p,
            Err(e) => {
                self.note = Some(Toast::error(e));
                return;
            }
        };
        let Some(project) = projects.into_iter().find(|p| {
            switchyard_core::folders::home_relative(&p.path)
                == switchyard_core::folders::home_relative(&t.repo)
        }) else {
            self.note = Some(Toast::error(format!(
                "{label} isn't a catalog project, so it can't be moved to another host"
            )));
            return;
        };
        let current_host = t.host.clone();
        let targets = switchyard_core::hosts::other_compatible(&project, &current_host);
        if targets.is_empty() {
            self.note = Some(Toast::error(format!(
                "no other compatible host for {label}"
            )));
            return;
        }
        let (dirty, ended) = (t.dirty, t.ended.is_some());
        let Some(key) = self.selected_key() else {
            return;
        };
        let local = switchyard_core::rex::local_label();
        let probes = switchyard_core::hosts::cached_probe_summary(&project.name);
        self.armed = Armed::No;
        self.moved();
        self.move_host = Some(move_host::Chooser::from_hosts(
            move_host::Source {
                key,
                label,
                host: current_host,
                dirty,
                ended,
            },
            &targets,
            &local,
            &probes,
        ));
    }

    /// A key for the move-host float: what it does here, and what it asks the
    /// picker to run, if anything.
    fn move_host_key(&mut self, k: KeyEvent) -> Option<move_host::Outcome> {
        let m = self.move_host.as_mut()?;
        self.note = None;
        match m.key(k) {
            move_host::Outcome::Stay => None,
            move_host::Outcome::Close => {
                self.move_host = None;
                None
            }
            move_host::Outcome::Help => {
                self.help = Some(help::Help::default());
                None
            }
            run @ move_host::Outcome::Move(_) => Some(run),
        }
    }

    /// Pin or unpin the highlighted open task here; whether it could.
    fn toggle_pin(&mut self) -> bool {
        if !self.can_pin() {
            return false;
        }
        let Some(k) = self.selected_open_task() else {
            return false;
        };
        let (pinned, until) = (!self.tasks[k].pinned, self.tasks[k].snoozed_until);
        self.moved();
        self.set_inbox(k, pinned, until);
        self.refilter();
        true
    }

    /// Record a pin or snooze made here, over the data until it agrees.
    fn set_inbox(&mut self, k: usize, pinned: bool, until: u64) {
        let t = &mut self.tasks[k];
        t.pinned = pinned;
        t.snoozed_until = until;
        self.pending.insert(
            (t.host.clone(), t.window_id.clone()),
            (pinned, until, Instant::now()),
        );
    }

    /// Open the snooze prompt on the highlighted open task in Inbox.
    fn open_snooze(&mut self) {
        if !self.can_snooze() {
            return;
        }
        let (Some(k), Some(key)) = (self.selected_open_task(), self.selected_key()) else {
            return;
        };
        let t = &self.tasks[k];
        let current = if t.is_snoozed(self.now) {
            t.snoozed_until
        } else {
            0
        };
        let mut z = Snooze {
            key,
            label: t.label(),
            current,
            text: String::new(),
            until: Ok(0),
        };
        z.update(self.now);
        self.moved();
        self.snooze = Some(z);
    }

    /// The prompt's Enter, once the snooze is saved: show it here, moving
    /// on from a task just snoozed to the next.
    fn finish_snooze(&mut self) {
        let Some(z) = self.snooze.take() else { return };
        let Ok(until) = z.until else {
            self.snooze = Some(z);
            return;
        };
        let Some(k) = self.selected_open_task() else {
            return;
        };
        let next = match (until, self.selected) {
            (0, _) | (_, None) => self.selected_key(),
            (_, Some(at)) => {
                let after = (at + 1..self.rows.len()).find(|&i| selectable(&self.rows[i]));
                let before = (0..at).rev().find(|&i| selectable(&self.rows[i]));
                after.or(before).and_then(|i| self.key_of(self.rows[i]))
            }
        };
        self.set_inbox(k, self.tasks[k].pinned, until);
        self.refilter_to(next);
    }

    /// Keys while the snooze prompt is open: type, Enter (see
    /// `finish_snooze`), or Escape or ctrl-c to close it.
    fn snooze_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let now = self.now;
        let Some(z) = &mut self.snooze else { return };
        match k.code {
            KeyCode::Esc => self.snooze = None,
            KeyCode::Char('c') if ctrl => self.snooze = None,
            KeyCode::Enter => {
                self.finish_snooze();
                return;
            }
            KeyCode::Char('u') if ctrl => z.text.clear(),
            KeyCode::Char('w') if ctrl => delete_word(&mut z.text),
            KeyCode::Backspace if alt || ctrl => delete_word(&mut z.text),
            KeyCode::Backspace => {
                z.text.pop();
            }
            KeyCode::Char(c) if !ctrl && !alt => z.text.push(c),
            _ => return,
        }
        if let Some(z) = &mut self.snooze {
            z.update(now);
        }
    }

    /// Pending `agy` `ask_question` prompt for the highlighted agent, while
    /// it is blocked and its loaded preview carries one.
    fn pending_question(&self) -> Option<&[switchyard_core::transcript::PromptQuestion]> {
        let item = self.selected_item()?;
        if self.flat(item).state != "blocked" {
            return None;
        }
        let want = self.preview_want()?;
        self.preview
            .as_ref()
            .filter(|pv| pv.pane == want)?
            .question
            .as_deref()
            .filter(|qs| !qs.is_empty())
    }

    /// Open the reply box on the highlighted agent in Inbox, or the question
    /// card when the agent is blocked on a prompt its preview could read:
    /// an `agy` `ask_question` prompt, or the menu on another agent's screen
    /// (see `transcript::screen_menu`). Any other blocked prompt is refused:
    /// a message would answer it blindly.
    fn open_reply(&mut self) {
        let Some(item) = self.selected_item() else {
            return;
        };
        if self.preview_want().is_none() {
            self.note = Some(Toast::error("highlight an agent to message it"));
            return;
        }
        let Some(key) = self.selected_key() else {
            return;
        };
        let label = self.selected_label();
        if self.flat(item).state == "blocked" {
            if let Some(questions) = self.pending_question().map(ToOwned::to_owned) {
                self.moved();
                let card = match self.question_drafts.remove(&key) {
                    Some(mut draft) if draft.same_questions(&questions) => {
                        draft.label = label;
                        draft
                    }
                    _ => question::QuestionCard::new(key, label, questions),
                };
                self.question = Some(card);
                return;
            }
            self.note = Some(Toast::error(format!(
                "{label} is waiting on a prompt; answer it in its tab"
            )));
            return;
        }
        self.moved();
        let mut prompt = PromptBox::new();
        if let Some(draft) = self.drafts.get(&key) {
            prompt.set_text(draft);
        }
        self.reply = Some(Reply {
            key,
            label,
            prompt,
            history: history::History::default(),
            taken: None,
        });
    }

    /// Close the question card, keeping its draft when `keep_draft` is true.
    fn close_question(&mut self, keep_draft: bool) {
        if let Some(card) = self.question.take() {
            if keep_draft {
                self.question_drafts.insert(card.key.clone(), card);
            } else {
                self.question_drafts.remove(&card.key);
            }
        }
    }

    /// Route a key into the focused question card. Returns the response when
    /// John confirms all answers or confirms skipping.
    fn question_key(&mut self, k: KeyEvent) -> Option<switchyard_core::actions::QuestionResponse> {
        let page = self.page();
        let outcome = self.question.as_mut()?.key(k, page);
        match outcome {
            question::Outcome::Stay => None,
            question::Outcome::Leave => {
                self.close_question(true);
                None
            }
            question::Outcome::Submit(resp) => Some(resp),
            question::Outcome::MoveList(delta) => {
                self.close_question(true);
                self.wrap_step(delta);
                None
            }
            question::Outcome::ScrollPreview(delta) => {
                self.scroll_preview(delta);
                None
            }
            question::Outcome::Scrollback(key) => {
                if key.is_some() {
                    self.close_question(true);
                }
                self.enter_scrollback(key);
                None
            }
            question::Outcome::ToggleSidebar => {
                if self.view == View::Inbox {
                    self.expanded = !self.expanded;
                }
                None
            }
            question::Outcome::ArmArchive => {
                self.close_question(true);
                self.arm_archive();
                None
            }
        }
    }

    /// Non-standalone completion of a submitted question card (mirrors
    /// `finish_reply`).
    fn finish_question(&mut self, resp: &switchyard_core::actions::QuestionResponse) {
        if let Some(card) = self.question.take() {
            self.question_drafts.remove(&card.key);
            let msg = match resp {
                switchyard_core::actions::QuestionResponse::Skip => {
                    format!("skipped question on {}", card.label)
                }
                switchyard_core::actions::QuestionResponse::Answers { .. } => {
                    format!("answered {}", card.label)
                }
            };
            self.note = Some(Toast::info(msg));
        }
    }

    /// Close the reply box, keeping its message as the agent's draft (see
    /// `drafts`); an empty box, or one holding only the suggestion Tab
    /// took, drops it.
    fn close_reply(&mut self) {
        if let Some(r) = self.reply.take() {
            r.prompt.discard();
            let text = r.prompt.text();
            if text.is_empty() || r.taken.as_deref() == Some(&*text) {
                self.drafts.remove(&r.key);
            } else {
                self.drafts.insert(r.key, r.prompt.field.lines().join("\n"));
            }
        }
    }

    /// Close the reply box once its message is sent, dropping the draft
    /// (`switchyard task act message` also removes the prompt file).
    fn sent_reply(&mut self) {
        if let Some(r) = self.reply.take() {
            r.prompt.discard();
            self.drafts.remove(&r.key);
        }
    }

    /// The prompt Claude Code suggests next to the reply box's agent, while
    /// the box is empty and the agent waits for one: the box shows it as
    /// ghost text, Tab or Right takes it and Enter sends it.
    fn reply_suggestion(&self) -> Option<String> {
        let r = self.reply.as_ref()?;
        let waiting = self
            .selected_item()
            .is_some_and(|i| matches!(self.flat_own(i).state, "idle" | "done"));
        if !waiting || !r.prompt.is_empty() {
            return None;
        }
        self.preview
            .as_ref()
            .filter(|pv| pv.pane.window == r.key.1)?
            .suggestion
            .clone()
    }

    /// The reply box's Enter once the message is sent (`switchyard task act
    /// message` also removes the prompt file).
    fn finish_reply(&mut self) {
        self.sent_reply();
    }

    /// Edit the reply box's message in `$VISUAL` or `$EDITOR` (ctrl-g), then
    /// put the saved text back; ctrl-z undoes that.
    fn edit_reply(&mut self, term: &mut DefaultTerminal) -> io::Result<()> {
        let Some(r) = &mut self.reply else {
            return Ok(());
        };
        let before = r.prompt.field.lines().join("\n");
        let fills = [self.p.overlay, self.p.surface];
        let edited = prompt_box::edit_in_editor(
            term,
            &r.prompt,
            &mut self.corners,
            self.cell,
            fills,
            || {},
        )?;
        if let Some(text) = edited.filter(|text| *text != before) {
            r.prompt.clear();
            r.prompt.paste(&text);
        }
        Ok(())
    }

    /// Keys while the reply box has focus: edit it (alt- or shift-Enter for
    /// a newline), scroll the preview with the page keys or shift and the
    /// arrows, Enter (see `finish_reply`), or Escape to leave it (Tab too,
    /// while it's empty and shows no suggestion, or holds only the one Tab
    /// took; see `reply_suggestion`).
    /// ctrl-c clears the message, then leaves the box;
    /// ctrl-g edits it in the editor (see `edit_reply`).
    fn reply_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let newline = k
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
        let page = self.page();
        let arrow = k.modifiers.is_empty() && matches!(k.code, KeyCode::Up | KeyCode::Down);
        let messages = if arrow {
            self.reply_messages()
        } else {
            Vec::new()
        };
        let ghost = self.reply_suggestion();
        let Some(r) = &mut self.reply else { return };
        // The slash-command menu, while open, has Tab, the arrows and Escape.
        if r.prompt.menu_key(k) {
            return;
        }
        // Up on the first row recalls an earlier message, Down on the last a
        // later one; elsewhere they move the cursor.
        if arrow {
            let before = r.prompt.field.cursor();
            r.prompt.key(k);
            if r.prompt.field.cursor() == before {
                let recalled = if k.code == KeyCode::Up {
                    r.history
                        .older(&messages, &r.prompt.field.lines().join("\n"))
                } else {
                    r.history.newer(&messages)
                };
                if let Some(text) = recalled {
                    r.prompt.set_text(&text);
                }
            }
            return;
        }
        // Tab or Right takes Claude's suggestion into the empty box.
        if let Some(g) = ghost
            .filter(|_| k.modifiers.is_empty() && matches!(k.code, KeyCode::Tab | KeyCode::Right))
        {
            r.prompt.set_text(&g);
            r.taken = Some(g);
            return;
        }
        let untouched = r.prompt.is_empty() || r.taken.as_deref() == Some(&*r.prompt.text());
        match k.code {
            KeyCode::Esc => self.close_reply(),
            KeyCode::Tab | KeyCode::BackTab if untouched => self.close_reply(),
            KeyCode::Tab | KeyCode::BackTab => {}
            KeyCode::Enter if newline => r.prompt.field.insert_newline(),
            KeyCode::Enter => self.finish_reply(),
            KeyCode::Char('c') if ctrl && !r.prompt.is_empty() => r.prompt.clear(),
            KeyCode::Char('c') if ctrl => self.close_reply(),
            KeyCode::Char('v') if ctrl => self.enter_scrollback(None),
            // ctrl-s collapses or expands the sidebar, keeping the box.
            KeyCode::Char('s') if ctrl && self.view == View::Inbox => {
                self.expanded = !self.expanded;
            }
            // ctrl-j and ctrl-k leave the box for the list and move in it;
            // ctrl-u and ctrl-d leave it for scrollback, half a page along.
            KeyCode::Char(c @ ('j' | 'k')) if ctrl => {
                self.close_reply();
                self.wrap_step(if c == 'j' { 1 } else { -1 });
            }
            KeyCode::Char('u' | 'd') if ctrl => {
                self.close_reply();
                self.enter_scrollback(Some(k));
            }
            // ctrl-x leaves it to arm an archive of its agent's task.
            KeyCode::Char('x') if ctrl => {
                self.close_reply();
                self.arm_archive();
            }
            KeyCode::Char('g') if ctrl => self.edit_requested = true,
            KeyCode::PageUp => self.scroll_preview(page),
            KeyCode::PageDown => self.scroll_preview(-page),
            KeyCode::Up if shift => self.scroll_preview(3),
            KeyCode::Down if shift => self.scroll_preview(-3),
            _ => r.prompt.key(k),
        }
    }

    /// What John said earlier in the reply box's session, oldest first, as
    /// far back as its transcript goes.
    fn reply_messages(&self) -> Vec<String> {
        let Some(r) = &self.reply else {
            return Vec::new();
        };
        self.preview
            .as_ref()
            .filter(|pv| pv.pane.window == r.key.1)
            .map(preview::Preview::user_messages)
            .unwrap_or_default()
    }

    /// Give the reply box its agent's slash commands, once the transcript
    /// has said where the agent runs: fetched in the background the first
    /// time, then kept for the picker's life.
    fn sync_commands(&mut self) {
        while let Ok((agent, got)) = self.commands_rx.try_recv() {
            let list = got.unwrap_or_else(|e| {
                log(&format!(
                    "slash commands for {} on {}: {e}",
                    agent.harness, agent.host
                ));
                Vec::new()
            });
            self.commands.insert(agent, Some(list));
        }
        let Some(r) = &mut self.reply else { return };
        if r.prompt.has_commands() {
            return;
        }
        let Some(agent) = self
            .preview
            .as_ref()
            .filter(|pv| pv.pane.window == r.key.1)
            .and_then(|pv| pv.agent.clone())
        else {
            return;
        };
        match self.commands.get(&agent) {
            Some(Some(list)) => r
                .prompt
                .set_commands(list.clone(), commands::anywhere(&agent.harness)),
            Some(None) => {}
            None => {
                self.commands.insert(agent.clone(), None);
                let tx = self.commands_tx.clone();
                std::thread::spawn(move || {
                    let got =
                        commands::fetch(&agent.host, &agent.profile, &agent.harness, &agent.dir);
                    let _ = tx.send((agent, got));
                });
            }
        }
    }

    /// Keep the reply box's message in its prompt file as it is typed.
    fn save_reply(&mut self) {
        if let Some(r) = &mut self.reply {
            r.prompt.save();
        }
    }

    // ------------------------------------------------------------ keys

    fn key(&mut self, k: KeyEvent) {
        let k = self.list_letter(k);
        if let Some(h) = &mut self.help {
            if h.key(k) == help::Outcome::Close {
                self.help = None;
            }
            return;
        }
        if k.code == KeyCode::F(1) {
            self.help = Some(help::Help::default());
            return;
        }
        if self.projects.is_some() {
            return self.projects_key(k);
        }
        // standalone_key runs what the float asks for before it gets here.
        if self.items.is_some() {
            self.items_key(k);
            return;
        }
        if self.harness.is_some() {
            self.harness_key(k);
            return;
        }
        if self.move_host.is_some() {
            self.move_host_key(k);
            return;
        }
        if self.snooze.is_some() {
            return self.snooze_key(k);
        }
        // Scrollback has the keys over the reply box it was entered from,
        // which gets them back when it ends.
        if self.scrollback.is_some() {
            return self.scrollback_key(k);
        }
        if self.question.is_some() {
            if let Some(resp) = self.question_key(k) {
                self.finish_question(&resp);
            }
            return;
        }
        if self.reply.is_some() {
            return self.reply_key(k);
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if self.view == View::Search {
            let page = usize::try_from(self.page()).unwrap_or(1);
            match self.search.key(k, &self.tasks, page) {
                search::Outcome::Pass => {}
                search::Outcome::RunSearch => {
                    if self.feed.is_some() {
                        let stores = self.search_stores();
                        self.search.start(stores);
                    }
                    return;
                }
                search::Outcome::FocusTask(idx) => {
                    self.focus_task_from_search(idx);
                    return;
                }
                search::Outcome::Copy(text, note) => {
                    self.copied = Some(text);
                    self.note = Some(Toast::info(note));
                    return;
                }
                search::Outcome::Refuse(why) => {
                    self.note = Some(Toast::error(why));
                    return;
                }
                search::Outcome::Stay | search::Outcome::GoOrResume(_) => return,
            }
        }
        // ctrl-x arms an archive; on a worktree with uncommitted changes, the
        // next ctrl-x (typed by the config when Enter answers `ask`) moves on
        // to "are you sure". Enter and Escape never get here.
        if matches!(k.code, KeyCode::Char('x') if ctrl) && self.view != View::Work {
            self.arm_archive();
            return;
        }
        // ctrl-c arms an interrupt of a working agent; Enter sends it.
        if matches!(k.code, KeyCode::Char('c') if ctrl) && self.view == View::Inbox {
            self.arm_interrupt();
            return;
        }
        // ctrl-f in Inbox arms a suspend of an open task (keeps worktree);
        // Enter runs it.
        if matches!(k.code, KeyCode::Char('f') if ctrl) && self.view == View::Inbox {
            self.arm_suspend();
            return;
        }
        // standalone_key acts on Enter before it gets here.
        if k.code == KeyCode::Enter {
            self.armed = Armed::No;
            return;
        }
        let was_armed = self.armed != Armed::No;
        self.armed = Armed::No;
        if was_armed && k.code == KeyCode::Esc {
            return;
        }
        if self.view == View::Usage && self.usage_key(k) {
            return;
        }
        self.list_key(k);
    }

    /// Plain `j` and `k` act as ctrl-j and ctrl-k while the list has the
    /// keys: no search focused, and no float, prompt or reply box open.
    fn list_letter(&self, k: KeyEvent) -> KeyEvent {
        let plain = k.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        if !plain
            || !matches!(k.code, KeyCode::Char('j' | 'k'))
            || self.searching
            || self.quick
            || self.help.is_some()
            || self.scrollback.is_some()
            || self.items.is_some()
            || self.harness.is_some()
            || self.move_host.is_some()
            || self.projects.is_some()
            || self.snooze.is_some()
            || self.reply.is_some()
            || self.question.is_some()
            || (self.view == View::Work && self.work.chooser.is_some())
            || (self.view == View::Search && self.search.typing)
        {
            return k;
        }
        KeyEvent::new(k.code, KeyModifiers::CONTROL)
    }

    /// ctrl-x: arm the selected task's archive, or move an armed archive of
    /// a dirty or active-layer worktree on to forcing it; a note says why when
    /// it can't.
    fn arm_archive(&mut self) {
        let warn = self.selected_task().is_some_and(Task::archive_warning);
        if !self.armable() {
            let why = if self.selected_task().is_some() {
                "its worktree is already gone: nothing to archive"
            } else {
                "no agent here: ctrl-x archives agent tabs"
            };
            self.note = Some(Toast::error(why));
        }
        self.armed = match self.armed {
            _ if !self.armable() => Armed::No,
            Armed::Archive | Armed::Force if warn => Armed::Force,
            armed if armed.archives() => armed,
            _ => Armed::Archive,
        };
    }

    /// Whether the highlighted row is an agent that is working, so ctrl-c
    /// can interrupt it.
    fn interruptible(&self) -> bool {
        self.preview_want().is_some()
            && self
                .selected_item()
                .is_some_and(|i| self.flat_own(i).state == "working")
    }

    /// ctrl-c: arm an interrupt of the highlighted agent, which must be
    /// working; a note says why when it can't. Again disarms it.
    fn arm_interrupt(&mut self) {
        if self.armed == Armed::Interrupt {
            self.armed = Armed::No;
            return;
        }
        self.armed = Armed::No;
        if self.preview_want().is_none() {
            self.note = Some(Toast::error("highlight an agent to interrupt it"));
            return;
        }
        let Some(item) = self.selected_item() else {
            return;
        };
        let label = self.selected_label();
        self.note = match self.flat_own(item).state {
            "working" => {
                self.armed = Armed::Interrupt;
                None
            }
            "blocked" => Some(Toast::error(format!(
                "{label} is waiting on a prompt; Tab answers it"
            ))),
            _ => Some(Toast::error(format!(
                "{label} isn't working: nothing to interrupt"
            ))),
        };
    }

    /// ctrl-f in Inbox: arm suspending the highlighted open task (closes tab,
    /// keeps worktree & session); a note says why when it can't. Again disarms.
    fn arm_suspend(&mut self) {
        if self.armed == Armed::Suspend {
            self.armed = Armed::No;
            return;
        }
        self.armed = Armed::No;
        let Some(task) = self.selected_task() else {
            self.note = Some(Toast::error("highlight an open task to suspend it"));
            return;
        };
        if task.is_suspended() {
            self.note = Some(Toast::error(format!(
                "{} is already suspended; press ⌘⏎ to resume",
                task.label()
            )));
            return;
        }
        if task.ended.is_some() {
            self.note = Some(Toast::error(format!(
                "{} is not open: nothing to suspend",
                task.label()
            )));
            return;
        }
        self.armed = Armed::Suspend;
        self.note = None;
    }

    /// ctrl-y: copy where the highlighted agent's session log is, as
    /// `host:`, `session:` (the harness's session ID) and `log:` (its path
    /// on that host) lines, and show a toast; a toast says why when
    /// there's none.
    fn copy_log(&mut self) {
        let Some(want) = self.preview_want() else {
            self.note = Some(Toast::error("highlight an agent to copy its log path"));
            return;
        };
        let Some(pv) = self.preview.as_ref().filter(|pv| pv.pane == want) else {
            self.note = Some(Toast::error("its transcript hasn't loaded yet"));
            return;
        };
        let Some(log) = pv.log.clone() else {
            self.note = Some(Toast::error("no session log path for this agent"));
            return;
        };
        let host = pv.agent.as_ref().map(|a| a.host.clone());
        let id = log_session_id(&log);
        let host_line = host.as_ref().map(|h| format!("host: {h}\n"));
        let text = format!("{}session: {id}\nlog: {log}", host_line.unwrap_or_default());
        let parts: Vec<&str> = host.as_deref().into_iter().chain([id]).collect();
        self.note = Some(Toast::info(format!(
            "copied {} and log path",
            parts.join(" · ")
        )));
        self.copied = Some(text);
    }

    /// The Usage view's scrolling keys; false for keys it leaves to the
    /// list.
    fn usage_key(&mut self, k: KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.page();
        let delta = match k.code {
            KeyCode::Up | KeyCode::Char('p' | 'k') if k.code == KeyCode::Up || ctrl => Some(-1),
            KeyCode::Down | KeyCode::Char('n' | 'j') if k.code == KeyCode::Down || ctrl => Some(1),
            KeyCode::PageUp => Some(-page),
            KeyCode::PageDown => Some(page),
            KeyCode::Home => {
                self.usage.offset = 0;
                return true;
            }
            KeyCode::End => {
                self.usage.offset = usize::MAX;
                return true;
            }
            _ => None,
        };
        if let Some(delta) = delta {
            self.usage.offset = self.usage.offset.saturating_add_signed(delta);
            return true;
        }
        false
    }

    /// The list's keys: search, moving, views and the floats they open.
    fn list_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let page = self.page();
        if self.view == View::Archive && self.archive_jump(k, ctrl || alt) {
            return;
        }
        if self.list_preview_scroll_key(k, shift) {
            return;
        }
        match k.code {
            // standalone_key acts on ctrl-r and ctrl-t.
            KeyCode::Char('z') if ctrl => self.open_snooze(),
            KeyCode::Char('b') if ctrl => self.open_items(),
            KeyCode::Char('e') if ctrl => self.open_harness(),
            KeyCode::Char('h') if ctrl => self.open_move_host(),
            KeyCode::Tab | KeyCode::BackTab if self.view == View::Inbox => self.open_reply(),
            KeyCode::Char('s') if ctrl && self.view == View::Inbox => {
                self.expanded = !self.expanded;
            }
            KeyCode::Char('v') if ctrl && self.can_scrollback() => self.enter_scrollback(None),
            KeyCode::Char('l') if ctrl && self.view == View::Inbox => self.lens = self.lens.next(),
            KeyCode::Char('y') if ctrl && self.view == View::Inbox => self.copy_log(),
            // ctrl-u and ctrl-d scroll the transcript (or the changes) half
            // a page, in scrollback; search finds a row faster than paging
            // the list.
            KeyCode::Char('u' | 'd') if ctrl && self.view == View::Inbox => {
                self.enter_scrollback(Some(k));
            }
            KeyCode::Char('p') if ctrl => self.step(-1),
            KeyCode::Char('n') if ctrl => self.step(1),
            // ctrl-j and ctrl-k wrap past either end of the list, passing
            // over Inbox's Snoozed rows.
            KeyCode::Char('k') if ctrl => self.wrap_step(-1),
            KeyCode::Char('j') if ctrl => self.wrap_step(1),
            // The archive is long and has no transcript, so ctrl-u and
            // ctrl-d page through it by half a page, as in scrollback.
            KeyCode::Char('u') if ctrl && self.view == View::Archive => {
                self.step(-(page / 2).max(1));
            }
            KeyCode::Char('d') if ctrl && self.view == View::Archive => {
                self.step((page / 2).max(1));
            }
            KeyCode::Char('u') if ctrl => {
                self.query.clear();
                self.refilter();
            }
            KeyCode::Char('w') if ctrl => self.delete_word(),
            KeyCode::Char('o') if ctrl => {
                self.profile = self.profile.next();
                self.refilter();
                if self.view == View::Search
                    && !self.search.last_query.is_empty()
                    && self.feed.is_some()
                {
                    let stores = self.search_stores();
                    self.search.start(stores);
                }
            }
            KeyCode::Char('q') if ctrl => self.toggle_search(),
            KeyCode::Char('a') if ctrl => self.set_view(if self.view == View::Archive {
                View::Inbox
            } else {
                View::Archive
            }),
            KeyCode::Char('s') if ctrl && self.view == View::Archive => {
                self.primary_only = !self.primary_only;
                self.refilter();
            }
            KeyCode::Char('f') if ctrl && self.view == View::Archive => {
                self.kept = !self.kept;
                self.refilter();
            }
            KeyCode::Tab | KeyCode::BackTab if self.view == View::Archive => self.open_projects(),
            KeyCode::Backspace if alt || ctrl => self.delete_word(),
            KeyCode::Backspace => {
                self.query.pop();
                self.refilter();
            }
            KeyCode::Esc => self.list_esc(),
            KeyCode::Char('?') if !ctrl && !alt => self.help = Some(help::Help::default()),
            // `/` focuses the search box; until then, letters do nothing.
            KeyCode::Char('/') if !ctrl && !alt && !self.searching => {
                // Searching brings back the list it searches.
                if self.view == View::Inbox {
                    self.expanded = false;
                }
                self.searching = true;
            }
            KeyCode::Char(c) if !ctrl && !alt && self.searching => {
                self.query.push(c);
                self.moved();
                self.refilter();
            }
            KeyCode::Up if alt => self.jump_group(false),
            KeyCode::Down if alt => self.jump_group(true),
            KeyCode::Right if matches!(self.view, View::Inbox | View::Archive) => self.unfold(),
            KeyCode::Left if matches!(self.view, View::Inbox | View::Archive) => self.fold(),
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::PageUp => self.step(-page),
            KeyCode::PageDown => self.step(page),
            KeyCode::Home => self.edge(false),
            KeyCode::End => self.edge(true),
            _ => {}
        }
    }

    /// Arrow and page keys that enter preview scrollback instead of moving
    /// the list: Shift-scroll over any scrollable preview, or plain movement
    /// while Inbox's preview is expanded. Returns whether `k` was handled.
    fn list_preview_scroll_key(&mut self, k: KeyEvent, shift: bool) -> bool {
        let expanded = self.preview_expanded();
        let shift_scroll = shift && self.can_scrollback();
        if !expanded && !shift_scroll {
            return false;
        }
        let from_top = self.lens != changes::Lens::Transcript || self.preview_want().is_none();
        match k.code {
            KeyCode::Up | KeyCode::PageUp => self.enter_scrollback(Some(k)),
            KeyCode::Home if expanded => self.enter_scrollback(Some(k)),
            KeyCode::Down | KeyCode::PageDown | KeyCode::End if from_top => {
                self.enter_scrollback(Some(k));
            }
            KeyCode::Down | KeyCode::PageDown => {}
            KeyCode::End if expanded => {}
            _ => return false,
        }
        true
    }

    /// Escape in a list view: leave search first, else dismiss a non-progress
    /// notification toast.
    fn list_esc(&mut self) {
        if self.searching {
            self.clear_search();
        } else if self.note.as_ref().is_some_and(|n| !n.is_progress()) {
            self.note = None;
        }
    }

    /// The Archive's vim jumps: `gg` and ctrl-g to the first row, `G` to
    /// the last. Letters only jump outside search, where they don't type.
    /// Whether `k` was one.
    fn archive_jump(&mut self, k: KeyEvent, modified: bool) -> bool {
        let g_typed = std::mem::take(&mut self.g_typed);
        match k.code {
            KeyCode::Char('g') if k.modifiers == KeyModifiers::CONTROL => self.edge(false),
            _ if modified || self.searching => return false,
            KeyCode::Char('g') if g_typed => self.edge(false),
            KeyCode::Char('g') => self.g_typed = true,
            KeyCode::Char('G') => self.edge(true),
            _ => return false,
        }
        true
    }

    /// How far the page keys move: a list's height in rows, less two for
    /// context (two-line rows in the sidebar).
    fn page(&self) -> isize {
        let lines = usize::from(self.list_area.height.saturating_sub(2).max(1));
        let rows = if self.sidebar && !self.expanded {
            (lines / SIDE_ROW_LINES).max(1)
        } else {
            lines
        };
        isize::try_from(rows).unwrap_or(isize::MAX)
    }

    /// Scroll the preview back (positive) or forward; `draw_preview` keeps it
    /// within the capture.
    fn scroll_preview(&mut self, delta: isize) {
        if self.lens == changes::Lens::Transcript && self.preview_want().is_some() {
            self.scroll.0 = self.scroll.0.saturating_add_signed(delta);
        } else {
            self.changes_top.0 = self.changes_top.0.saturating_add_signed(-delta);
        }
    }

    fn delete_word(&mut self) {
        delete_word(&mut self.query);
        self.refilter();
    }

    /// Whether Inbox's preview is expanded (`ctrl-s`), hiding its list or
    /// sidebar. `self.expanded` is Inbox-only so switching to Archive (or
    /// another view) never hides its list or hijacks its navigation keys.
    fn preview_expanded(&self) -> bool {
        self.expanded && self.view == View::Inbox
    }

    fn can_scrollback(&self) -> bool {
        self.view == View::Inbox
    }

    /// Saved calibrated Clef-flash triage verdict on the currently selected task, if any.
    fn saved_triage(&self) -> Option<&switchyard_core::workers_ai::TriageResult> {
        self.selected_task().and_then(|t| t.triage.as_ref())
    }

    /// The highlighted agent's transcript (or the changes the lens shows),
    /// or in Work the highlighted item's side, as text, wrapped as last
    /// drawn, with its sections.
    fn transcript_text(&mut self) -> Option<(Vec<String>, scrollback::Nav)> {
        let p = self.p;
        if self.view == View::Work {
            let link = self.work.selected_link()?;
            return self.work.detail.text(&link, &p, self.now);
        }
        let width = self.transcript.width;
        if width == 0 {
            return None;
        }
        let pane = self.preview_want()?;
        if self.lens != changes::Lens::Transcript {
            let ch = self.changes.as_mut().filter(|c| c.pane == pane)?;
            let lines = ch.lines(self.lens, width, self.now, &p).ok()?;
            let text = lines.iter().map(scrollback::line_text).collect();
            return Some((text, ch.nav()));
        }
        let pv = self.preview.as_mut().filter(|pv| pv.pane == pane)?;
        let lines = pv.lines(width, &p).ok()?;
        let text: Vec<String> = lines.iter().map(scrollback::line_text).collect();
        Some((text, pv.nav()))
    }

    /// Scrollback over the Work view's highlighted item, from the top of
    /// what its side shows.
    fn enter_work_scrollback(&mut self, k: Option<KeyEvent>) {
        let link = self.work.selected_link();
        let (Some(link), Some((lines, nav))) = (link, self.transcript_text()) else {
            self.note = Some(Toast::error("nothing here to scroll through yet"));
            return;
        };
        if lines.is_empty() {
            return;
        }
        let h = self.work.detail.text_area().height as usize;
        let top = self.work.detail.top();
        let mut sb = scrollback::Scrollback::new(self.work.detail.pane(&link), lines.len(), h);
        sb.width = self.work.detail.text_area().width;
        sb.cursor = top.min(lines.len() - 1);
        sb.top = top;
        sb.nav = nav;
        sb.sync(lines.len(), h);
        if let Some(k) = k {
            sb.key(k, &lines, h);
            sb.sync(lines.len(), h);
        }
        self.scrollback = Some(sb);
    }

    /// Scrollback over the transcript, from the bottom of what the preview
    /// shows, then `k` in it.
    fn enter_scrollback(&mut self, k: Option<KeyEvent>) {
        if self.view == View::Work {
            return self.enter_work_scrollback(k);
        }
        let from_top = self.lens != changes::Lens::Transcript;
        let pane = self.preview_want();
        let (Some(pane), Some((lines, nav))) = (pane, self.transcript_text()) else {
            self.note = Some(Toast::error("nothing here to scroll through"));
            return;
        };
        if lines.is_empty() {
            return;
        }
        let h = self.transcript.height as usize;
        let back = if from_top {
            lines
                .len()
                .saturating_sub(h)
                .saturating_sub(self.changes_top.0)
        } else if self.scroll.1.as_ref() == Some(&pane) {
            self.scroll.0
        } else {
            0
        };
        let mut sb = scrollback::Scrollback::new(pane, lines.len(), h);
        sb.width = self.transcript.width;
        sb.nav = nav;
        sb.cursor = sb.cursor.saturating_sub(back);
        sb.sync(lines.len(), h);
        if let Some(k) = k {
            sb.key(k, &lines, h);
            sb.sync(lines.len(), h);
        }
        self.scrollback = Some(sb);
    }

    fn scrollback_key(&mut self, k: KeyEvent) {
        // Tab, in Inbox, leaves for the reply box: back to the one it was
        // entered from, else a new one on the highlighted agent.
        if matches!(k.code, KeyCode::Tab | KeyCode::BackTab) && self.view == View::Inbox {
            self.leave_scrollback();
            if self.reply.is_none() && self.question.is_none() {
                self.open_reply();
            }
            return;
        }
        // ctrl-s, in Inbox, still collapses or expands the sidebar, staying
        // in scrollback, even while a search is being typed.
        if k.code == KeyCode::Char('s')
            && k.modifiers.contains(KeyModifiers::CONTROL)
            && self.view == View::Inbox
        {
            self.expanded = !self.expanded;
            return;
        }
        // ctrl-j and ctrl-k, in Inbox, leave scrollback (and any reply box
        // or question card underneath) and move through the sidebar.
        if let KeyCode::Char(c @ ('j' | 'k')) = k.code
            && k.modifiers.contains(KeyModifiers::CONTROL)
            && self.view == View::Inbox
        {
            self.leave_scrollback();
            self.close_reply();
            self.close_question(true);
            self.wrap_step(if c == 'j' { 1 } else { -1 });
            return;
        }
        let Some((lines, nav)) = self.transcript_text() else {
            return self.leave_scrollback();
        };
        let in_work = self.view == View::Work;
        let height = if in_work {
            self.work.detail.text_area().height
        } else {
            self.transcript.height
        } as usize;
        let Some(sb) = &mut self.scrollback else {
            return;
        };
        sb.nav = nav;
        match sb.key(k, &lines, height) {
            scrollback::Outcome::Stay => sb.sync(lines.len(), height),
            scrollback::Outcome::Exit => self.leave_scrollback(),
            scrollback::Outcome::Copy(from, to) => {
                let text = if !in_work
                    && self.lens == changes::Lens::Transcript
                    && self.preview_want().is_some()
                {
                    self.preview
                        .as_ref()
                        .and_then(|pv| pv.source(from, to))
                        .or_else(|| lines.get(from..=to).map(|l| l.join("\n")))
                } else {
                    lines.get(from..=to).map(|l| l.join("\n"))
                };
                let Some(text) = text else {
                    return self.leave_scrollback();
                };
                let count = text.lines().count();
                let what = format!("{count} line{}", if count == 1 { "" } else { "s" });
                self.yanked(text, &what);
            }
            scrollback::Outcome::Text(text) => {
                let count = text.lines().count();
                let what = if count > 1 {
                    format!("{count} lines")
                } else {
                    let n = text.chars().count();
                    format!("{n} char{}", if n == 1 { "" } else { "s" })
                };
                self.yanked(text, &what);
            }
        }
    }

    /// Copy `text` (`what` it is, for the note) and leave scrollback for
    /// the reply box, in Inbox, to paste it in: the one it was entered
    /// from, else a new one on the highlighted agent. Elsewhere it leaves
    /// for the picker.
    fn yanked(&mut self, text: String, what: &str) {
        self.copied = Some(text);
        self.leave_scrollback();
        self.note = None;
        if self.view == View::Inbox && self.reply.is_none() && self.question.is_none() {
            self.open_reply();
        }
        // Why there is no reply box, if there is none, after the copy.
        let why = self.note.take().map(|n| format!(" · {}", n.text));
        self.note = Some(Toast::from_note(
            format!("copied {what}{}", why.as_deref().unwrap_or_default()),
            why.is_some(),
        ));
    }

    /// Back to the live end of the transcript.
    /// Leave scrollback: the transcript back at its end, the changes where
    /// scrollback left them.
    fn leave_scrollback(&mut self) {
        match self.scrollback.take() {
            Some(sb) if sb.pane.target == "work" => self.work.detail.set_top(sb.top),
            Some(sb) if self.lens != changes::Lens::Transcript => {
                self.changes_top.0 = sb.top;
                self.changes_top.2 = sb.width;
            }
            _ => {}
        }
        self.scroll.0 = 0;
    }

    // ------------------------------------------------------------ drawing

    fn draw(&mut self, f: &mut Frame) {
        self.reply_card = None;
        let chips = self.header_chips();
        let room = (f.area().width as usize)
            .saturating_sub(4)
            .saturating_sub(spans_width(&chips));
        let badge = self.mode_badge();
        let room = room.saturating_sub(spans_width(&badge));
        let mut top = self.view_strip(room);
        top.extend(badge);
        if !chips.is_empty() {
            if top.is_empty() {
                top.push(Span::raw(" "));
            }
            top.extend(chips);
        }
        let inner = draw::frame_spans(f, &self.p, top, "", Margin::new(2, 1), self.border());
        // Down to the bottom border, which holds the footer.
        let content = Rect {
            height: inner.height + 1,
            ..inner
        };
        self.sidebar = !self.quick
            && self.view == View::Inbox
            && content.width >= SIDEBAR_MIN_WIDTH
            && content.height >= 10;
        if self.sidebar {
            self.draw_split(f, content);
        } else {
            self.draw_stacked(f, content);
        }
        self.draw_footer_in_border(f);
        // The slash-command menu goes over everything but toasts and the keys float.
        if let (Some((card, bounds)), Some(r)) = (self.reply_card, &mut self.reply) {
            r.prompt.draw_menu(f, &self.p, card, bounds);
        }
        if let Some(note) = &self.note {
            let dismiss = self.esc_dismisses_toast().then_some("esc");
            toast::draw(f, &self.p, inner, note, tick(self.started), dismiss);
        }
        if self.help.is_some() {
            let sections = self.help_sections();
            let p = self.p;
            if let Some(h) = &mut self.help {
                h.draw(f, &p, inner, &sections);
            }
        }
    }

    /// Whether plain Escape currently dismisses a visible toast (rather than
    /// closing a modal, search, reply box, scrollback, armed action, or the
    /// quick float).
    fn esc_dismisses_toast(&self) -> bool {
        !self.quick
            && self.help.is_none()
            && self.scrollback.is_none()
            && self.items.is_none()
            && self.harness.is_none()
            && self.move_host.is_none()
            && self.projects.is_none()
            && self.snooze.is_none()
            && self.reply.is_none()
            && self.question.is_none()
            && !self.searching
            && self.armed == Armed::No
            && !(self.view == View::Work
                && (self.work.chooser.is_some() || self.work.armed_item().is_some()))
            && !(self.view == View::Search && self.search.typing)
    }

    /// Drop the active toast once its TTL has elapsed.
    fn expire_note(&mut self) {
        if self
            .note
            .as_ref()
            .is_some_and(|n| n.expired(Instant::now()))
        {
            self.note = None;
        }
    }

    /// Inbox, with room: the sidebar of every open tab and agent on the left
    /// (search over its list), and the highlighted one on the right: its
    /// name and status message, its transcript, and the reply box under it.
    /// ctrl-s collapses the sidebar, giving the right side the whole width.
    fn draw_split(&mut self, f: &mut Frame, area: Rect) {
        let p = self.p;
        let main = if self.expanded {
            area
        } else {
            let w = (area.width * 3 / 10).clamp(SIDEBAR_MIN, SIDEBAR_MAX);
            let [side, gap, main] = Layout::horizontal([
                Constraint::Length(w),
                Constraint::Length(3),
                Constraint::Min(0),
            ])
            .areas(area);
            let [search, rule, list] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .areas(side);
            self.draw_search(f, search);
            draw::rule(f, &p, rule);
            self.draw_list(f, list);
            let buf = f.buffer_mut();
            for y in gap.y..gap.y + gap.height {
                buf[(gap.x + 1, y)]
                    .set_symbol("│")
                    .set_style(Style::new().fg(p.hl_med));
            }
            main
        };
        let head_h = self.detail_rows(main.width);
        let max_card = main.height.saturating_sub(head_h + 4);
        let card_h = if self.reply_hidden() {
            0
        } else if let Some(q) = &self.question {
            q.desired_height(main.width, max_card)
        } else {
            let rows = match &self.reply {
                Some(r) => r.prompt.rows(main.width, REPLY_MIN_ROWS, REPLY_MAX_ROWS),
                None => 1,
            };
            (rows + prompt_box::CHROME_ROWS).min(max_card)
        };
        let [head, rule, pane, _, card] = Layout::vertical([
            Constraint::Length(head_h),
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(u16::from(card_h > 0)),
            Constraint::Length(card_h),
        ])
        .areas(main);
        if self.expanded {
            // Page keys page through the transcript.
            self.list_area = pane;
        }
        self.draw_detail(f, head);
        if let Some((badge, color)) = self
            .preview_want()
            .is_some()
            .then(|| self.triage_badge())
            .flatten()
            && str_width(&badge) + 5 <= rule.width as usize
        {
            let fill = (rule.width as usize) - str_width(&badge) - 4;
            f.render_widget(
                Line::from(vec![
                    Span::styled("─".repeat(fill), Style::new().fg(p.overlay)),
                    Span::raw(" "),
                    Span::styled(badge, Style::new().fg(color)),
                    Span::styled(" ──", Style::new().fg(p.overlay)),
                ]),
                rule,
            );
        } else {
            draw::rule(f, &p, rule);
        }
        self.draw_transcript(f, pane);
        if self.question.is_some() {
            if card_h >= prompt_box::CHROME_ROWS + 2 {
                self.draw_question(f, card);
            }
        } else if card_h > prompt_box::CHROME_ROWS {
            self.draw_reply(f, card, card_h - prompt_box::CHROME_ROWS);
        }
        self.draw_projects(f, main);
        self.draw_items(f, main);
        self.draw_harness(f, main);
        self.draw_move_host(f, main);
        self.draw_snooze(f, main);
    }

    /// Rows the right side's header takes in `width`: the name line, an
    /// optional parent breadcrumb, its work items' titles (at most
    /// `DETAIL_LINK_ROWS`), then the status message wrapped to at most
    /// `DETAIL_MSG_ROWS`.
    fn detail_rows(&self, width: u16) -> u16 {
        let Some(item) = self.selected_item() else {
            return 1;
        };
        let t = self.flat(item);
        let crumb = u16::from(!self.lineage_of(item).is_empty());
        let titles = cells(titled(t.links).count());
        let watchdog = u16::from(t.watchdog.is_some());
        if t.msg.is_empty() {
            return 1 + crumb + titles + watchdog;
        }
        1 + crumb
            + titles
            + watchdog
            + cells(
                preview::wrap(t.msg, (width as usize).saturating_sub(2).max(1))
                    .len()
                    .min(DETAIL_MSG_ROWS),
            )
    }

    /// The right side's header: the highlighted row's status, project and
    /// name, with its work items, host and age on the right (a plain tab's
    /// folder), then its parent breadcrumb, work items' titles and whole
    /// status message.
    fn draw_detail(&self, f: &mut Frame, area: Rect) {
        let p = &self.p;
        let Some(item) = self.selected_item() else {
            f.render_widget(
                Line::styled(" Nothing highlighted", Style::new().fg(p.muted)),
                area,
            );
            return;
        };
        let t = self.flat(item);
        let lineage = self.lineage_of(item);
        let crumb = u16::from(!lineage.is_empty());
        let titles = cells(titled(t.links).count());
        let wd_rows = u16::from(t.watchdog.is_some());
        let [line, crumb_area, titles_area, wd_area, msg_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(crumb),
            Constraint::Length(titles),
            Constraint::Length(wd_rows),
            Constraint::Min(0),
        ])
        .areas(area);
        if !lineage.is_empty() {
            f.render_widget(
                self.lineage_line(&lineage, crumb_area.width as usize),
                crumb_area,
            );
        }
        let lines: Vec<Line> = titled(t.links)
            .map(|l| self.title_line(l, home_repo(t.links), titles_area.width as usize))
            .collect();
        f.render_widget(Paragraph::new(lines), titles_area);
        if let Some(wd) = t.watchdog {
            let color = if wd.exhausted { p.love } else { p.foam };
            let reason = if wd.reason.is_empty() {
                String::new()
            } else {
                format!(" ({})", wd.reason)
            };
            let text = if wd.exhausted {
                format!(
                    "  ↻ watchdog paused after {}/{} retries{reason}",
                    wd.retries, wd.max_retries
                )
            } else {
                format!(
                    "  ↻ watchdog auto-resumed ({}/{}){reason}",
                    wd.retries, wd.max_retries
                )
            };
            f.render_widget(Line::styled(text, Style::new().fg(color)), wd_area);
        }
        let plain = self.is_plain_tab(item);
        let (glyph, color, verb) = self.status_of(&t, item, tick(self.started));
        let (right, right_w) = match item {
            Item::Tab(tab) if plain => {
                let room = (area.width as usize).saturating_sub(str_width(t.name) + 6);
                let right = self.tab_right(tab, &[], p.base, true, room);
                let w = right.iter().map(|s| str_width(&s.content)).sum();
                (right, w)
            }
            _ => self.right_spans(&t, p.base, verb, area.width, None),
        };
        let mut left = vec![Span::styled(format!("{glyph} "), Style::new().fg(color))];
        let mut room = (area.width as usize).saturating_sub(2 + right_w + 1);
        let (project, _) = self.project_of(item);
        if !project.is_empty() && str_width(&project) + 4 < room / 2 {
            room -= str_width(&project) + 3;
            left.push(Span::styled(project, Style::new().fg(p.iris)));
            left.push(Span::styled(" / ", Style::new().fg(p.muted)));
        }
        let bold = Style::new().fg(p.text).add_modifier(Modifier::BOLD);
        left.extend(highlight(t.name, &[], room, false, bold, bold));
        f.render_widget(Line::from(left), line);
        f.render_widget(Line::from(right).right_aligned(), line);
        if t.msg.is_empty() || msg_area.height == 0 {
            return;
        }
        let style = Style::new().fg(if t.state == "blocked" {
            p.gold
        } else {
            p.subtle
        });
        let width = (msg_area.width as usize).saturating_sub(2).max(1);
        let mut wrapped = preview::wrap(t.msg, width);
        let max = msg_area.height as usize;
        if wrapped.len() > max {
            wrapped.truncate(max);
            if let Some(last) = wrapped.last_mut() {
                let keep: String = last.chars().take(width.saturating_sub(1)).collect();
                *last = format!("{keep}…");
            }
        }
        let lines: Vec<Line> = wrapped
            .into_iter()
            .map(|l| Line::styled(format!("  {l}"), style))
            .collect();
        f.render_widget(Paragraph::new(lines), msg_area);
    }

    /// A child task's ancestor breadcrumb (`  ↳ root › parent`), clipped to
    /// `width`, for the detail header.
    fn lineage_line(&self, lineage: &[Item], width: usize) -> Line<'static> {
        let p = &self.p;
        let muted = Style::new().fg(p.muted);
        let subtle = Style::new().fg(p.subtle);
        let mut spans = vec![Span::styled("  ↳ ", muted)];
        let mut room = width.saturating_sub(4);
        for (i, &up) in lineage.iter().enumerate() {
            if i > 0 {
                if room <= 3 {
                    break;
                }
                spans.push(Span::styled(" › ", muted));
                room -= 3;
            }
            let clipped = preview::clip_width(self.flat(up).name, room);
            let used = str_width(&clipped);
            spans.push(Span::styled(clipped, subtle));
            room = room.saturating_sub(used);
            if room == 0 {
                break;
            }
        }
        Line::from(spans)
    }

    /// A work item's ref and title, clipped to `width`, for the headers.
    fn title_line(&self, l: &Link, home: Option<&str>, width: usize) -> Line<'static> {
        let p = &self.p;
        let short = l.name(home);
        let room = width.saturating_sub(str_width(&short) + 4);
        Line::from(vec![
            Span::styled(format!("  {short}  "), Style::new().fg(p.muted)),
            Span::styled(
                preview::clip_width(&l.title, room),
                Style::new().fg(p.subtle),
            ),
        ])
    }

    /// The other views, and Inbox without room for the sidebar: the search
    /// over the list, with Inbox's preview and reply box under it.
    fn draw_stacked(&mut self, f: &mut Frame, area: Rect) {
        let [search, rule, _, body] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
        ])
        .areas(area);
        self.draw_search(f, search);
        draw::rule(f, &self.p, rule);
        // The reply box keeps the bottom of Inbox, under the preview, with
        // one text row until Tab moves into it.
        let mut reply_card = None;
        let body = if !self.quick
            && self.view == View::Inbox
            && !self.reply_hidden()
            && body.height >= prompt_box::CHROME_ROWS + 4
        {
            let max_card = body.height.saturating_sub(3);
            let h = if let Some(q) = &self.question {
                q.desired_height(body.width, max_card)
            } else {
                let rows = match &self.reply {
                    Some(r) => r.prompt.rows(body.width, REPLY_MIN_ROWS, REPLY_MAX_ROWS),
                    None => 1,
                };
                (rows + prompt_box::CHROME_ROWS).min(max_card)
            };
            let [rest, card] =
                Layout::vertical([Constraint::Min(0), Constraint::Length(h)]).areas(body);
            reply_card = Some((card, h.saturating_sub(prompt_box::CHROME_ROWS)));
            rest
        } else {
            body
        };
        if self.view == View::Work {
            self.list_area = body;
            let p = self.p;
            let split = !self.quick && body.width >= SIDEBAR_MIN_WIDTH;
            let sb = self
                .scrollback
                .as_mut()
                .filter(|sb| sb.pane.target == "work");
            self.work.draw(f, body, &p, tick(self.started), split, sb);
        } else if self.view == View::Usage {
            self.list_area = body;
            let profile = match self.profile {
                Profile::All => None,
                p => Some(p.name()),
            };
            self.usage
                .draw(f, body, &self.p, self.now, &self.query, profile);
        } else if self.view == View::Search {
            self.list_area = body;
            let p = self.p;
            let ctx = search::DrawCtx {
                palette: &p,
                tasks: &self.tasks,
                stores: self.search_stores(),
                now: self.now,
                tick: tick(self.started),
            };
            self.search.draw(f, body, &ctx);
        } else if let Some((list, pane)) = self.preview_split(body) {
            if self.preview_expanded() {
                // Page keys page through the preview.
                self.list_area = pane;
            } else {
                self.draw_list(f, list);
            }
            self.draw_preview(f, pane);
        } else {
            self.draw_list(f, body);
        }
        if let Some((card, rows)) = reply_card {
            if self.question.is_some() {
                self.draw_question(f, card);
            } else {
                self.draw_reply(f, card, rows);
            }
        }
        // Over the reply box, so their backdrop dims it too.
        self.draw_projects(f, body);
        self.draw_items(f, body);
        self.draw_harness(f, body);
        self.draw_move_host(f, body);
        self.draw_snooze(f, body);
    }

    /// Inbox's list and the preview under it, when there is room for both:
    /// four fifths of the height for the preview, the transcript being
    /// what John reads, and the rest for the list; expanded (ctrl-s), the
    /// preview alone. The preview stays while John moves, whatever the
    /// row, so the list doesn't change height under him.
    fn preview_split(&self, body: Rect) -> Option<(Rect, Rect)> {
        if self.quick || self.view != View::Inbox {
            return None;
        }
        if self.preview_expanded() {
            return Some((Rect { height: 0, ..body }, body));
        }
        let replying = self.reply.is_some() || self.question.is_some();
        if body.height < if replying { 12 } else { 15 } {
            return None;
        }
        let pane = body.height * 4 / 5;
        let [list, _, preview] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(1),
            Constraint::Length(pane),
        ])
        .areas(body);
        Some((list, preview))
    }

    /// Confident Clef-flash triage verdict badge and accent colour for the
    /// highlighted task, if available.
    fn triage_badge(&self) -> Option<(String, Color)> {
        let p = &self.p;
        let t = self.saved_triage()?;
        let label = changes::triage_summary(t)?;
        let color = match t.label {
            switchyard_core::workers_ai::TriageLabel::ReadyToWrap => p.foam,
            switchyard_core::workers_ai::TriageLabel::StuckInLoop => p.love,
            switchyard_core::workers_ai::TriageLabel::NeedsHumanDecision
            | switchyard_core::workers_ai::TriageLabel::BlockedOnPrompt => p.gold,
        };
        Some((label, color))
    }

    /// The highlighted agent's transcript (see preview.rs) under a rule
    /// naming it, scrolled to its end until John scrolls back.
    fn draw_preview(&mut self, f: &mut Frame, area: Rect) {
        let p = self.p;
        let p = &p;
        let [head, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
        let want = self.preview_want();
        let flat = want
            .is_some()
            .then(|| self.selected_item())
            .flatten()
            .map(|i| self.flat(i));
        let triage = want.is_some().then(|| self.triage_badge()).flatten();
        let triage_reserve = triage.as_ref().map_or(0, |(label, _)| str_width(label) + 5);
        let mut spans = vec![Span::styled("── ", Style::new().fg(p.overlay))];
        match &flat {
            Some(t) => {
                if !t.project.is_empty() && t.project != t.name {
                    spans.push(Span::styled(
                        format!("{} ", t.project),
                        Style::new().fg(p.subtle),
                    ));
                }
                spans.push(Span::styled(
                    format!("{} ", t.name),
                    Style::new().fg(p.text).add_modifier(Modifier::BOLD),
                ));
                // Its first work item's title, where there is room.
                let used: usize = spans.iter().map(|s| str_width(&s.content)).sum();
                if let Some(l) = titled(t.links).next() {
                    let short = l.name(home_repo(t.links));
                    let room = (head.width as usize)
                        .saturating_sub(used + str_width(&short) + 6 + triage_reserve);
                    if room >= 12 {
                        spans.push(Span::styled(
                            format!("· {short} "),
                            Style::new().fg(p.muted),
                        ));
                        spans.push(Span::styled(
                            format!("{} ", preview::clip_width(&l.title, room)),
                            Style::new().fg(p.subtle),
                        ));
                    }
                }
            }
            None => spans.push(Span::styled("Preview ", Style::new().fg(p.muted))),
        }
        let used: usize = spans.iter().map(|s| str_width(&s.content)).sum();
        let total_w = head.width as usize;
        if let Some((badge, color)) = triage
            && used + str_width(&badge) + 5 <= total_w
        {
            let fill = total_w - used - str_width(&badge) - 4;
            spans.push(Span::styled("─".repeat(fill), Style::new().fg(p.overlay)));
            spans.push(Span::raw(" "));
            spans.push(Span::styled(badge, Style::new().fg(color)));
            spans.push(Span::styled(" ──", Style::new().fg(p.overlay)));
        } else {
            spans.push(Span::styled(
                "─".repeat(total_w.saturating_sub(used)),
                Style::new().fg(p.overlay),
            ));
        }
        f.render_widget(Line::from(spans), head);
        self.draw_transcript(f, body);
    }

    /// The highlighted agent's model and context size, for the foot of the
    /// reply box, once its transcript has come and says.
    fn tokens_label(&self) -> Option<String> {
        let want = self.preview_want()?;
        let pv = self.preview.as_ref().filter(|pv| pv.pane == want)?;
        let model = pv.model.as_deref().map(preview::model_label);
        match (model, pv.tokens.map(preview::tokens_label)) {
            (Some(m), Some(t)) => Some(format!("{m} · {t}")),
            (Some(m), None) => Some(m.to_string()),
            (None, t) => t,
        }
    }

    /// The highlighted agent's transcript (or changes), scrolled to its
    /// end until John scrolls back.
    fn draw_transcript(&mut self, f: &mut Frame, screen: Rect) {
        let p = self.p;
        let p = &p;
        let muted = |text: &str| vec![Line::styled(text.to_string(), Style::new().fg(p.muted))];
        let want = self.preview_want();
        // Scrollback is for one agent's preview.
        if self
            .scrollback
            .as_ref()
            .is_some_and(|sb| Some(&sb.pane) != want.as_ref())
        {
            self.leave_scrollback();
        }
        let Some(pane) = want else {
            let why = match self.selected_item() {
                Some(Item::Task(k)) if self.tasks[k].is_suspended() => {
                    "Suspended — press ⌘⏎ to resume (worktree preserved)"
                }
                Some(Item::Task(_)) => "This task has no tab listed",
                _ => "Highlight an agent to see what it has been saying",
            };
            return draw::centered(f, screen, muted(why));
        };
        // A new agent starts at the end of its transcript.
        if self.scroll.1.as_ref() != Some(&pane) {
            self.scroll = (0, Some(pane.clone()), 0);
        }
        if self.lens != changes::Lens::Transcript {
            return self.draw_changes(f, screen, &pane);
        }
        // Leave a column for the scrollbar.
        let text = Rect {
            width: screen.width.saturating_sub(2),
            ..screen
        };
        let old_h = self.transcript.height as usize;
        self.transcript = text;
        let Some(pv) = self.preview.as_mut().filter(|pv| pv.pane == pane) else {
            return draw::centered(f, screen, muted("Loading the transcript…"));
        };
        let anchors = TranscriptAnchors::capture(
            pv,
            self.scrollback.as_ref(),
            (self.scroll.0, self.scroll.2),
            old_h,
            text.width,
            p,
        );
        if let Err(e) = pv.lines(text.width, p) {
            return draw::centered(f, screen, muted(e));
        }
        let lines = pv.drawn_lines();
        let h = text.height as usize;
        anchors.apply(
            pv,
            lines.len(),
            text,
            self.scrollback.as_mut(),
            &mut self.scroll.0,
        );
        if let Some(sb) = &mut self.scrollback {
            return draw_scrollback(f, p, screen, text, lines, sb);
        }
        let top = lines.len().saturating_sub(h);
        self.scroll.0 = self.scroll.0.min(top);
        self.scroll.2 = text.width;
        let skip = top - self.scroll.0;
        f.render_widget(
            Paragraph::new(lines[skip..lines.len().min(skip + h)].to_vec()),
            text,
        );
        if lines.len() > h {
            draw::scrollbar(f, p, screen, skip, lines.len());
        }
    }

    /// The highlighted task's changes, under a line naming the lenses
    /// (the one on lit) and summing up what it shows; from their top until
    /// John scrolls.
    fn draw_changes(&mut self, f: &mut Frame, area: Rect, pane: &preview::Pane) {
        let p = self.p;
        let p = &p;
        let muted = |text: &str| vec![Line::styled(text.to_string(), Style::new().fg(p.muted))];
        let [head, screen] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
        // Leave a column for the scrollbar.
        let text = Rect {
            width: screen.width.saturating_sub(2),
            ..screen
        };
        self.transcript = text;
        let lens = self.lens;
        let key = (pane.clone(), lens);
        if self.changes_top.1.as_ref() != Some(&key) {
            self.changes_top = (0, Some(key), text.width);
        }
        let ch = self.changes.as_mut().filter(|c| c.pane == *pane);
        let mut spans = Vec::new();
        for l in changes::Lens::ALL {
            let style = if l == lens {
                Style::new().fg(p.iris).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(p.muted)
            };
            spans.push(Span::styled(l.name(), style));
            spans.push(Span::raw("  "));
        }
        if let Some(sum) = ch.as_ref().and_then(|c| c.summary(lens)) {
            let used: usize = spans.iter().map(|s| str_width(&s.content)).sum();
            let room = (head.width as usize).saturating_sub(used);
            spans.push(Span::styled(
                preview::clip_width(&sum, room),
                Style::new().fg(p.subtle),
            ));
        }
        f.render_widget(Line::from(spans), head);
        let Some(ch) = ch else {
            return draw::centered(f, screen, muted("Reading the changes…"));
        };
        let anchors = ChangesAnchors::capture(
            ch,
            lens,
            self.now,
            self.scrollback.as_ref(),
            (self.changes_top.0, self.changes_top.2),
            text.width,
            p,
        );
        match ch.lines(lens, text.width, self.now, p) {
            Err(e) => draw::centered(f, screen, muted(e)),
            Ok(lines) => {
                anchors.apply(
                    lines,
                    text,
                    self.scrollback.as_mut(),
                    &mut self.changes_top.0,
                    &mut self.changes_top.2,
                );
                if let Some(sb) = &mut self.scrollback {
                    return draw_scrollback(f, p, screen, text, lines, sb);
                }
                let h = text.height as usize;
                let top = self.changes_top.0.min(lines.len().saturating_sub(h));
                self.changes_top.0 = top;
                f.render_widget(
                    Paragraph::new(lines[top..lines.len().min(top + h)].to_vec()),
                    text,
                );
                if lines.len() > h {
                    draw::scrollbar(f, p, screen, top, lines.len());
                }
            }
        }
    }

    /// Whether the reply box gives way: nothing is highlighted (such as a
    /// search with no matches), so there is no one to message.
    fn reply_hidden(&self) -> bool {
        self.reply.is_none() && self.question.is_none() && self.selected_item().is_none()
    }

    /// Draw the focused `agy` question card.
    fn draw_question(&mut self, f: &mut Frame, card: Rect) {
        let p = self.p;
        let tokens = self.tokens_label();
        let corners = self.corners.as_ref();
        if let Some(q) = &mut self.question {
            q.draw(f, &p, card, tokens.as_deref(), corners);
        }
    }

    /// Draw the unfocused bottom card for an `agy` agent waiting on a
    /// question; returns true when one was drawn.
    fn draw_pending_question(&self, f: &mut Frame, card: Rect) -> bool {
        if self.reply.is_some() {
            return false;
        }
        let Some(questions) = self.pending_question() else {
            return false;
        };
        let label = self.selected_label();
        let tokens = self.tokens_label();
        question::draw_unfocused(
            f,
            &self.p,
            card,
            &label,
            questions,
            tokens.as_deref(),
            self.corners.as_ref(),
        );
        true
    }

    /// The reply box: the prompt box with a chip row naming the agent it
    /// goes to, filled brighter and barred in iris while it has focus.
    /// Unfocused, it says what Tab would do.
    fn draw_reply(&mut self, f: &mut Frame, card: Rect, rows: u16) {
        if self.draw_pending_question(f, card) {
            return;
        }
        let p = self.p;
        let blocked = self
            .selected_item()
            .is_some_and(|i| self.flat(i).state == "blocked");
        let unfocused = if self.reply.is_some() {
            None
        } else {
            let label = self.preview_want().map(|_| self.selected_label());
            Some(match label {
                Some(l) if blocked => (
                    format!("{l} is waiting on a prompt; answer it in its tab"),
                    Some(l),
                ),
                Some(l) => ("Tab to type a message".to_string(), Some(l)),
                None => ("Highlight an agent to message it".to_string(), None),
            })
        };
        // Unfocused on an agent Tab would message, its draft shows.
        let draft = match &unfocused {
            Some((_, Some(_))) if !blocked => self
                .selected_key()
                .and_then(|k| self.drafts.get(&k).cloned())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let tokens = self.tokens_label();
        let ghost = self.reply_suggestion();
        let (prompt, label, focused) = match (&mut self.reply, unfocused) {
            (Some(r), _) => {
                // The chip row already names the agent; Claude's suggestion
                // shows as ghost text.
                r.prompt
                    .set_placeholder(ghost.as_deref().unwrap_or("Type a message"));
                self.reply_card = Some((card, f.area()));
                (&mut r.prompt, Some(r.label.clone()), true)
            }
            (None, Some((placeholder, label))) => {
                if self.idle.field.lines().join("\n") != draft {
                    self.idle.set_text(&draft);
                }
                self.idle.set_placeholder(&placeholder);
                (&mut self.idle, label, false)
            }
            (None, None) => return,
        };
        let Some((chips, skip)) = prompt.draw(f, &p, card, rows, focused, self.corners.as_ref())
        else {
            return;
        };
        let fill = if focused { p.overlay } else { p.surface };
        if focused {
            // An iris bar down the left edge: the brighter fill alone
            // barely tells focus apart.
            let buf = f.buffer_mut();
            for y in card.y + 1..card.y + card.height.saturating_sub(1) {
                buf[(card.x, y)]
                    .set_symbol("▌")
                    .set_style(Style::new().fg(p.iris).bg(fill));
            }
        }
        let mut left = Vec::new();
        if let Some(label) = label {
            left.push(Span::styled("to ", Style::new().fg(p.muted).bg(fill)));
            let style = if focused {
                Style::new().fg(p.text).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(p.subtle)
            };
            left.push(Span::styled(label, style.bg(fill)));
        }
        let mut right = Vec::new();
        if skip > 0 {
            right.push(Span::styled(
                format!("+{skip} lines above  "),
                Style::new().fg(p.muted).bg(fill),
            ));
        }
        if !prompt.saved_ok {
            right.push(Span::styled("not saved ", Style::new().fg(p.love).bg(fill)));
        }
        if let Some(t) = tokens {
            right.push(Span::styled(
                format!("{t} "),
                Style::new().fg(p.muted).bg(fill),
            ));
        }
        let left_w: usize = left.iter().map(|s| str_width(&s.content)).sum();
        let right_w: usize = right.iter().map(|s| str_width(&s.content)).sum();
        if left_w + right_w < chips.width as usize {
            f.render_widget(Line::from(right).right_aligned(), chips);
        }
        f.render_widget(Line::from(left), chips);
    }

    /// The ctrl-z prompt, when open: a small box over the list with the
    /// typed text and when it means, or why it can't be read.
    fn draw_snooze(&self, f: &mut Frame, area: Rect) {
        let Some(prompt) = &self.snooze else { return };
        let p = &self.p;
        backdrop(f, p);
        let r = popup::list_rect(area, 4);
        let title = format!("Snooze {}", prompt.label);
        let inner = popup::open(f, r, popup::block(p, &title));
        if inner.height == 0 {
            return;
        }
        let input = Line::from(vec![
            Span::styled("until ", Style::new().fg(p.muted)),
            Span::styled(
                prompt.text.clone(),
                Style::new().fg(p.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled("▏", Style::new().fg(p.iris)),
        ]);
        f.render_widget(input, Rect { height: 1, ..inner });
        if inner.height < 2 {
            return;
        }
        let row = Rect {
            y: inner.y + 1,
            height: 1,
            ..inner
        };
        let line = match (&prompt.until, prompt.text.trim().is_empty()) {
            (Ok(0), _) => Line::from(vec![
                Span::styled(
                    format!(
                        "Snoozed until {} · ",
                        snooze::describe(prompt.current, self.now)
                    ),
                    Style::new().fg(p.muted),
                ),
                Span::styled("⏎", Style::new().fg(p.text).add_modifier(Modifier::BOLD)),
                Span::styled(" wakes it", Style::new().fg(p.muted)),
            ]),
            (Ok(until), _) => {
                Line::styled(snooze::describe(*until, self.now), Style::new().fg(p.pine))
            }
            (Err(_), true) => Line::styled(
                format!("Try {}", snooze::EXAMPLES),
                Style::new().fg(p.muted),
            ),
            (Err(e), false) => Line::styled(e.clone(), Style::new().fg(p.love)),
        };
        f.render_widget(line, row);
    }

    fn draw_projects(&self, f: &mut Frame, area: Rect) {
        if let Some(c) = &self.projects {
            c.draw(f, area, &self.p);
        }
    }

    /// The ctrl-b work items float, when open (see items.rs).
    fn draw_items(&mut self, f: &mut Frame, area: Rect) {
        if let Some(i) = &mut self.items {
            i.draw(f, area, &self.p);
        }
    }

    /// The ctrl-e switch-harness float, when open (see harness.rs).
    fn draw_harness(&self, f: &mut Frame, area: Rect) {
        if let Some(h) = &self.harness {
            h.draw(f, area, &self.p);
        }
    }

    /// The ctrl-h move-host float, when open (see `move_host.rs`).
    fn draw_move_host(&self, f: &mut Frame, area: Rect) {
        if let Some(m) = &self.move_host {
            m.draw(f, area, &self.p);
        }
    }

    /// The frame's title strip of the views, the current one lit, in what
    /// `room` it has; just the current one's name if they all don't fit.
    /// None in the quick float, which has only its list. cmd+1-4 pick
    /// from it; the footer says so.
    /// The frame's border colour: iris in scrollback, so the whole window
    /// says it has the keys, else the usual quiet line.
    fn border(&self) -> Color {
        if self.scrollback.is_some() {
            self.p.iris
        } else {
            self.p.hl_med
        }
    }

    /// A pill in the title naming the mode that has the keys, if any.
    fn mode_badge(&self) -> Vec<Span<'static>> {
        let p = &self.p;
        let Some(sb) = &self.scrollback else {
            return Vec::new();
        };
        let label = match sb.anchor {
            Some(a) if a.linewise => "SCROLLBACK · SELECT LINES",
            Some(_) => "SCROLLBACK · SELECT",
            None => "SCROLLBACK",
        };
        let mut spans = draw::pill(
            vec![Span::styled(
                format!(" {label} "),
                Style::new().fg(p.base).add_modifier(Modifier::BOLD),
            )],
            p.iris,
            p.base,
        );
        spans.push(Span::raw(" "));
        spans
    }

    fn view_strip(&self, room: usize) -> Vec<Span<'static>> {
        if self.quick {
            return Vec::new();
        }
        let p = &self.p;
        let lit = Style::new().fg(p.iris).add_modifier(Modifier::BOLD);
        // After the corner and a dash, as the popups' titles start.
        let border = self.border();
        let dash = || Span::styled("─", Style::new().fg(border));
        let mut spans = vec![dash(), Span::raw(" ")];
        for (i, v) in View::ALL.into_iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(" · ", Style::new().fg(p.overlay)));
            }
            let style = if v == self.view {
                lit
            } else {
                Style::new().fg(p.muted)
            };
            spans.push(Span::styled(v.name(), style));
        }
        spans.push(Span::raw(" "));
        if spans_width(&spans) > room {
            spans = vec![
                dash(),
                Span::raw(" "),
                Span::styled(self.view.name(), lit),
                Span::raw(" "),
            ];
        }
        spans
    }

    /// The active filters, for the frame's title.
    fn header_chips(&self) -> Vec<Span<'static>> {
        let p = &self.p;
        let mut spans = Vec::new();
        let mut chip = |text: &str, fg: Color| {
            spans.extend(pill(
                vec![Span::styled(text.to_string(), Style::new().fg(fg))],
                p.surface,
                p.base,
            ));
            spans.push(Span::raw(" "));
        };
        match self.profile {
            Profile::All => {}
            Profile::Work => chip("work", p.gold),
            Profile::Personal => chip("personal", p.subtle),
        }
        if let Some(project) = self
            .project
            .as_deref()
            .filter(|_| self.view == View::Archive)
        {
            chip(project, p.iris);
        }
        if self.view == View::Archive && !self.primary_only {
            chip("with spawned", p.foam);
        }
        if self.view == View::Archive && self.kept {
            chip("not archived", p.foam);
        }
        if self.view == View::Search
            && let Some(harness) = self.search.harness.label()
        {
            chip(harness, if harness == "pi" { p.iris } else { p.foam });
        }
        if matches!(self.view, View::Usage | View::Work | View::Search) {
            return spans;
        }
        if let Tasks::Failed = self.tasks_load {
            chip("tabs only", p.muted);
        }
        match self.failed.as_slice() {
            [] => {}
            [host] => chip(&format!("{host} failed"), p.love),
            hosts => chip(&format!("{} hosts failed", hosts.len()), p.love),
        }
        spans
    }

    fn draw_search(&self, f: &mut Frame, area: Rect) {
        let p = &self.p;
        if self.view == View::Search {
            self.search.draw_search_bar(f, p, area, tick(self.started));
            return;
        }
        let typing = !self.query.is_empty();
        // The box lights up, with the cursor, only once `/` focuses it.
        let focused = self.searching || self.quick;
        let placeholder = match self.view {
            View::Inbox if self.sidebar => "Search",
            View::Inbox if self.quick => "Jump to a tab or agent",
            View::Inbox => "Search tabs, agents, and work items",
            View::Archive => "Search ended tasks",
            View::Usage => "Search accounts, harnesses, models, and hosts",
            View::Work if self.work.kind == work::Kind::Prs => "Search open pull requests",
            View::Work => "Search open work items",
            View::Search => unreachable!(),
        };
        if matches!(self.view, View::Usage | View::Work) {
            draw::search(f, p, area, &self.query, placeholder, focused, focused);
            return;
        }
        let shown = self.rows.iter().filter(|r| selectable(r)).count();
        let mut right = Vec::new();
        let spin = SPINNER[tick(self.started) % SPINNER.len()];
        match self.tasks_load {
            Tasks::Waiting | Tasks::Live if self.sidebar => {
                right.push(Span::styled(format!("{spin}  "), Style::new().fg(p.muted)));
            }
            Tasks::Waiting => right.push(Span::styled(
                format!("{spin} loading tasks  "),
                Style::new().fg(p.muted),
            )),
            Tasks::Live => right.push(Span::styled(
                format!("{spin} checking worktrees  "),
                Style::new().fg(p.muted),
            )),
            _ => {}
        }
        // The sidebar is too narrow for the counts by status; its
        // headings say them.
        if self.view == View::Inbox && !self.sidebar {
            // Counts by what needs attention, the snoozed aside.
            let count = |st: &str| {
                self.rows
                    .iter()
                    .filter(|&&i| selectable(&i) && self.is_agent(i) && self.flat(i).state == st)
                    .filter(|&&i| self.agent_group(i) != "snoozed")
                    .count()
            };
            for (n, label, color) in [
                (count("blocked"), "waiting", p.gold),
                (count("error"), "failed", p.love),
                (count("done"), "done", p.pine),
                (count("working"), "working", p.foam),
            ] {
                if n > 0 {
                    right.push(Span::styled(
                        format!("{n} {label}  "),
                        Style::new().fg(color),
                    ));
                }
            }
        }
        let (total, kind) = if self.view == View::Archive {
            (
                self.tasks.iter().filter(|t| t.ended.is_some()).count(),
                "ended",
            )
        } else {
            let listed = (0..self.tabs.len())
                .filter(|&t| self.listed(Item::Tab(t)))
                .count();
            let total = listed
                + self.tabless().count()
                + self.suspended_tasks().count()
                + self.orphan_worktrees().count();
            (total, if total == 1 { "tab" } else { "tabs" })
        };
        if typing || shown != total {
            right.push(Span::styled(shown.to_string(), Style::new().fg(p.text)));
            right.push(Span::styled(
                format!(" of {total} {kind} "),
                Style::new().fg(p.muted),
            ));
        } else {
            right.push(Span::styled(
                format!("{total} {kind} "),
                Style::new().fg(p.muted),
            ));
        }
        // The placeholder stops short of the counts, cut with … if need be:
        // less the icon's four cells, the counts and a space between.
        let right_w: usize = right.iter().map(|s| str_width(&s.content)).sum();
        let room = usize::from(area.width).saturating_sub(4 + right_w + 1);
        let placeholder = if room == 0 {
            String::new()
        } else {
            preview::clip_width(placeholder, room)
        };
        draw::search(f, p, area, &self.query, &placeholder, focused, focused);
        f.render_widget(Line::from(right).right_aligned(), area);
    }

    fn draw_list(&mut self, f: &mut Frame, area: Rect) {
        self.list_area = area;
        if self.rows.is_empty() {
            self.draw_empty(f, area);
            return;
        }
        if self.sidebar {
            return self.draw_side_list(f, area);
        }
        // The Archive's columns sit under headers, on the list's first line.
        let archive = self.view == View::Archive && area.height > 1;
        let (head, area) = if archive {
            let head = Rect { height: 1, ..area };
            let rest = Rect {
                y: area.y + 1,
                height: area.height - 1,
                ..area
            };
            self.list_area = rest;
            (Some(head), rest)
        } else {
            (None, area)
        };
        let h = area.height as usize;
        if let Some(sel) = self.selected {
            // Keep the group header in view when scrolling back to its
            // first pick.
            let header_above = sel > 0 && !selectable(&self.rows[sel - 1]);
            self.offset = draw::keep_in_view(self.offset, sel, h, header_above);
        }
        let tick = tick(self.started);
        let overflow = self.rows.len() > h && h > 0;
        // Leave a column for the scrollbar only when there is one.
        let list = Rect {
            width: area.width.saturating_sub(if overflow { 2 } else { 0 }),
            ..area
        };
        // Flat rows line up their project and name columns: size them for
        // the widest values, within what the busiest agent's right side
        // leaves (a plain tab's folder takes what its row has left).
        let flat = || self.rows.iter().copied().filter(selectable);
        let right_cols = archive.then(|| self.right_cols(list.width));
        let right_w = flat()
            .filter(|&i| !self.is_plain_tab(i))
            .map(|i| {
                self.right_spans(&self.flat(i), self.p.base, "", list.width, right_cols)
                    .1
            })
            .max()
            .unwrap_or(0);
        let room = (list.width as usize).saturating_sub(3 + right_w + 1);
        let proj_w = flat()
            .map(|i| str_width(self.flat(i).project))
            .max()
            .unwrap_or(0)
            .max(if archive { str_width("project") } else { 0 })
            .min(room / 4);
        // A plain tab's long name (a title a program set, say) stops at a
        // third of the row, so it can't crowd out the folder and the rows
        // around it.
        let name_cap = (list.width as usize / 3).max(24);
        let name_w = flat()
            .map(|i| {
                let w = str_width(self.flat(i).name);
                let guide = self.tree.get(&i).map_or_else(
                    || usize::from(self.is_unnested_archive_child(i)) * 2,
                    Guide::width,
                );
                let fold = self.folds.get(&i).map_or(0, |f| str_width(&f.badge(tick)));
                guide
                    + fold
                    + if self.is_plain_tab(i) {
                        w.min(name_cap)
                    } else {
                        w
                    }
            })
            .max()
            .unwrap_or(0)
            // A third is left for the message; the Archive shows none.
            .min(if archive {
                room.saturating_sub(proj_w + 4)
            } else {
                room.saturating_sub(proj_w + 2) * 2 / 3
            });
        let cols = (proj_w, name_w, right_cols);
        if let (Some(head), Some(right)) = (head, right_cols) {
            self.draw_archive_header(
                f,
                Rect {
                    width: list.width,
                    ..head
                },
                (proj_w, name_w),
                right,
            );
        }
        for (i, row) in self.rows.iter().enumerate().skip(self.offset).take(h) {
            let r = Rect {
                y: area.y + cells(i - self.offset),
                height: 1,
                ..list
            };
            let selected = self.selected == Some(i);
            match row {
                Item::Status(state) => self.draw_status_header(f, r, state),
                _ => self.draw_flat_row(f, r, *row, selected, tick, cols),
            }
        }
        if overflow {
            draw::scrollbar(f, &self.p, area, self.offset, self.rows.len());
        }
    }

    /// The Archive's right-side columns, sized for its widest row.
    fn right_cols(&self, width: u16) -> RightCols {
        let flat = || self.rows.iter().copied().filter(selectable);
        RightCols {
            links: flat()
                .map(|i| {
                    let lead = self.lead_spans(&self.flat(i), self.p.base, width);
                    lead.iter().map(|s| str_width(&s.content)).sum::<usize>()
                })
                .max()
                .filter(|&w| w > 0)
                .map_or(0, |w| w.max(str_width("work items  "))),
            host: flat()
                .map(|i| str_width(self.flat(i).host))
                .max()
                .unwrap_or(0)
                .max(str_width("host")),
            when: flat()
                .map(|i| str_width(&self.when(&self.flat(i))) + 1)
                .max()
                .unwrap_or(0)
                .max(str_width(" age")),
        }
    }

    /// The Archive's column headers, over the columns its rows line up in.
    fn draw_archive_header(
        &self,
        f: &mut Frame,
        area: Rect,
        (proj_w, name_w): (usize, usize),
        right: RightCols,
    ) {
        let style = Style::new().fg(self.p.muted);
        let left = format!("   {:<w$}  {:<name_w$}", "project", "task", w = proj_w);
        f.render_widget(Line::styled(left, style), area);
        f.render_widget(
            Line::styled(right_header(right), style).right_aligned(),
            area,
        );
    }

    fn draw_status_header(&self, f: &mut Frame, area: Rect, state: &str) {
        let p = &self.p;
        let (glyph, label, color) = match state {
            "blocked" => ("●", "Waiting", p.gold),
            "error" => ("✗", "Failed", p.love),
            "done" => ("✓", "Done", p.pine),
            "working" => ("●", "Working", p.foam),
            "idle" => ("·", "Idle", p.muted),
            "pinned" => (ICON_PIN, "Pinned", p.iris),
            "snoozed" => (ICON_SNOOZE, "Snoozed", p.muted),
            "suspended" => (ICON_SUSPEND, "Suspended", p.iris),
            "tabs" => ("·", "Tabs", p.subtle),
            "orphaned" => ("○", "Orphans", p.gold),
            _ => ("?", "No status", p.muted),
        };
        let heading = format!(" {glyph} {label} ");
        let rule = "─".repeat((area.width as usize).saturating_sub(str_width(&heading)));
        f.render_widget(
            Line::from(vec![
                Span::styled(heading, Style::new().fg(color).add_modifier(Modifier::BOLD)),
                Span::styled(rule, Style::new().fg(p.hl_med)),
            ]),
            area,
        );
    }

    /// Whether Archive's primary-only filter is hiding at least one ended
    /// spawned task that matches the active profile and project filters.
    fn has_hidden_spawned_archive_tasks(&self) -> bool {
        self.primary_only
            && self.tasks.iter().any(|t| {
                t.ended.is_some()
                    && t.is_spawned()
                    && self.profile_passes(t.work())
                    && self.project.as_deref().is_none_or(|p| p == t.project)
            })
    }

    fn archive_empty_lines(&self, filtered: Option<&str>) -> Vec<Line<'static>> {
        let p = &self.p;
        let icon = |glyph: &'static str, color: Color| Line::styled(glyph, Style::new().fg(color));
        let text = |s: String| Line::styled(s, Style::new().fg(p.subtle));
        let muted = |s: String| Line::styled(s, Style::new().fg(p.muted));
        match self.tasks_load {
            Tasks::Waiting => vec![
                Line::styled(
                    SPINNER[tick(self.started) % SPINNER.len()],
                    Style::new().fg(p.foam),
                ),
                Line::from(""),
                text("Loading tasks…".into()),
            ],
            Tasks::Failed => vec![
                icon(ICON_INBOX, p.hl_high),
                Line::from(""),
                text("No task registry".into()),
                muted("Showing tabs only".into()),
            ],
            _ if self.kept => vec![
                icon(ICON_INBOX, p.hl_high),
                Line::from(""),
                text(match filtered {
                    Some(profile) => format!("No {profile} tasks ended without an archive"),
                    None => "No tasks ended without an archive".into(),
                }),
                draw::key_hint(p, "⌃F", " shows archived"),
            ],
            _ if self.has_hidden_spawned_archive_tasks() => vec![
                icon(ICON_INBOX, p.hl_high),
                Line::from(""),
                text(match filtered {
                    Some(profile) => format!("No ended {profile} primary sessions"),
                    None => "No ended primary sessions".into(),
                }),
                draw::key_hint(p, "⌃S", " shows spawned tasks"),
            ],
            _ => vec![
                icon(ICON_INBOX, p.hl_high),
                Line::from(""),
                text(match filtered {
                    Some(profile) => format!("No ended {profile} tasks"),
                    None => "No ended tasks".into(),
                }),
                draw::key_hint(p, "⌃A", " shows all tabs"),
            ],
        }
    }

    fn draw_empty(&self, f: &mut Frame, area: Rect) {
        let p = &self.p;
        let spin = || {
            Line::styled(
                SPINNER[tick(self.started) % SPINNER.len()],
                Style::new().fg(p.foam),
            )
        };
        let icon = |glyph: &'static str, color: Color| Line::styled(glyph, Style::new().fg(color));
        let text = |s: String| Line::styled(s, Style::new().fg(p.subtle));
        let muted = |s: String| Line::styled(s, Style::new().fg(p.muted));
        let filtered = match self.profile {
            Profile::All => None,
            profile => Some(profile.name()),
        };
        let lines = if self.query.trim().is_empty() {
            match self.view {
                View::Usage | View::Work | View::Search => Vec::new(),
                View::Inbox => match &self.load {
                    Load::Waiting => vec![spin(), Line::from(""), text("Loading tabs…".into())],
                    Load::Failed(err) => vec![
                        icon(ICON_SESSION, p.love),
                        Line::from(""),
                        text("Couldn't list tabs".into()),
                        muted(err.clone()),
                    ],
                    Load::Ready if self.tabs.is_empty() => vec![
                        icon(ICON_SESSION, p.hl_high),
                        Line::from(""),
                        text("No tabs to show".into()),
                        muted("Rex didn't report any sessions".into()),
                    ],
                    Load::Ready => vec![
                        icon(ICON_SESSION, p.hl_high),
                        Line::from(""),
                        text(format!("No {} tabs", filtered.unwrap_or("matching"))),
                        draw::key_hint(p, "⌃O", " changes profile"),
                    ],
                },
                View::Archive => self.archive_empty_lines(filtered),
            }
        } else {
            let mut lines = vec![
                icon(ICON_SEARCH, p.hl_high),
                Line::from(""),
                Line::from(vec![
                    Span::styled("Nothing matches ", Style::new().fg(p.subtle)),
                    Span::styled(format!("“{}”", self.query), Style::new().fg(p.text)),
                ]),
                if matches!(self.view, View::Archive | View::Inbox | View::Work) {
                    draw::key_hint(p, "⌃W", " deletes a word of the search")
                } else {
                    draw::key_hint(p, "⌃U", " clears the search")
                },
            ];
            if self.view == View::Archive {
                lines.push(draw::key_hint(p, "⌃Q", " searches inside transcripts"));
            }
            lines
        };
        draw::centered(f, area, lines);
    }

    /// The row's background and left edge: iris when highlighted, love when
    /// an archive is armed for it.
    fn row_style(&self, selected: bool) -> (Color, Span<'static>) {
        let p = &self.p;
        let doomed = selected && self.armed.archives();
        let bg = if doomed {
            p.hl_med
        } else if selected {
            p.overlay
        } else {
            p.base
        };
        let edge = match (doomed, selected) {
            (true, _) => Span::styled("▎", Style::new().fg(p.love).bg(bg)),
            (false, true) => Span::styled("▎", Style::new().fg(p.iris).bg(bg)),
            _ => Span::styled(" ", Style::new().bg(bg)),
        };
        (bg, edge)
    }

    /// A flat row's work items, grouped by kind within `budget` columns
    /// (see model's `badges`), such as `PR #57 ✓ merged · cards 1041 1042`,
    /// or `merged` for a branch in the default branch with no PR. Empty for
    /// none.
    fn badge_spans(&self, t: &Flat, bg: Color, budget: usize) -> Vec<Span<'static>> {
        let p = &self.p;
        let mut spans: Vec<Span<'static>> = badges(t.links, budget)
            .into_iter()
            .map(|(text, tone)| {
                let fg = match tone {
                    Tone::Ref => p.subtle,
                    Tone::Muted => p.muted,
                    Tone::Merged => p.iris,
                    Tone::Pass => p.pine,
                    Tone::Fail => p.love,
                    Tone::Pending => p.gold,
                };
                Span::styled(text, Style::new().fg(fg).bg(bg))
            })
            .collect();
        if t.merged == "merged" && !t.links.iter().any(|l| l.kind == "pr") {
            if !spans.is_empty() {
                spans.push(Span::styled(" · ", Style::new().fg(p.muted).bg(bg)));
            }
            spans.push(Span::styled("merged", Style::new().fg(p.iris).bg(bg)));
        }
        if !spans.is_empty() {
            spans.push(Span::styled("  ", Style::new().bg(bg)));
        }
        spans
    }

    /// A flat row's work items, active layer badge and dirty count, the right
    /// side's lead.
    fn lead_spans(&self, t: &Flat, bg: Color, width: u16) -> Vec<Span<'static>> {
        let mut lead = self.badge_spans(t, bg, badge_budget(width));
        if !t.active_layer.is_empty() {
            lead.push(Span::styled(
                "⚠ layer  ",
                Style::new()
                    .fg(self.p.love)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if let Some(wd) = t.watchdog {
            let color = if wd.exhausted {
                self.p.love
            } else {
                self.p.foam
            };
            lead.push(Span::styled(
                format!("↻{}/{}  ", wd.retries, wd.max_retries),
                Style::new().fg(color).bg(bg),
            ));
        }
        if t.dirty > 0 {
            lead.push(Span::styled(
                format!("✎{}  ", t.dirty),
                Style::new().fg(self.p.gold).bg(bg),
            ));
        }
        lead
    }

    /// The right side of a flat row, [work items] [dirty] [host chip]
    /// [state age], and its width; padded to `cols` when given, so rows
    /// line up whatever their links say.
    fn right_spans(
        &self,
        t: &Flat,
        bg: Color,
        verb: &str,
        width: u16,
        cols: Option<RightCols>,
    ) -> (Vec<Span<'static>>, usize) {
        let p = &self.p;
        let pad = |n: usize| Span::styled(" ".repeat(n), Style::new().bg(bg));
        let mut right = self.lead_spans(t, bg, width);
        if let Some(cols) = cols {
            let used: usize = right.iter().map(|s| str_width(&s.content)).sum();
            right.push(pad(cols.links.saturating_sub(used)));
        }
        let chip_fg = if t.work { p.gold } else { p.subtle };
        right.extend(pill(
            vec![Span::styled(t.host.to_string(), Style::new().fg(chip_fg))],
            p.surface,
            bg,
        ));
        if let Some(cols) = cols {
            right.push(pad(cols.host.saturating_sub(str_width(t.host))));
        }
        let when = match self.when(t) {
            text if text.is_empty() => text,
            text => format!(" {text}"),
        };
        let when_w = cols.map_or(4, |c| c.when);
        right.push(Span::styled(
            format!("  {verb:>9}{when:>when_w$} "),
            Style::new().fg(p.muted).bg(bg),
        ));
        let w = right.iter().map(|s| str_width(&s.content)).sum();
        (right, w)
    }

    /// A row's time: how long until a snoozed task wakes, or a scheduled
    /// agent resumes (nothing once due, or when unknown), else how long its
    /// status has held.
    fn when(&self, t: &Flat) -> String {
        match (t.wake, t.since) {
            (wake, _) if wake > 0 => age(wake.saturating_sub(self.now)),
            _ if t.state == "scheduled" && t.alarm > self.now => age(t.alarm - self.now),
            _ if t.state == "scheduled" => String::new(),
            (_, since) if since > 0 => age(self.now.saturating_sub(since)),
            _ => String::new(),
        }
    }

    /// A tab with no agent's right side: whether it is the current tab,
    /// and its folder within `room` columns.
    fn tab_right(
        &self,
        t: usize,
        hits: &[usize],
        bg: Color,
        selected: bool,
        room: usize,
    ) -> Vec<Span<'static>> {
        let p = &self.p;
        let tab = &self.tabs[t];
        let mut right = Vec::new();
        if self.is_current(t) {
            right.push(Span::styled(
                "current  ",
                Style::new()
                    .fg(p.iris)
                    .bg(bg)
                    .add_modifier(Modifier::ITALIC),
            ));
        }
        let used: usize = right.iter().map(|s| str_width(&s.content)).sum();
        let dir_w = str_width(&tab.dir)
            .min(room.saturating_sub(used + 1))
            .min(48);
        let hl = Style::new()
            .fg(p.rose)
            .bg(bg)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        let dir_style = Style::new()
            .fg(if selected { p.subtle } else { p.muted })
            .bg(bg);
        right.extend(highlight(&tab.dir, hits, dir_w, true, dir_style, hl));
        right.push(Span::styled(" ", Style::new().bg(bg)));
        right
    }

    /// A row's status glyph, its colour, and the word for it: how an ended
    /// task ended, else its agent's state; a plain tab's dot.
    fn status_of(&self, t: &Flat, item: Item, tick: usize) -> (&'static str, Color, &'static str) {
        let p = &self.p;
        let (glyph, color, verb) = match (t.ended, t.state) {
            // Closed without an archive: the worktree is still there.
            // Each outcome its own glyph: merged work landed; a closed
            // task left its worktree (open) or just its tab; an archived
            // one is boxed away.
            (Some("orphaned"), _) if t.left => ("○", p.gold, "orphan"),
            (Some("suspended"), _) => ("‖", p.iris, "suspended"),
            (Some(_), _) if t.left => ("○", p.gold, "closed"),
            (Some("merged"), _) => ("✓", p.iris, "merged"),
            (Some("archived" | "force-archived" | "discarded" | "force-discarded"), _) => {
                ("▢", p.subtle, "archived")
            }
            (Some("tab closed"), _) => ("×", p.muted, "closed"),
            (Some("worktree removed"), _) => ("−", p.muted, "removed"),
            (Some(_), _) => ("·", p.muted, "ended"),
            (None, "working") => (SPINNER[tick % SPINNER.len()], p.foam, "working"),
            (None, "scheduled") if t.alarm > self.now => ("◷", p.iris, "wakes in"),
            (None, "scheduled") if t.alarm == 0 => ("◷", p.iris, "bg job"),
            (None, "scheduled") => ("◷", p.iris, "waking"),
            (None, "blocked") => ("●", p.gold, "waiting"),
            (None, "done") => ("✓", p.pine, "done"),
            (None, "error") => ("✗", p.love, "failed"),
            (None, "idle") => ("·", p.muted, "idle"),
            (None, _) => ("?", p.muted, "no status"),
        };
        let (glyph, color) = if self.is_plain_tab(item) {
            ("·", p.muted)
        } else {
            (glyph, color)
        };
        let verb = if t.wake > 0 { "snoozed" } else { verb };
        (glyph, color, verb)
    }

    /// The project a row is in, named the same way for every row: its
    /// task's project, else its tab's folder (the repository a worktree
    /// under `.worktrees` belongs to), and whether that is the task's (which
    /// search highlights).
    fn project_of(&self, item: Item) -> (String, bool) {
        let tab = match item {
            Item::Tab(t) => &self.tabs[t],
            Item::Task(k) => return (self.tasks[k].project.clone(), true),
            Item::Status(_) => return (String::new(), false),
        };
        if let Some(k) = tab.task {
            return (self.tasks[k].project.clone(), true);
        }
        (folder_project(&tab.dir), false)
    }

    /// Lines a sidebar row takes: two for a tab or task, one for a heading
    /// or for a nested row with nothing to say under its name (see
    /// `side_detail`).
    fn side_height(&self, item: &Item) -> usize {
        if selectable(item) && self.side_detail(*item) {
            SIDE_ROW_LINES
        } else {
            1
        }
    }

    /// Whether a sidebar row has a second line: a project, a status
    /// message, an active deployment layer, or uncommitted files.
    fn side_detail(&self, item: Item) -> bool {
        let t = self.flat(item);
        !t.msg.is_empty()
            || t.dirty > 0
            || !t.active_layer.is_empty()
            || t.watchdog.is_some()
            || !self.project_of(item).0.is_empty()
    }

    /// Inbox's list as the sidebar: each tab or task on two lines (see
    /// `draw_side_row`) under the one-line status headings, scrolled to keep
    /// the highlighted row, and the heading over it, in view. When it all
    /// fits, the Snoozed and Orphans groups sit at the bottom, the free space above them.
    fn draw_side_list(&mut self, f: &mut Frame, area: Rect) {
        let h = area.height as usize;
        let heights: Vec<usize> = self.rows.iter().map(|r| self.side_height(r)).collect();
        if let Some(sel) = self.selected {
            let header_above = sel > 0 && !selectable(&self.rows[sel - 1]);
            let first = if header_above { sel - 1 } else { sel };
            if first < self.offset {
                self.offset = first;
            }
            while self.offset < sel && heights[self.offset..=sel].iter().sum::<usize>() > h {
                self.offset += 1;
            }
        }
        self.offset = self.offset.min(self.rows.len().saturating_sub(1));
        let total: usize = heights.iter().sum();
        let overflow = total > h && h > 0;
        let list = Rect {
            width: area.width.saturating_sub(if overflow { 2 } else { 0 }),
            ..area
        };
        let tick = tick(self.started);
        // The free space goes above Snoozed or Orphans, even when it leads the list.
        let slack = if overflow { 0 } else { h.saturating_sub(total) };
        let snoozed = self.rows.iter().position(bottom_heading);
        let mut y = 0;
        for (i, row) in self.rows.iter().enumerate().skip(self.offset) {
            if Some(i) == snoozed {
                y += slack;
            }
            if y >= h {
                break;
            }
            let rows = cells(heights[i].min(h - y));
            let r = Rect {
                y: area.y + cells(y),
                height: rows,
                ..list
            };
            match row {
                Item::Status(state) => self.draw_status_header(f, r, state),
                _ => self.draw_side_row(f, r, *row, self.selected == Some(i), tick),
            }
            y += heights[i];
        }
        if overflow {
            let above: usize = heights[..self.offset].iter().sum();
            draw::scrollbar(f, &self.p, area, above, total);
        }
    }

    /// A sidebar row's background and left edge: `row_style`, with a subtle
    /// surface tint grouping unselected rows of an expanded subtree.
    fn side_row_style(&self, item: Item, selected: bool) -> (Color, Span<'static>) {
        if selected || !self.in_expanded_tree(item) {
            return self.row_style(selected);
        }
        let bg = self.p.surface;
        (bg, Span::styled(" ", Style::new().bg(bg)))
    }

    /// A sidebar row on two lines: status, name, and how long it has been
    /// in that state (until it wakes, snoozed); then, under the name, its
    /// project and status message, with its uncommitted files on the right.
    /// A plain tab shows its folder there. The right side shows the rest.
    fn draw_side_row(&self, f: &mut Frame, r: Rect, item: Item, selected: bool, tick: usize) {
        let p = &self.p;
        let t = self.flat(item);
        let (bg, edge) = self.side_row_style(item, selected);
        f.buffer_mut().set_style(r, Style::new().bg(bg));
        let (glyph, color, _) = self.status_of(&t, item, tick);
        let hits = self.hits.get(&item).cloned().unwrap_or_default();
        let hl = Style::new()
            .fg(p.rose)
            .bg(bg)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        let muted = Style::new().fg(p.muted).bg(bg);
        let width = r.width as usize;
        // The first line: status, name, age; a scheduled agent's countdown
        // says "in", which the wider rows' verb says.
        let when = match self.when(&t) {
            text if text.is_empty() => text,
            text if t.state == "scheduled" && t.wake == 0 => format!("in {text} "),
            text => format!("{text} "),
        };
        // A row an agent spawned hangs off its spawner's (see `nest`).
        let guide = self.tree.get(&item);
        let active = self.active_guide();
        let guide_dim = Style::new().fg(p.hl_high).bg(bg);
        let guide_lit = Style::new().fg(p.iris).bg(bg);
        let branch_w = guide.map_or(0, Guide::width);
        let avail = width.saturating_sub(3 + branch_w + str_width(&when) + 1);
        let max_badge = avail.saturating_sub(str_width(t.name).min(10));
        let fold = self.fold_badge(item, bg, tick, max_badge);
        let fold_w: usize = fold.iter().map(|s| str_width(&s.content)).sum();
        let room = avail.saturating_sub(fold_w);
        let quiet_child =
            !selected && guide.is_some() && t.ended.is_none() && matches!(t.state, "done" | "idle");
        let name_style = Style::new()
            .fg(if quiet_child { p.subtle } else { p.text })
            .bg(bg);
        let name_style = if selected {
            name_style.add_modifier(Modifier::BOLD)
        } else {
            name_style
        };
        let mut left = vec![edge.clone()];
        if let Some(g) = guide {
            left.extend(g.branch_spans(active, guide_dim, guide_lit));
        }
        left.push(Span::styled(
            format!("{glyph} "),
            Style::new().fg(color).bg(bg),
        ));
        left.extend(highlight(t.name, &hits.name, room, false, name_style, hl));
        left.extend(fold);
        let line = Rect { height: 1, ..r };
        f.render_widget(Line::from(left), line);
        // A span, not a styled Line: a Line's style colours its whole row.
        f.render_widget(Line::from(Span::styled(when, muted)).right_aligned(), line);
        if r.height < 2 {
            return;
        }
        let detail = Rect {
            y: r.y + 1,
            height: 1,
            ..r
        };
        self.draw_side_row_detail(f, detail, item, &t, bg, edge);
    }

    /// A sidebar row's second line: tree stems, project, status message, and
    /// uncommitted file count on the right.
    fn draw_side_row_detail(
        &self,
        f: &mut Frame,
        line: Rect,
        item: Item,
        t: &Flat<'_>,
        bg: Color,
        edge: Span<'static>,
    ) {
        let p = &self.p;
        let hl = Style::new()
            .fg(p.rose)
            .bg(bg)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        let muted = Style::new().fg(p.muted).bg(bg);
        let guide_dim = Style::new().fg(p.hl_high).bg(bg);
        let guide_lit = Style::new().fg(p.iris).bg(bg);
        let guide = self.tree.get(&item);
        let active = self.active_guide();
        let branch_w = guide.map_or(0, Guide::width);
        let mut right_badges = Vec::new();
        if !t.active_layer.is_empty() {
            right_badges.push(Span::styled(
                "⚠ layer ",
                Style::new().fg(p.love).bg(bg).add_modifier(Modifier::BOLD),
            ));
        }
        if let Some(wd) = t.watchdog {
            let color = if wd.exhausted { p.love } else { p.foam };
            right_badges.push(Span::styled(
                format!("↻{}/{} ", wd.retries, wd.max_retries),
                Style::new().fg(color).bg(bg),
            ));
        }
        if t.dirty > 0 {
            right_badges.push(Span::styled(
                format!("✎{} ", t.dirty),
                Style::new().fg(p.gold).bg(bg),
            ));
        }
        let right_w: usize = right_badges.iter().map(|s| str_width(&s.content)).sum();
        let mut room = (line.width as usize).saturating_sub(3 + branch_w + right_w + 1);
        let mut left = vec![edge];
        if let Some(g) = guide {
            left.extend(g.stem_spans(active, guide_dim, guide_lit));
        }
        left.push(self.drop_guide_span(item, active, guide_dim, guide_lit));
        let push = |left: &mut Vec<Span<'static>>, spans: Vec<Span<'static>>, room: &mut usize| {
            *room = room.saturating_sub(spans.iter().map(|s| str_width(&s.content)).sum());
            left.extend(spans);
        };
        let (project, own) = self.project_of(item);
        if !project.is_empty() {
            let proj_fg = if self.same_project_as_parent(item) {
                p.subtle
            } else {
                p.iris
            };
            let style = Style::new().fg(proj_fg).bg(bg);
            let hits = if own {
                self.hits
                    .get(&item)
                    .map_or(&[][..], |h| h.second.as_slice())
            } else {
                &[]
            };
            push(
                &mut left,
                highlight(&project, hits, room, false, style, hl),
                &mut room,
            );
            if !t.msg.is_empty() && room > 6 {
                push(&mut left, vec![Span::styled(" · ", muted)], &mut room);
            }
        }
        if !t.msg.is_empty() && room > 3 {
            let style = Style::new()
                .fg(if t.state == "blocked" {
                    p.gold
                } else {
                    p.muted
                })
                .bg(bg);
            let msg = t.msg.lines().next().unwrap_or("");
            push(
                &mut left,
                highlight(msg, &[], room, false, style, style),
                &mut room,
            );
        }
        f.render_widget(Line::from(left), line);
        if !right_badges.is_empty() {
            f.render_widget(Line::from(right_badges).right_aligned(), line);
        }
    }

    /// Tree guide or unnested Archive child marker (`↳ `) before a flat row's
    /// name; returns its width in cells.
    fn push_flat_prefix(
        &self,
        item: Item,
        bg: Color,
        selected: bool,
        left: &mut Vec<Span<'static>>,
    ) -> usize {
        if let Some(g) = self.tree.get(&item) {
            let dim = Style::new().fg(self.p.hl_high).bg(bg);
            let lit = Style::new().fg(self.p.iris).bg(bg);
            left.extend(g.branch_spans(self.active_guide(), dim, lit));
            return g.width();
        }
        if self.is_unnested_archive_child(item) {
            let fg = if selected { self.p.iris } else { self.p.muted };
            left.push(Span::styled("↳ ", Style::new().fg(fg).bg(bg)));
            return 2;
        }
        0
    }

    /// Name style for a flat row: bold text when selected, muted for spawned
    /// Archive tasks so primary sessions stand out, else normal text.
    fn flat_name_style(&self, item: Item, bg: Color, selected: bool) -> Style {
        let p = &self.p;
        if selected {
            Style::new().fg(p.text).bg(bg).add_modifier(Modifier::BOLD)
        } else if self.view == View::Archive && self.task_of(item).is_some_and(Task::is_spawned) {
            Style::new().fg(p.subtle).bg(bg)
        } else {
            Style::new().fg(p.text).bg(bg)
        }
    }

    /// Append an unnested spawned Archive row's origin hint (e.g.
    /// `← marvin/parent`) if it fits; returns whether the row handled its
    /// trailing content (skipping message/tab-folder padding).
    fn push_archive_origin(
        &self,
        item: Item,
        bg: Color,
        origin_room: usize,
        left: &mut Vec<Span<'static>>,
    ) -> bool {
        let Some(hint) = self.archive_origin_hint(item) else {
            return false;
        };
        if origin_room >= 6 {
            let style = Style::new().fg(self.p.muted).bg(bg);
            left.push(Span::styled("  ", Style::new().bg(bg)));
            left.extend(highlight(&hint, &[], origin_room - 2, false, style, style));
        }
        true
    }

    /// A flat row. A tab with no agent shows its folder on the right rather
    /// than a host and status.
    fn draw_flat_row(
        &self,
        f: &mut Frame,
        r: Rect,
        item: Item,
        selected: bool,
        tick: usize,
        cols: (usize, usize, Option<RightCols>),
    ) {
        let p = &self.p;
        let t = self.flat(item);
        let (bg, edge) = self.row_style(selected);
        f.buffer_mut().set_style(r, Style::new().bg(bg));
        let (glyph, color, verb) = self.status_of(&t, item, tick);
        let plain = self.is_plain_tab(item);
        // Right side first, so the columns and message get what is left; a
        // plain tab's folder gets what its columns leave.
        let (right, right_w) = if plain {
            (Vec::new(), 0)
        } else {
            self.right_spans(&t, bg, verb, r.width, cols.2)
        };
        let mut left = vec![edge];
        left.push(Span::styled(
            format!("{glyph} "),
            Style::new().fg(color).bg(bg),
        ));
        let room = (r.width as usize).saturating_sub(3 + right_w + 1);
        let (proj_w, name_w, _) = cols;
        let name_style = self.flat_name_style(item, bg, selected);
        let hl = Style::new()
            .fg(p.rose)
            .bg(bg)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        let hits = self.hits.get(&item).cloned().unwrap_or_default();
        let column =
            |left: &mut Vec<Span<'static>>, text: &str, hits: &[usize], w: usize, style: Style| {
                let spans = highlight(text, hits, w, false, style, hl);
                let used: usize = spans.iter().map(|s| str_width(&s.content)).sum();
                left.extend(spans);
                left.push(Span::styled(
                    " ".repeat(w.saturating_sub(used) + 2),
                    Style::new().bg(bg),
                ));
            };
        let proj_fg = if self.same_project_as_parent(item) {
            p.muted
        } else {
            p.subtle
        };
        column(
            &mut left,
            t.project,
            &hits.second,
            proj_w,
            Style::new().fg(proj_fg).bg(bg),
        );
        // A row an agent spawned hangs off its spawner's (see `nest`), its
        // guide (or `↳ ` when unnested in Archive) in the name column.
        let branch_w = self.push_flat_prefix(item, bg, selected, &mut left);
        // A spawner's fold badge follows its name, inside the column.
        let max_badge = name_w.saturating_sub(branch_w + str_width(t.name).min(10));
        let fold = self.fold_badge(item, bg, tick, max_badge);
        let fold_w: usize = fold.iter().map(|s| str_width(&s.content)).sum();
        let name_room = name_w.saturating_sub(branch_w + fold_w);
        let spans = highlight(t.name, &hits.name, name_room, false, name_style, hl);
        let used: usize = spans.iter().map(|s| str_width(&s.content)).sum();
        left.extend(spans);
        left.extend(fold);
        let origin_room = room.saturating_sub(proj_w + 2 + branch_w + used + fold_w);
        if t.msg.is_empty() && self.push_archive_origin(item, bg, origin_room, &mut left) {
            f.render_widget(Line::from(left), r);
            f.render_widget(Line::from(right).right_aligned(), r);
            return;
        }
        left.push(Span::styled(
            " ".repeat(name_room.saturating_sub(used) + 2),
            Style::new().bg(bg),
        ));
        if let Item::Tab(tab) = item
            && plain
        {
            let used = 3 + proj_w + 2 + branch_w + used + fold_w + 2;
            let right = self.tab_right(
                tab,
                &hits.dir,
                bg,
                selected,
                (r.width as usize).saturating_sub(used),
            );
            f.render_widget(Line::from(left), r);
            f.render_widget(Line::from(right).right_aligned(), r);
            return;
        }
        let msg_room = room.saturating_sub(proj_w + 2 + name_w + 2);
        if !t.msg.is_empty() && msg_room > 4 {
            let msg_style = Style::new()
                .fg(if t.state == "blocked" {
                    p.gold
                } else {
                    p.subtle
                })
                .bg(bg);
            left.extend(highlight(t.msg, &[], msg_room, false, msg_style, msg_style));
        }
        f.render_widget(Line::from(left), r);
        f.render_widget(Line::from(right).right_aligned(), r);
    }

    /// The keys float's bindings, the group for where John is first: the
    /// highlighted row's actions as the footer used to name them.
    fn help_sections(&self) -> Vec<help::Section> {
        use help::Section;
        let mut sections = Vec::new();
        if self.view == View::Work {
            sections.push(Section::new(
                "Work items",
                &[
                    (
                        "⏎",
                        "start a session from it (auto host, claude), or go to its task",
                    ),
                    ("⌃V", "scroll through it: search, copy, jump between files"),
                    ("⌃B", "open it in the browser"),
                    ("⇥", "choose the project"),
                    ("⌃F", "switch between work items and pull requests"),
                    ("⌃L", "show a pull request's description, diff or commits"),
                    ("⌃U ⌃D", "scroll it, half a page"),
                    ("⌃G", "arm a pull request's approval: ⏎ approves it"),
                    (
                        "⌃M",
                        "arm an approved, passing pull request's squash-merge: ⏎ merges it",
                    ),
                    ("⌃T", "review a pull request in tuicr; :submit sends it"),
                    ("⌃X", "arm moving a Fizzy card to Done: ⏎ closes it"),
                    ("⌃Z", "arm moving a Fizzy card to Not Now: ⏎ postpones it"),
                    ("⌃S", "give the highlighted item the whole view"),
                    ("⇧↑↓", "scroll the highlighted item beside the list"),
                    ("⌃R", "refresh: list the project again"),
                ],
            ));
            sections.push(Section::new(
                "Moving and searching",
                &[
                    ("↑↓ j k ⌃P ⌃N ⌃K ⌃J", "move"),
                    ("PgUp PgDn", "page"),
                    ("Home End", "first, last"),
                    ("/", "search titles and numbers"),
                    ("esc", "leave the search"),
                    ("⌃W ⌥⌫", "delete a word"),
                ],
            ));
        } else if self.view == View::Search {
            sections.push(search::help_section());
        } else if self.view == View::Usage {
            sections.push(Section::new(
                "Usage",
                &[
                    ("↑↓ j k ⌃P ⌃N", "scroll"),
                    ("PgUp PgDn", "page"),
                    ("Home End", "top, bottom"),
                ],
            ));
        } else {
            let row = self.row_keys();
            if !row.is_empty() {
                sections.push(Section::new("Highlighted row", &row));
            }
            sections.push(Section::new("Moving and searching", &self.moving_keys()));
        }
        sections.push(self.views_section());
        sections.extend(help_float_sections());
        // Where John is goes first.
        let here = if self.scrollback.is_some() {
            Some("Scrollback")
        } else if self.question.is_some() {
            Some("Question card")
        } else if self.reply.is_some() {
            Some("Reply box")
        } else if self.snooze.is_some() {
            Some("Snooze prompt")
        } else if self.items.is_some() {
            Some("Work items")
        } else if self.harness.is_some() {
            Some("Switch harness")
        } else if self.move_host.is_some() {
            Some("Move host")
        } else {
            None
        };
        if let Some(i) = here.and_then(|t| sections.iter().position(|s| s.title == t)) {
            let s = sections.remove(i);
            sections.insert(0, s);
        }
        sections
    }

    /// The help float's keys for the highlighted row, as it stands.
    fn row_keys(&self) -> Vec<(&'static str, &'static str)> {
        let task = self.selected_task();
        let mut row: Vec<(&str, &str)> = match task {
            Some(t) if t.is_orphan() && t.safe() => vec![("⌃X", "remove worktree (merged)")],
            Some(t) if t.is_orphan() => vec![("⌃X", "remove worktree")],
            Some(t) if t.ended.is_some() && t.left && t.safe() => {
                vec![("⏎", "resume"), ("⌃X", "remove worktree (merged)")]
            }
            Some(t) if t.ended.is_some() && t.left => {
                vec![("⏎", "resume"), ("⌃X", "remove worktree")]
            }
            Some(t) if t.ended.is_some() => vec![("⏎", "resume")],
            Some(t) if t.safe() => vec![("⏎", "go"), ("⌃X", "archive (merged)")],
            Some(_) => vec![("⏎", "go"), ("⌃X", "archive")],
            None if self.selected_agent_tab().is_some() => vec![("⏎", "go"), ("⌃X", "archive")],
            None if self.selected_item().is_some() => vec![("⏎", "go")],
            None => vec![],
        };
        // Inbox jumps on cmd+Enter; Enter ends the search.
        if self.view == View::Inbox && !row.is_empty() {
            for (k, d) in &mut row {
                if *k == "⏎" && matches!(*d, "go" | "resume") {
                    *k = "⌘⏎";
                }
            }
            row.insert(0, ("⏎", "clear the search, keeping the highlight"));
        }
        if task.is_some_and(|t| !chooser_links(&t.links).is_empty()) {
            row.push(("⌃B", "work items: open, read, comment, close, mark ready"));
        }
        if task.is_some_and(|t| !t.is_orphan()) {
            row.push(("⌃E", "continue in another harness (claude, pi)"));
            row.push(("⌃H", "move task to another compatible host"));
        }
        if self.view == View::Inbox && task.is_some_and(|t| t.open_pr().is_some()) {
            row.push(("⌃T", "review its pull request in tuicr; :submit sends it"));
        } else if self.preview_want().is_some() {
            row.push(("⌃T", "review its changes in tuicr; y sends the review"));
        }
        if self.view == View::Inbox && self.interruptible() {
            row.push(("⌃C", "interrupt the agent (asks first)"));
        }
        if self.view == View::Inbox && self.suspendable() {
            row.push(("⌃F", "suspend task (closes tab, keeps worktree)"));
        }
        if self.can_pin() {
            row.push((
                "⌃R",
                if task.is_some_and(|t| t.pinned) {
                    "unpin"
                } else {
                    "pin"
                },
            ));
        }
        if self.can_snooze() {
            row.push((
                "⌃Z",
                if task.is_some_and(|t| t.is_snoozed(self.now)) {
                    "wake"
                } else {
                    "snooze"
                },
            ));
        }
        if self.preview_want().is_some() {
            row.push((
                "⇥",
                if self.pending_question().is_some() {
                    "answer the agent's question"
                } else {
                    "message the agent"
                },
            ));
            row.push(("⌃U ⌃D", "scroll back, half a page"));
            row.push((
                "⌃L",
                match self.lens.next() {
                    changes::Lens::Transcript => "show the transcript",
                    changes::Lens::Diff => "show the diff",
                    changes::Lens::Commits => "show the commits",
                },
            ));
            row.push(("⌃Y", "host, session ID and log path to the clipboard"));
        }
        row
    }

    /// The guide under a row's glyph on its second line: an unfolded
    /// spawner's line drops from its glyph to its children's branches, lit
    /// when the highlighted row descends from it.
    fn drop_guide_span(
        &self,
        item: Item,
        active: Option<&Guide>,
        dim: Style,
        lit: Style,
    ) -> Span<'static> {
        if self.folds.get(&item).is_some_and(|f| f.open) {
            let on = Guide::target_for(active, item).is_some();
            Span::styled("│ ", if on { lit } else { dim })
        } else {
            Span::styled("  ", dim)
        }
    }

    /// The badge after a spawner's name (see `Fold`), empty for other rows.
    fn fold_badge(
        &self,
        item: Item,
        bg: Color,
        tick: usize,
        max_width: usize,
    ) -> Vec<Span<'static>> {
        match self.folds.get(&item) {
            Some(f) => f.spans(&self.p, bg, tick, max_width),
            None => Vec::new(),
        }
    }

    /// The help float's keys for moving and searching in this view.
    fn moving_keys(&self) -> Vec<(&'static str, &'static str)> {
        let mut moving = vec![
            ("↑↓ j k ⌃P ⌃N ⌃K ⌃J", "move"),
            ("PgUp PgDn", "page"),
            ("Home End", "first, last"),
        ];
        if self.view == View::Inbox {
            moving.push(("⌥↑↓", "previous, next group"));
        }
        if matches!(self.view, View::Inbox | View::Archive) {
            moving.push(("→ ←", "unfold, fold the agents a task spawned"));
        }
        if self.view == View::Archive {
            moving.extend([
                ("⌃D ⌃U", "half a page"),
                ("gg ⌃G G", "first, last"),
                ("/", "search"),
                ("esc", "leave the search or dismiss a notification"),
                ("⌃W ⌥⌫", "delete a word"),
            ]);
        } else {
            moving.extend([
                ("/", "search"),
                ("esc", "leave the search or dismiss a notification"),
                ("⌃W ⌥⌫", "delete a word"),
            ]);
            // Inbox's ctrl-u scrolls the transcript instead.
            if self.view != View::Inbox {
                moving.push(("⌃U", "clear the search"));
            }
        }
        moving
    }

    /// The help float's keys for switching views and what this view shows.
    fn views_section(&self) -> help::Section {
        let profile = format!("show {}", self.profile.next().name());
        let mut views = vec![
            ("⌘1-5", "Inbox, Work, Usage, Archive, Search"),
            ("⌃A", "archive, and back"),
            ("⌃Q", "transcript search, and back"),
            ("⌃O", profile.as_str()),
        ];
        match self.view {
            View::Inbox if self.sidebar => views.push((
                "⌃S",
                if self.expanded {
                    "show the sidebar"
                } else {
                    "hide the sidebar"
                },
            )),
            View::Inbox => views.push((
                "⌃S",
                if self.expanded {
                    "back to the list"
                } else {
                    "expand the preview"
                },
            )),
            View::Archive => {
                views.push(("⇥", "choose the project, or all"));
                views.push((
                    "⌃S",
                    if self.primary_only {
                        "show spawned tasks"
                    } else {
                        "show primary sessions only"
                    },
                ));
                views.push((
                    "⌃F",
                    if self.kept {
                        "show archived tasks"
                    } else {
                        "hide archived tasks"
                    },
                ));
            }
            View::Usage | View::Work | View::Search => {}
        }
        views.push(("? F1", "these keys"));
        help::Section::new("Views", &views)
    }

    /// Scrollback's footer: the search being typed, else its keys, with
    /// where the cursor is on the right.
    fn draw_scrollback_footer(&self, f: &mut Frame, area: Rect, sb: &scrollback::Scrollback) {
        let p = &self.p;
        if let Some(t) = &sb.typing {
            let line = Line::from(vec![
                Span::styled(
                    if t.forward { " /" } else { " ?" },
                    Style::new().fg(p.gold).add_modifier(Modifier::BOLD),
                ),
                Span::styled(t.query.clone(), Style::new().fg(p.text)),
                Span::styled("▏", Style::new().fg(p.subtle)),
            ]);
            return f.render_widget(line, area);
        }
        let right = Span::styled(
            format!(
                "{}SCROLLBACK {}/{} ",
                Some(sb.typed())
                    .filter(|t| !t.is_empty())
                    .map_or_else(String::new, |t| format!("{t}  ")),
                sb.cursor + 1,
                sb.len()
            ),
            Style::new().fg(p.iris),
        );
        let right_w = str_width(&right.content);
        let room = (area.width as usize).saturating_sub(right_w + 1);
        let mut spans = if let Some(note) = &sb.note {
            vec![
                Span::raw(" "),
                Span::styled(note.clone(), Style::new().fg(p.love)),
            ]
        } else {
            let mut keys = if sb.anchor.is_some() {
                vec![("y", "copy selection", p.subtle)]
            } else {
                vec![("yy", "copy line", p.subtle), ("v V", "select", p.subtle)]
            };
            if !sb.nav.marks.is_empty() {
                keys.push(("[ ]", sb.nav.what, p.subtle));
            }
            keys.extend([("q", "done", p.subtle), ("F1", "keys", p.subtle)]);
            draw::hints(p, &keys, room).0
        };
        let used: usize = spans.iter().map(|s| str_width(&s.content)).sum();
        spans.push(Span::raw(
            " ".repeat((area.width as usize).saturating_sub(used + right_w)),
        ));
        spans.push(right);
        f.render_widget(Line::from(spans), area);
    }

    /// The footer, in the frame's bottom border as the shortcut is in its
    /// top one: the border runs on through its gaps, a space either side
    /// of what it shows.
    fn draw_footer_in_border(&self, f: &mut Frame) {
        let outer = f.area();
        if outer.width < 6 || outer.height < 2 {
            return;
        }
        let row = Rect {
            x: outer.x + 2,
            y: outer.bottom() - 1,
            width: outer.width - 4,
            height: 1,
        };
        let border = Style::new().fg(self.border()).bg(self.p.base);
        let buf = f.buffer_mut();
        for x in row.x..row.right() {
            buf[(x, row.y)].set_symbol(" ");
        }
        self.draw_footer(f, row);
        let buf = f.buffer_mut();
        let blank = |buf: &ratatui::buffer::Buffer, x: u16| buf[(x, row.y)].symbol() == " ";
        let mut x = row.x;
        while x < row.right() {
            if !blank(buf, x) {
                x += 1;
                continue;
            }
            let start = x;
            while x < row.right() && blank(buf, x) {
                x += 1;
            }
            // Gaps between hints are three spaces; longer ones are border,
            // as is all of an empty footer.
            let (from, to) = (
                if start == row.x { start } else { start + 1 },
                if x == row.right() { x } else { x - 1 },
            );
            if x - start > 3 && from < to {
                for bx in from..to {
                    buf[(bx, row.y)].set_symbol("─").set_style(border);
                }
            }
        }
    }

    /// Format a task's unclosed Fizzy cards for the archive confirmation footer,
    /// returning `(noun, list)` e.g. `("open card", "#1414 \"stop_task…\"")`.
    fn open_cards_note(cards: &[&model::Link]) -> (&'static str, String) {
        let all_unverified = cards.iter().all(|c| c.state.is_empty());
        let noun = match (all_unverified, cards.len()) {
            (true, 1) => "unverified card",
            (true, _) => "unverified cards",
            (false, 1) => "open card",
            (false, _) => "open cards",
        };
        let mut items: Vec<String> = cards
            .iter()
            .take(2)
            .map(|c| {
                let title = c.title.trim();
                if title.is_empty() {
                    format!("#{}", c.reference)
                } else {
                    let short = work::clip(title, 36);
                    format!("#{} \"{short}\"", c.reference)
                }
            })
            .collect();
        if cards.len() > 2 {
            items.push(format!("+{}", cards.len() - 2));
        }
        (noun, items.join(", "))
    }

    fn dirty_files_note(t: &Task) -> String {
        let mut list = t.dirty_files.join(", ");
        if t.dirty > t.dirty_files.len() as u64 {
            let _ = write!(list, " +{}", t.dirty - t.dirty_files.len() as u64);
        }
        list
    }

    fn archive_warning_note(t: &Task, open_cards: &[&model::Link]) -> String {
        let mut parts = Vec::new();
        if !t.active_layer.is_empty() {
            parts.push(format!("LIVE LAYER on {}: {}", t.host, t.active_layer));
        }
        if t.dirty > 0 {
            parts.push(format!("uncommitted: {}", Self::dirty_files_note(t)));
        }
        if !open_cards.is_empty() {
            let (noun, list) = Self::open_cards_note(open_cards);
            parts.push(format!("{noun}: {list}"));
        }
        format!(" ({})", parts.join("; "))
    }

    fn force_warning_note(t: &Task, open_cards: &[&model::Link]) -> String {
        let mut parts = Vec::new();
        if t.dirty > 0 {
            parts.push(format!("throws away {}", Self::dirty_files_note(t)));
        }
        if !t.active_layer.is_empty() {
            if t.dirty > 0 {
                parts.push(format!(
                    "deletes LIVE layer {} on {}",
                    t.active_layer, t.host
                ));
            } else {
                parts.push(format!(
                    "deletes worktree of LIVE layer {} on {}",
                    t.active_layer, t.host
                ));
            }
        }
        if !open_cards.is_empty() {
            let (noun, list) = Self::open_cards_note(open_cards);
            parts.push(format!("leaves {noun} {list}"));
        }
        format!(" {}", parts.join(" AND "))
    }

    /// The footer while ctrl-x has armed the selected task's archive: what
    /// Enter will do, and what it throws away or leaves open.
    fn armed_task_spans(&self, t: &Task) -> Vec<Span<'static>> {
        let p = &self.p;
        let mut spans = vec![Span::raw(" ")];
        let key = Style::new().fg(p.love).add_modifier(Modifier::BOLD);
        let has_layer = !t.active_layer.is_empty();
        let open_cards = t.open_cards();
        match self.armed {
            Armed::Archive if t.archive_warning() => {
                spans.push(Span::styled("⏎", key));
                spans.push(Span::styled(
                    format!(" archive {}", t.label()),
                    Style::new().fg(p.love),
                ));
                let warn_style = if has_layer {
                    Style::new().fg(p.love).add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(p.gold)
                };
                spans.push(Span::styled(
                    Self::archive_warning_note(t, &open_cards),
                    warn_style,
                ));
                spans.push(Span::styled(
                    " · other keys cancel",
                    Style::new().fg(p.muted),
                ));
            }
            Armed::Force => {
                spans.push(Span::styled(
                    "Are you sure? ",
                    Style::new().fg(p.love).add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled("⏎", key));
                spans.push(Span::styled(
                    Self::force_warning_note(t, &open_cards),
                    Style::new().fg(p.love).add_modifier(if has_layer {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ));
                spans.push(Span::styled(
                    " · other keys cancel",
                    Style::new().fg(p.muted),
                ));
            }
            _ => {
                let what = if t.ended.is_some() {
                    "removes worktree"
                } else {
                    "closes tab, removes worktree"
                };
                spans.push(Span::styled("⏎", key));
                spans.push(Span::styled(
                    format!(" archive {}", t.label()),
                    Style::new().fg(p.love),
                ));
                spans.push(Span::styled(
                    format!(": {what} · other keys cancel"),
                    Style::new().fg(p.muted),
                ));
            }
        }
        spans
    }

    /// The footer while ctrl-g, ctrl-m, ctrl-x or ctrl-z has armed an
    /// approval or a squash-merge of the Work view's highlighted pull
    /// request, or a move of its highlighted card to Done or Not Now.
    fn armed_pr_line(&self) -> Option<Line<'static>> {
        let (action, name, title) = self.work.armed_item().filter(|_| self.view == View::Work)?;
        let p = &self.p;
        let key = Style::new().fg(p.love).add_modifier(Modifier::BOLD);
        let what = match action {
            Action::Close => format!(" move {name} {title} to Done"),
            Action::Postpone => format!(" move {name} {title} to Not Now"),
            _ => format!(" {} {name} {title}", action.verb()),
        };
        Some(Line::from(vec![
            Span::raw(" "),
            Span::styled("⏎", key),
            Span::styled(what, Style::new().fg(p.love)),
            Span::styled(" · other keys cancel", Style::new().fg(p.muted)),
        ]))
    }

    /// The footer while ctrl-c has armed an interrupt of the highlighted
    /// agent.
    fn armed_interrupt_line(&self) -> Line<'static> {
        let p = &self.p;
        let key = Style::new().fg(p.love).add_modifier(Modifier::BOLD);
        Line::from(vec![
            Span::raw(" "),
            Span::styled("⏎", key),
            Span::styled(
                format!(" interrupt {}", self.selected_label()),
                Style::new().fg(p.love),
            ),
            Span::styled(
                ": presses Escape in its tab · other keys cancel",
                Style::new().fg(p.muted),
            ),
        ])
    }

    /// The footer while ctrl-f has armed a suspend of the highlighted open
    /// task.
    fn armed_suspend_line(&self) -> Line<'static> {
        let p = &self.p;
        let key = Style::new().fg(p.iris).add_modifier(Modifier::BOLD);
        Line::from(vec![
            Span::raw(" "),
            Span::styled("⏎", key),
            Span::styled(
                format!(" suspend {}", self.selected_label()),
                Style::new().fg(p.iris),
            ),
            Span::styled(
                ": closes tab, keeps worktree · other keys cancel",
                Style::new().fg(p.muted),
            ),
        ])
    }

    /// Footer key hints (key, what it does), as many as fit.
    fn draw_hints(&self, f: &mut Frame, area: Rect, hints: &[(&str, &str)]) {
        let p = &self.p;
        let hints: Vec<(&str, &str, Color)> =
            hints.iter().map(|&(k, d)| (k, d, p.subtle)).collect();
        let (spans, _) = draw::hints(p, &hints, area.width as usize);
        f.render_widget(Line::from(spans), area);
    }

    /// The footer's hints for the snooze prompt, work items or project
    /// chooser, when one is open: the one place their keys are shown.
    fn popup_hints(&self) -> Option<Vec<(&'static str, &'static str)>> {
        if let Some(z) = &self.snooze {
            let enter = match z.until {
                Ok(0) => "wake",
                _ => "snooze",
            };
            return Some(vec![("⏎", enter), ("esc", "cancel"), ("F1", "keys")]);
        }
        if let Some(i) = &self.items {
            return Some(i.hints());
        }
        if let Some(h) = &self.harness {
            return Some(h.hints());
        }
        if let Some(m) = &self.move_host {
            return Some(m.hints());
        }
        self.projects.as_ref().map(|_| projects::Chooser::hints())
    }

    /// Footer hints for views with their own hint sets (Work and Search),
    /// with the view strip hint placed before the keys float hint.
    fn view_footer_hints(&self) -> Option<Vec<(&'static str, &'static str)>> {
        let mut hints = match self.view {
            View::Work => self.work.hints(),
            View::Search => self.search.hints(&self.tasks),
            _ => return None,
        };
        let at = hints
            .iter()
            .position(|h| h.0 == "?" || h.0 == "F1")
            .unwrap_or(hints.len());
        hints.insert(at, VIEW_HINT);
        Some(hints)
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let p = &self.p;
        if let Some(h) = &self.help {
            return self.draw_hints(f, area, &h.hints());
        }
        if let Some(sb) = &self.scrollback {
            return self.draw_scrollback_footer(f, area, sb);
        }
        if let Some(q) = &self.question {
            let hints = q.hints(p);
            let (spans, _) = draw::hints(p, &hints, area.width as usize);
            f.render_widget(Line::from(spans), area);
            return;
        }
        if let Some(r) = &self.reply {
            let ghost = self.reply_suggestion().is_some();
            let ready = ghost || (!r.prompt.text().is_empty() && r.prompt.saved_ok);
            let mut hints = vec![("⏎", "send", if ready { p.pine } else { p.muted })];
            if ghost {
                hints.push(("⇥", "take suggestion", p.subtle));
            }
            hints.extend([("⌃G", "editor", p.subtle), ("F1", "keys", p.subtle)]);
            let (spans, _) = draw::hints(p, &hints, area.width as usize);
            f.render_widget(Line::from(spans), area);
            return;
        }
        if let Some(hints) = self.popup_hints() {
            return self.draw_hints(f, area, &hints);
        }
        if let (true, Some(t)) = (self.armed.archives(), self.selected_task()) {
            f.render_widget(Line::from(self.armed_task_spans(t)), area);
            return;
        }
        if self.armed == Armed::Interrupt {
            f.render_widget(self.armed_interrupt_line(), area);
            return;
        }
        if self.armed == Armed::Suspend {
            f.render_widget(self.armed_suspend_line(), area);
            return;
        }
        if let Some(line) = self.armed_pr_line() {
            f.render_widget(line, area);
            return;
        }
        if let (true, Some(t)) = (self.armed.archives(), self.selected_agent_tab()) {
            let key = Style::new().fg(p.love).add_modifier(Modifier::BOLD);
            let line = Line::from(vec![
                Span::raw(" "),
                Span::styled("⏎", key),
                Span::styled(
                    format!(" archive {}", self.tabs[t].name),
                    Style::new().fg(p.love),
                ),
                Span::styled(
                    ": closes tab, removes its worktree · other keys cancel",
                    Style::new().fg(p.muted),
                ),
            ]);
            f.render_widget(line, area);
            return;
        }
        if let Some(hints) = self.view_footer_hints() {
            return self.draw_hints(f, area, &hints);
        }
        let archive_primary = if self.primary_only { "all" } else { "primary" };
        let hints: &[(&str, &str, Color)] = if self.quick {
            &[("⏎", "jump", p.subtle), ("esc", "close", p.subtle)]
        } else if self.view == View::Archive {
            &[
                ("⇥", "project", p.subtle),
                ("⌃S", archive_primary, p.subtle),
                (VIEW_HINT.0, VIEW_HINT.1, p.subtle),
                ("?", "keys", p.subtle),
            ]
        } else {
            &[
                (VIEW_HINT.0, VIEW_HINT.1, p.subtle),
                ("?", "keys", p.subtle),
            ]
        };
        let (spans, used) = draw::hints(p, hints, area.width as usize);
        f.render_widget(Line::from(spans), area);
        // The summary only when it still fits beside the hints.
        if self.view != View::Inbox {
            return;
        }
        let n = self.sessions.len();
        let summary = format!("{n} session{}", if n == 1 { "" } else { "s" });
        if used + str_width(&summary) + 1 > area.width as usize {
            return;
        }
        f.render_widget(
            Line::styled(format!("{summary} "), Style::new().fg(p.muted)).right_aligned(),
            area,
        );
    }
}

// ---------------------------------------------------------------- standalone

impl App {
    /// Start a standalone picker's data (see `standalone::Feed`).
    fn start_feed(&mut self) {
        self.feed = Some(standalone::Feed::start(self.quick));
    }

    /// Ask for the data again after an action, keeping what is shown until
    /// it comes.
    fn refetch(&mut self) {
        if !matches!(self.tasks_load, Tasks::Failed) {
            self.tasks_load = Tasks::Waiting;
        }
        if let Some(feed) = &self.feed {
            feed.poke();
        }
    }

    /// Tell a standalone picker's feed which pane to capture, when it changes.
    fn ask_preview(&mut self) {
        let Some(feed) = &self.feed else { return };
        let want = self.preview_want();
        let changes = want
            .clone()
            .filter(|_| self.lens != changes::Lens::Transcript);
        if changes != self.asked_changes {
            feed.changes(changes.clone());
            self.asked_changes = changes;
        }
        if want != self.asked {
            feed.preview(want.clone());
            self.asked = want;
        }
    }

    /// Tell the feed when Usage is shown, to keep it current only then.
    fn ask_usage(&mut self) {
        let shown = self.view == View::Usage;
        if let Some(feed) = &self.feed
            && shown != self.asked_usage
        {
            feed.usage(shown);
            self.asked_usage = shown;
        }
    }

    /// Whether `(session, window)` is hidden by a running or settling archive
    /// or suspend (see `gone`).
    fn is_gone_key(&self, session: &str, window: &str) -> bool {
        self.gone
            .as_ref()
            .is_some_and(|g| g.keys.iter().any(|(s, w)| s == session && w == window))
    }

    /// Whether `item` is a row an archive or suspend is taking away (see `gone`).
    fn is_gone(&self, item: Item) -> bool {
        self.gone
            .as_ref()
            .is_some_and(|g| self.key_of(item).is_some_and(|k| g.keys.contains(&k)))
    }

    /// Whether `tasks` still list any row an archive took away as open.
    /// When an archive kept at least one child (`partial`), only the archived
    /// root has to settle so kept children reappear once the full read arrives.
    fn gone_open(&self, tasks: &[Task]) -> bool {
        let Some(gone) = &self.gone else {
            return false;
        };
        if gone.finished.is_some_and(|at| at.elapsed() > GONE_TTL) {
            return false;
        }
        let open = |(session, window): &Key| {
            tasks
                .iter()
                .any(|t| t.ended.is_none() && &t.session_id == session && &t.window_id == window)
        };
        if gone.partial {
            open(&gone.root)
        } else {
            gone.keys.iter().any(open)
        }
    }

    /// Clear `gone` once the full tasks read has settled it and no tab for
    /// a row it waits on is left: the tab list can lag the registry by a
    /// refresh, and clearing early would bring the closed tab's row back
    /// until then.
    fn settle_gone(&mut self) {
        let Some(gone) = &self.gone else { return };
        if !gone.tasks_settled {
            return;
        }
        let expired = gone.finished.is_some_and(|at| at.elapsed() > GONE_TTL);
        let waits = |k: &Key| {
            if gone.partial {
                k == &gone.root
            } else {
                gone.keys.contains(k)
            }
        };
        let tab_left = (0..self.tabs.len())
            .filter_map(|t| self.key_of(Item::Tab(t)))
            .any(|k| waits(&k));
        if expired || !tab_left {
            self.gone = None;
        }
    }

    /// Clear `gone` if a finished archive somehow never settled within
    /// `GONE_TTL`, so no row can remain hidden indefinitely.
    fn expire_gone(&mut self) {
        if self.archiving.is_none()
            && self
                .gone
                .as_ref()
                .is_some_and(|g| g.finished.is_some_and(|at| at.elapsed() > GONE_TTL))
        {
            self.gone = None;
            self.refilter();
        }
    }

    /// Take the highlighted row (and, when `cascade` is true, its open
    /// descendants) out of the lists before its archive or suspend runs, with
    /// the highlight moved to the next remaining row below it (above, at the
    /// end).
    fn hide_for_archive(&mut self, cascade: bool) {
        let Some(key) = self.selected_key() else {
            return;
        };
        let mut keys = HashSet::from([key.clone()]);
        if cascade {
            collect_open_descendants(&self.tasks, [key.1.clone()], &mut keys);
        }
        let at = self.selected.unwrap_or(0);
        let remaining =
            |i: &Item| selectable(i) && self.key_of(*i).is_none_or(|k| !keys.contains(&k));
        let below = self
            .rows
            .iter()
            .enumerate()
            .skip(at + 1)
            .find(|(_, i)| remaining(i));
        let above = self
            .rows
            .iter()
            .enumerate()
            .take(at)
            .rev()
            .find(|(_, i)| remaining(i));
        let want = below.or(above).and_then(|(_, &i)| self.key_of(i));
        self.gone = Some(Gone {
            root: key,
            keys,
            cascade,
            partial: false,
            finished: None,
            tasks_settled: false,
        });
        self.refilter_to(want);
    }

    /// A finished archive's outcome, as the note; then fetch again.
    fn take_archived(&mut self) {
        let Some(rx) = &self.archiving else { return };
        match rx.try_recv() {
            Ok(r) => {
                self.archiving = None;
                // A failed archive left the row(s) where they were: show them
                // now. A done one stays hidden until the full read settles it.
                if let Ok(msg) = &r {
                    if let Some(gone) = &mut self.gone {
                        gone.partial = msg.contains("; kept ");
                        gone.finished = Some(Instant::now());
                    }
                } else {
                    self.gone = None;
                    self.refilter();
                }
                self.note = Some(match r {
                    Ok(msg) => Toast::info(msg),
                    Err(e) => Toast::error(e),
                });
                self.refetch();
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.archiving = None;
                self.gone = None;
                self.refilter();
                if self.note.as_ref().is_some_and(Toast::is_progress) {
                    self.note = Some(Toast::error("archive stopped unexpectedly"));
                }
                self.refetch();
            }
        }
    }

    /// Data that has arrived from the feed.
    fn take_fetched(&mut self) {
        let Some(feed) = &self.feed else { return };
        let mut got = Vec::new();
        while let Ok(text) = feed.rx.try_recv() {
            got.push(text);
        }
        for text in got {
            self.paste(&text);
        }
    }

    /// Run an archive or suspend action on a background thread and hide the
    /// affected row(s) while it runs.
    fn start_background_action(
        &mut self,
        verb: &str,
        label: &str,
        host: &str,
        cascade: bool,
        run: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) -> Option<Toast> {
        self.armed = Armed::No;
        if self.archiving.is_some() {
            self.note = Some(Toast::error(
                "one action at a time: wait for the current one to finish",
            ));
            return None;
        }
        let note = Toast::progress(format!("{verb} {label} on {host}…"));
        self.hide_for_archive(cascade);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(run());
        });
        self.archiving = Some(rx);
        Some(note)
    }

    /// The keys that act: Enter, ctrl-r, ctrl-t, and Enter in the
    /// snooze prompt and reply box; false for other keys.
    fn standalone_key(&mut self, k: KeyEvent, term: &mut DefaultTerminal) -> bool {
        // The keys float and scrollback have every key while they last.
        if self.help.is_some() || self.scrollback.is_some() {
            return false;
        }
        // The modal floats (work items, switch-harness, move-host) have every
        // key while open.
        if self.run_modal_key(k, term) {
            return true;
        }
        // The Work view's own keys (see work.rs); the rest search and
        // switch views as in the others.
        if self.view == View::Work {
            return self.run_work_key(k, term);
        }
        // The Search view's own keys (see search.rs); global view/help/store
        // keys pass through to `key`.
        if self.view == View::Search {
            return self.run_search_key(k, term);
        }
        // The Archive's project chooser has every key, Enter included.
        if self.projects.is_some() {
            return false;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        // The question card handles every key while open; submitting drives
        // `agy`'s live prompt and keeps the card on failure.
        if self.question.is_some() {
            return self.send_question(k, term);
        }
        // The reply box's Enter sends the message; other keys edit it. A
        // failed send keeps the box, so the message isn't lost.
        if self.reply.is_some() {
            return self.send_reply(k);
        }
        // The snooze prompt's Enter saves the snooze; other keys edit it.
        if self.snooze.is_some() {
            return self.save_snooze(k);
        }
        // Pin or unpin in the registry, then here.
        if matches!(k.code, KeyCode::Char('r') if ctrl) {
            self.pin_selected();
            return true;
        }
        if matches!(k.code, KeyCode::Char('t') if ctrl) && self.view == View::Inbox {
            self.review_task();
            return true;
        }
        if !matches!(k.code, KeyCode::Enter) {
            return false;
        }
        if self.inbox_enter(k) {
            return true;
        }
        let Some(pick) = standalone::parse_pick(&self.pick()) else {
            return true;
        };
        let label = self.selected_label();
        let done = |r: Result<(), String>, msg: String| match r {
            Ok(()) => Toast::info(msg),
            Err(e) => Toast::error(e),
        };
        let note = match pick.action.as_str() {
            // As the config types ctrl-x for `ask`: on to "are you sure".
            "ask" => {
                self.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
                return true;
            }
            "archive" | "archive-open-cards" | "force-archive" => {
                let action = pick.action.clone();
                let host = pick.host.clone();
                let Some(note) =
                    self.start_background_action("Archiving", &label, &host, true, move || {
                        standalone::archive(&action, &pick)
                    })
                else {
                    return true;
                };
                note
            }
            "suspend" => {
                let host = pick.host.clone();
                let Some(note) =
                    self.start_background_action("Suspending", &label, &host, false, move || {
                        standalone::suspend(&pick)
                    })
                else {
                    return true;
                };
                note
            }
            "interrupt" => self.interrupt(&pick, &label),
            // The picker stays: on to Inbox, highlighting the resumed task
            // once it lists, as for a session started from Work.
            "resume" => {
                self.busy(term, format!("Resuming {label}…"));
                match standalone::resume_here(&pick) {
                    Ok((host, session, window)) => {
                        self.query.clear();
                        self.set_view(View::Inbox);
                        self.launched = Some(((session, window), Instant::now()));
                        Toast::info(format!("resumed {label} on {host}"))
                    }
                    Err(e) => Toast::error(e),
                }
            }
            _ => {
                let r = standalone::go(&pick);
                // Jumped away: come back to an empty search.
                if r.is_ok() {
                    self.clear_search();
                }
                done(r, format!("showed {label}"))
            }
        };
        self.note = Some(note);
        self.refetch();
        true
    }

    /// Inbox's plain Enter: end a search on the row it found, which stays
    /// highlighted (cmd+Enter jumps to it). False for cmd+Enter, other
    /// views and an armed archive or interrupt, which act as before.
    fn inbox_enter(&mut self, k: KeyEvent) -> bool {
        if self.view != View::Inbox
            || self.armed != Armed::No
            || k.modifiers.contains(KeyModifiers::SUPER)
        {
            return false;
        }
        if self.query.is_empty() {
            let hint = if self.selected_task().is_some_and(Task::is_suspended) {
                "⌘⏎ resumes this suspended task"
            } else {
                "⌘⏎ jumps to the highlighted tab"
            };
            self.note = Some(Toast::info(hint));
        } else {
            self.clear_search();
        }
        true
    }

    /// ctrl-t in Inbox: review the highlighted task's open pull request in
    /// tuicr, whose :submit sends it to GitHub; without one, the agent's
    /// changes, which the float sends to the agent once John says so. Both
    /// run in a float over the picker (see the CLI's review.rs).
    fn review_task(&mut self) {
        if let Some((profile, pr, name)) = self.selected_task().and_then(|t| {
            let pr = t.open_pr()?;
            let reference = if pr.url.is_empty() {
                pr.reference.clone()
            } else {
                pr.url.clone()
            };
            Some((t.profile.clone(), reference, pr.name(None)))
        }) {
            self.note = Some(match standalone::review_float(&["pr", &profile, &pr]) {
                Ok(()) => Toast::info(format!("reviewing {name} in tuicr")),
                Err(e) => Toast::error(e),
            });
            return;
        }
        let Some(want) = self.preview_want() else {
            self.note = Some(Toast::error("highlight an agent to review its changes"));
            return;
        };
        let label = self.selected_label();
        self.note = Some(
            match standalone::review_float(&["task", &want.target, &want.session, &want.window]) {
                Ok(()) => Toast::info(format!("reviewing {label} in tuicr")),
                Err(e) => Toast::error(e),
            },
        );
    }

    /// Enter on an armed interrupt: press Escape in the agent's tab; the
    /// outcome to show.
    fn interrupt(&mut self, pick: &standalone::Pick, label: &str) -> Toast {
        self.armed = Armed::No;
        match standalone::interrupt(pick) {
            Ok(msg) => Toast::info(msg),
            Err(e) => Toast::error(format!("{label}: {e}")),
        }
    }

    /// Run what a key in the Work view asks for: start a session from the
    /// highlighted item, show its task, read it or open it; false for the
    /// keys it leaves to the list.
    fn run_work_key(&mut self, k: KeyEvent, term: &mut DefaultTerminal) -> bool {
        // Any other key drops a ctrl-v waiting on the item.
        self.work.detail.want_scroll = false;
        self.work.detail.want_key = None;
        let page = usize::try_from(self.page()).unwrap_or(1);
        let shown = (self.work.project, self.work.kind);
        let outcome = self.work.key(k, page);
        // Another project or kind: its listing may already be kept, and no
        // fetch will come to build its rows.
        if (self.work.project, self.work.kind) != shown {
            self.refilter();
        }
        match outcome {
            work::Outcome::Pass => return false,
            work::Outcome::Stay => {}
            work::Outcome::Refuse(why) => self.note = Some(Toast::error(why)),
            work::Outcome::Arm => self.note = None,
            work::Outcome::Act {
                action,
                item,
                url,
                name,
            } => self.act_on_pr(action, &item, &url, &name, term),
            work::Outcome::Open(url) => {
                self.note = Some(match standalone::open_url(&url) {
                    Ok(()) => Toast::info(format!("opened {url}")),
                    Err(e) => Toast::error(e),
                });
            }
            work::Outcome::Go(to) => {
                let pick = standalone::Pick {
                    action: "go".into(),
                    host: to.host,
                    session: to.session,
                    window: to.window,
                };
                self.note = Some(match standalone::go(&pick) {
                    Ok(()) => Toast::info(format!("showed {}", to.label)),
                    Err(e) => Toast::error(e),
                });
            }
            work::Outcome::Scroll(k) => {
                let link = self.work.selected_link();
                if self.work.detail.visible && !self.work.detail.busy(link.as_ref()) {
                    self.enter_scrollback(k);
                } else {
                    // No room beside the list, or still reading: give it
                    // the view, then scroll once it is drawn and has come
                    // (see `take_work`).
                    self.work.detail.expanded |= !self.work.detail.visible;
                    self.work.detail.want_scroll = true;
                    self.work.detail.want_key = k;
                }
            }
            work::Outcome::Launch { path, url, name } => self.launch(path, url, name),
            work::Outcome::Review { profile, url, name } => {
                self.note = Some(match standalone::review_float(&["pr", &profile, &url]) {
                    Ok(()) => Toast::info(format!("reviewing {name} in tuicr")),
                    Err(e) => Toast::error(e),
                });
            }
        }
        true
    }

    /// Approve or squash-merge a pull request the Work view lists, or move
    /// a card it lists to Done or Not Now, under its project's profile,
    /// then list the project again to show it.
    fn act_on_pr(
        &mut self,
        action: Action,
        item: &switchyard_core::item_actions::Item,
        url: &str,
        name: &str,
        term: &mut DefaultTerminal,
    ) {
        let profile = self
            .work
            .current()
            .map(|p| p.profile.clone())
            .unwrap_or_default();
        let doing = match action {
            Action::Merge => format!("Squash-merging {name}"),
            Action::Close => format!("Moving {name} to Done"),
            Action::Postpone => format!("Moving {name} to Not Now"),
            _ => format!("Approving {name}"),
        };
        self.busy(term, format!("{doing}…"));
        self.note = Some(
            match standalone::item_action(action, item, "", &profile, url) {
                Ok(done) => {
                    self.work.load(true);
                    Toast::info(done)
                }
                Err(e) => Toast::error(e),
            },
        );
    }

    /// Start a session from a work item in the background: auto host,
    /// claude, named from the item (see core's `launch`).
    fn launch(&mut self, path: String, url: String, name: String) {
        if !switchyard_core::config::has_control_plane() {
            self.note = Some(Toast::error(
                "no control plane configured to start sessions",
            ));
            return;
        }
        self.note = Some(Toast::progress(format!("Starting {name}…")));
        self.work.starting.insert(url.clone());
        // Inbox is where the new session will show: go there now, with the
        // Work view's search cleared, and highlight it when it lists.
        self.query.clear();
        self.set_view(View::Inbox);
        let (tx, rx) = chan::channel();
        let item = url.clone();
        std::thread::spawn(move || {
            let _ = tx.send(standalone::launch(&path, &item));
        });
        self.launching.push(Launching { url, name, rx });
    }

    /// Finished listings and launches from the Work view.
    fn take_work(&mut self) {
        if self.work.receive() && self.view == View::Work {
            self.refilter();
            self.note_work_missed();
        }
        if self.view == View::Work {
            self.work.poll_detail();
            // Scrollback is for one item and lens.
            let want = self.work.selected_link().map(|l| self.work.detail.pane(&l));
            if self
                .scrollback
                .as_ref()
                .is_some_and(|sb| sb.pane.target == "work" && Some(&sb.pane) != want.as_ref())
            {
                self.leave_scrollback();
            }
            // Once its side is drawn and has come, if ctrl-v asked first.
            if self.work.detail.want_scroll
                && self.work.detail.visible
                && !self.work.detail.busy(self.work.selected_link().as_ref())
            {
                self.work.detail.want_scroll = false;
                let k = self.work.detail.want_key.take();
                self.enter_scrollback(k);
            }
        }
        let mut done = Vec::new();
        self.launching.retain(|l| match l.rx.try_recv() {
            Ok(r) => {
                done.push((l.url.clone(), l.name.clone(), Some(r)));
                false
            }
            Err(TryRecvError::Empty) => true,
            Err(TryRecvError::Disconnected) => {
                done.push((l.url.clone(), l.name.clone(), None));
                false
            }
        });
        for (url, name, r) in done {
            match r {
                Some(Ok((host, session, window))) => {
                    self.launched = Some(((session, window), Instant::now()));
                    // Don't immediately hide a fresh error alert (e.g. an
                    // autoname harness failure) with the routine "started" toast.
                    let keep_error = self
                        .note
                        .as_ref()
                        .is_some_and(|n| n.is_error() && !n.expired(Instant::now()));
                    if !keep_error {
                        self.note = Some(Toast::info(format!("started {name} on {host}")));
                    }
                }
                Some(Err(e)) => {
                    self.work.starting.remove(&url);
                    self.note = Some(Toast::error(format!("{name}: {e}")));
                }
                None => {
                    self.work.starting.remove(&url);
                    self.note = Some(Toast::error(format!("{name}: the launch went away")));
                }
            }
            self.focus_launched();
            self.refetch();
        }
    }

    /// Switch to the Work view on the highlighted task's project and
    /// highlight `link` there once it lists (see work.rs's `focus_on`).
    fn show_in_work(&mut self, link: Link) {
        self.items = None;
        self.query.clear();
        self.work.focus_on(link);
        self.set_view(View::Work);
        self.note_work_missed();
    }

    /// Show a toast when an item the Work view was asked to show
    /// isn't among its project's open ones.
    fn note_work_missed(&mut self) {
        if let Some(l) = self.work.missed.take() {
            let project = self.work.current().map_or("", |p| p.name.as_str());
            let what = if self.work.kind == work::Kind::Prs {
                "open pull requests"
            } else {
                "open work items"
            };
            self.note = Some(Toast::error(format!(
                "{} isn't among {project}'s {what}",
                l.name(None)
            )));
        }
    }

    /// Run a key for whichever modal float (`items`, `harness`, `move_host`)
    /// is currently open; false when none is open.
    fn run_modal_key(&mut self, k: KeyEvent, term: &mut DefaultTerminal) -> bool {
        if self.items.is_some() {
            self.run_items_key(k, term);
            return true;
        }
        if self.harness.is_some() {
            self.run_harness_key(k, term);
            return true;
        }
        if self.move_host.is_some() {
            self.run_move_host_key(k, term);
            return true;
        }
        false
    }

    /// Run what the work items float asks for on `k`: open a URL (closing
    /// the float), or take an action on its item, keeping the float open
    /// with the text if it fails.
    fn run_items_key(&mut self, k: KeyEvent, term: &mut DefaultTerminal) {
        match self.items_key(k) {
            Some(items::Outcome::Open(url)) => {
                self.note = Some(match standalone::open_url(&url) {
                    Ok(()) => {
                        self.items = None;
                        Toast::info(format!("opened {url}"))
                    }
                    Err(e) => Toast::error(e),
                });
            }
            Some(items::Outcome::Show(link)) => self.show_in_work(link),
            Some(items::Outcome::Read) => {
                let Some((link, profile, name)) = self.items.as_ref().map(|i| {
                    (
                        i.entries[i.selected].link.clone(),
                        i.profile.clone(),
                        i.selected_name(),
                    )
                }) else {
                    return;
                };
                self.busy(term, format!("Reading {name}…"));
                match standalone::item_thread(&link, &profile) {
                    Ok(thread) => {
                        self.note = None;
                        if let Some(i) = &mut self.items {
                            i.show(thread);
                        }
                    }
                    Err(e) => self.note = Some(Toast::error(e)),
                }
            }
            Some(items::Outcome::Run { action, item, body }) => {
                let profile = self
                    .items
                    .as_ref()
                    .map(|i| i.profile.clone())
                    .unwrap_or_default();
                let url = self
                    .items
                    .as_ref()
                    .map(|i| i.entries[i.selected].link.url.clone())
                    .unwrap_or_default();
                let name = self
                    .items
                    .as_ref()
                    .map_or_else(|| item.name(), items::Items::selected_name);
                self.busy(term, format!("{} {name}…", action.verb()));
                // Core names the item with its repo; say it as the float does.
                match standalone::item_action(action, &item, &body, &profile, &url) {
                    Ok(msg) => {
                        self.items = None;
                        self.note = Some(Toast::info(msg.replace(&item.name(), &name)));
                        self.refetch();
                    }
                    Err(e) => {
                        if let Some(i) = &mut self.items {
                            i.failed(action, &body);
                        }
                        self.note = Some(Toast::error(e));
                    }
                }
            }
            _ => {}
        }
    }

    /// Run what the switch-harness float asks for on `k`: continue the live or
    /// archived task in the chosen harness/model via Atuin Threads, keeping the
    /// float open on failure so the error stays readable and retryable.
    fn run_harness_key(&mut self, k: KeyEvent, term: &mut DefaultTerminal) {
        let Some(harness::Outcome::Switch(spec)) = self.harness_key(k) else {
            return;
        };
        let Some((label, ended)) = self.harness.as_ref().map(|h| (h.label.clone(), h.ended)) else {
            return;
        };
        let Some(pick) = standalone::parse_pick(&self.pick()) else {
            return;
        };
        self.busy(term, format!("Continuing {label} in {spec}…"));
        match standalone::switch_harness(&pick, &spec) {
            Ok((host, session, window)) => {
                self.harness = None;
                if ended {
                    self.query.clear();
                    self.set_view(View::Inbox);
                    self.launched = Some(((session, window), Instant::now()));
                } else {
                    self.preview = None;
                    if let Some(feed) = &self.feed {
                        feed.preview(None);
                    }
                }
                self.note = Some(Toast::info(format!(
                    "continued {label} in {spec} on {host}"
                )));
                self.refetch();
            }
            Err(e) => {
                if let Some(h) = &mut self.harness {
                    h.failed();
                }
                self.note = Some(Toast::error(e));
            }
        }
    }

    /// Run what the move-host float asks for on `k`: move the live or archived
    /// personal task to the chosen host (or `auto`), keeping the float open on
    /// failure so the error stays readable and retryable.
    fn run_move_host_key(&mut self, k: KeyEvent, term: &mut DefaultTerminal) {
        let Some(move_host::Outcome::Move(target)) = self.move_host_key(k) else {
            return;
        };
        let Some((label, ended)) = self.move_host.as_ref().map(|m| (m.label.clone(), m.ended))
        else {
            return;
        };
        let Some(pick) = standalone::parse_pick(&self.pick()) else {
            return;
        };
        self.busy(term, format!("Moving {label} to {target}…"));
        match standalone::move_host(&pick, &target) {
            Ok((host, session, window)) => {
                self.move_host = None;
                if ended {
                    self.query.clear();
                    self.set_view(View::Inbox);
                }
                self.launched = Some(((session, window), Instant::now()));
                self.preview = None;
                if let Some(feed) = &self.feed {
                    feed.preview(None);
                }
                self.note = Some(Toast::info(format!("moved {label} to {host}")));
                self.refetch();
            }
            Err(e) => {
                if let Some(m) = &mut self.move_host {
                    m.failed();
                }
                self.note = Some(Toast::error(e));
            }
        }
    }

    /// ctrl-r: pin or unpin the selected row in the registry, then here.
    fn pin_selected(&mut self) {
        if !self.can_pin() {
            return;
        }
        let Some(pick) = standalone::parse_pick(&self.pick()) else {
            return;
        };
        self.note = Some(match standalone::pin(&pick) {
            Ok(msg) => {
                self.toggle_pin();
                Toast::info(msg)
            }
            Err(e) => Toast::error(e),
        });
        self.refetch();
    }

    /// Drive the focused question card in standalone mode: navigate locally,
    /// and submit answers or skip over `standalone::answer`. A failed submit
    /// keeps the card open so John's selections and write-in aren't lost.
    fn send_question(&mut self, k: KeyEvent, term: &mut DefaultTerminal) -> bool {
        let Some(resp) = self.question_key(k) else {
            return true;
        };
        let Some(pick) = standalone::parse_pick(&self.pick()) else {
            return true;
        };
        let label = self
            .question
            .as_ref()
            .map_or_else(|| self.selected_label(), |q| q.label.clone());
        let doing = match resp {
            switchyard_core::actions::QuestionResponse::Skip => {
                format!("Skipping question on {label}…")
            }
            switchyard_core::actions::QuestionResponse::Answers { .. } => {
                format!("Answering {label}…")
            }
        };
        self.busy(term, doing);
        self.note = Some(match standalone::answer(&pick, &resp) {
            Ok(msg) => {
                self.close_question(false);
                self.refetch();
                if let Some(feed) = &self.feed {
                    feed.preview(self.preview_want());
                }
                Toast::info(msg)
            }
            Err(e) => Toast::error(format!("{label}: {e}")),
        });
        true
    }

    /// The reply box's Enter: send the message; other keys (false) edit
    /// it. A failed send keeps the box, so the message isn't lost.
    fn send_reply(&mut self, k: KeyEvent) -> bool {
        self.send_reply_with(k, standalone::message)
    }

    fn send_reply_with(
        &mut self,
        k: KeyEvent,
        send: impl FnOnce(&standalone::Pick, &str) -> Result<String, String>,
    ) -> bool {
        let Some(r) = &self.reply else { return false };
        let newline = k
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
        if k.code != KeyCode::Enter || newline {
            return false;
        }
        // An empty box sends Claude's suggestion, if it shows one.
        let text = match r.prompt.text() {
            t if t.is_empty() => match self.reply_suggestion() {
                Some(s) => s,
                None => return true,
            },
            t => t,
        };
        let Some(pick) = standalone::parse_pick(&self.pick()) else {
            return true;
        };
        let label = r.label.clone();
        self.finish_send_reply(&label, send(&pick, &text));
        true
    }

    /// Settle a standalone reply send: close the box and clear any toast on
    /// success, or keep the box and show the error on failure.
    fn finish_send_reply(&mut self, label: &str, result: Result<String, String>) {
        self.note = match result {
            Ok(_) => {
                self.sent_reply();
                None
            }
            Err(e) => Some(Toast::error(format!("{label}: {e}"))),
        };
    }

    /// The snooze prompt's Enter: save the snooze; other keys (false) edit
    /// it.
    fn save_snooze(&mut self, k: KeyEvent) -> bool {
        let Some(z) = &self.snooze else { return false };
        // Unreadable text: Enter does nothing.
        let Ok(until) = z.until else {
            return matches!(k.code, KeyCode::Enter);
        };
        if !matches!(k.code, KeyCode::Enter) {
            return false;
        }
        let Some(pick) = standalone::parse_pick(&self.pick()) else {
            return true;
        };
        let label = z.label.clone();
        self.note = Some(match standalone::snooze(&pick, until) {
            Ok(msg) => {
                self.finish_snooze();
                let msg = if until > 0 {
                    format!("{msg} until {}", snooze::describe(until, self.now))
                } else {
                    msg
                };
                Toast::info(msg)
            }
            Err(e) => {
                self.snooze = None;
                Toast::error(format!("{label}: {e}"))
            }
        });
        self.refetch();
        true
    }

    /// The quick float's keys: typing searches and the arrows (or ctrl-n,
    /// ctrl-p) move; Enter jumps to the highlighted tab and Escape (or
    /// ctrl-c, ctrl-g) closes the float. Whether to quit.
    fn quick_key(&mut self, k: KeyEvent, term: &mut DefaultTerminal) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        match k.code {
            KeyCode::Esc => return true,
            KeyCode::Char('c' | 'g') if ctrl => return true,
            KeyCode::Enter if self.fed => self.report_pick(),
            KeyCode::Enter => {
                let Some(pick) = standalone::parse_pick(&self.pick()) else {
                    return false;
                };
                let label = self.selected_label();
                let r = if pick.action == "resume" {
                    self.busy(term, format!("Resuming {label}…"));
                    standalone::resume(&pick)
                } else {
                    standalone::go(&pick)
                };
                // A failure stays, so it can be read.
                match r {
                    Ok(()) => return true,
                    Err(e) => self.note = Some(Toast::error(e)),
                }
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                self.note = None;
                self.query.push(c);
                self.moved();
                self.refilter();
            }
            KeyCode::Char('p' | 'k' | 'n' | 'j' | 'u' | 'd' | 'w' | 'o') if ctrl => self.key(k),
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::Backspace
                if !shift =>
            {
                self.note = None;
                self.key(k);
            }
            _ => {}
        }
        false
    }

    /// A fed float's Enter: report the pick in the title for the config
    /// host to act on (see fed.rs), which answers with `quit` or `note`.
    fn report_pick(&mut self) {
        use std::io::Write;
        let pick = self.pick();
        if pick.is_empty() || self.fed_pick.is_some() {
            return;
        }
        let mut out = io::stdout();
        let _ = write!(out, "\x1b]2;{}:{pick}\x07", fed::PICK_TITLE).and_then(|()| out.flush());
        self.fed_pick = Some(Instant::now());
        self.note = Some(Toast::progress(format!(
            "Jumping to {}…",
            self.selected_label()
        )));
    }

    /// A fed float's pick the config host hasn't answered in time.
    fn check_fed_pick(&mut self) {
        if self.fed_pick.is_some_and(|t| t.elapsed() > FED_ANSWER) {
            self.fed_pick = None;
            protocol::clear_title();
            self.note = Some(Toast::error("The Mac didn't answer the jump"));
        }
    }

    /// The highlighted row's name for an outcome: the task, or the tab.
    fn selected_label(&self) -> String {
        match self.selected_item() {
            Some(Item::Tab(t)) if self.tabs[t].task.is_none() => self.tabs[t].name.clone(),
            Some(item) => self.task_of(item).map(Task::label).unwrap_or_default(),
            None => String::new(),
        }
    }

    /// Show `msg` in a progress toast while a slow action runs.
    fn busy(&mut self, term: &mut DefaultTerminal, msg: String) {
        self.note = Some(Toast::progress(msg));
        let _ = term.draw(|f| self.draw(f));
    }

    /// Run what a key in the Search view asks for: submit a background Atuin
    /// query, jump to a mapped task in Inbox/Archive, go directly to its tab
    /// or resume it, or copy its session info; false for keys passed through.
    fn run_search_key(&mut self, k: KeyEvent, term: &mut DefaultTerminal) -> bool {
        let page = usize::try_from(self.page()).unwrap_or(1);
        match self.search.key(k, &self.tasks, page) {
            search::Outcome::Pass => return false,
            search::Outcome::Stay => {}
            search::Outcome::RunSearch => {
                let stores = self.search_stores();
                self.search.start(stores);
            }
            search::Outcome::FocusTask(idx) => {
                self.focus_task_from_search(idx);
            }
            search::Outcome::GoOrResume(idx) => {
                self.go_or_resume_from_search(idx, term);
            }
            search::Outcome::Copy(text, note) => {
                self.copied = Some(text);
                self.note = Some(Toast::info(note));
            }
            search::Outcome::Refuse(why) => {
                self.note = Some(Toast::error(why));
            }
        }
        true
    }

    /// Switch from Search to the mapped task `idx` in Inbox (live) or Archive
    /// (ended), clearing filters that would hide it and highlighting its row.
    fn focus_task_from_search(&mut self, idx: usize) {
        let Some(task) = self.tasks.get(idx) else {
            return;
        };
        let key = (task.session_id.clone(), task.window_id.clone());
        let ended = task.ended.is_some();
        let work = task.work();
        let archived = task.archived();
        let spawned = task.is_spawned();
        let label = task.label();
        if !self.profile_passes(work) {
            self.profile = Profile::All;
        }
        self.query.clear();
        self.searching = false;
        if ended {
            self.project = None;
            if archived {
                self.kept = false;
            }
            if spawned {
                self.primary_only = false;
            }
            self.set_view(View::Archive);
            for ancestor in self.lineage_of(Item::Task(idx)) {
                if let Some(k) = self.key_of(ancestor) {
                    self.unfolded.insert(k);
                }
            }
        } else {
            self.set_view(View::Inbox);
        }
        self.follow = false;
        self.refilter_to(Some(key));
        self.note = Some(Toast::info(format!(
            "showing {label} in {}",
            if ended { "Archive" } else { "Inbox" }
        )));
    }

    /// Jump directly to a mapped open task's Rex tab, or resume a mapped ended
    /// task in a new tab (highlighting it in Inbox once it lists).
    fn go_or_resume_from_search(&mut self, idx: usize, term: &mut DefaultTerminal) {
        let Some(task) = self.tasks.get(idx) else {
            return;
        };
        let label = task.label();
        let ended = task.ended.is_some();
        let pick = standalone::Pick {
            action: if ended { "resume" } else { "task" }.into(),
            host: task.host.clone(),
            session: task.session_id.clone(),
            window: task.window_id.clone(),
        };
        if ended {
            self.busy(term, format!("Resuming {label}…"));
            self.note = Some(match standalone::resume_here(&pick) {
                Ok((host, session, window)) => {
                    self.query.clear();
                    self.set_view(View::Inbox);
                    self.launched = Some(((session, window), Instant::now()));
                    Toast::info(format!("resumed {label} on {host}"))
                }
                Err(e) => Toast::error(e),
            });
            self.refetch();
        } else {
            self.note = Some(match standalone::go(&pick) {
                Ok(()) => Toast::info(format!("showed {label}")),
                Err(e) => Toast::error(e),
            });
        }
    }
}

// ---------------------------------------------------------------- main

/// The project a folder is in: the repository a `.worktrees` worktree
/// belongs to, else the folder's own name (`~` for home).
pub(crate) fn folder_project(dir: &str) -> String {
    let dir = match dir.trim_end_matches('/') {
        "" => return dir.to_string(),
        d => d,
    };
    let dir = dir.split_once("/.worktrees/").map_or(dir, |(repo, _)| repo);
    dir.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(dir)
        .to_string()
}

fn run(term: &mut DefaultTerminal, app: &mut App) -> io::Result<()> {
    loop {
        if app.quit {
            return Ok(());
        }
        app.check_fed_pick();
        app.take_fetched();
        app.take_archived();
        app.take_work();
        app.search.poll();
        app.ask_preview();
        app.ask_usage();
        app.sync_commands();
        app.expire_note();
        app.expire_gone();
        let before = app.now;
        app.now = now();
        // A snooze ran out: back to its group.
        if app
            .tasks
            .iter()
            .any(|t| t.snoozed_until > before && t.snoozed_until <= app.now)
        {
            app.refilter();
        }
        term.draw(|f| app.draw(f))?;
        app.save_reply();
        let animate = app.archiving.is_some()
            || !app.launching.is_empty()
            || app.note.as_ref().is_some_and(Toast::is_progress)
            || (app.view == View::Work && app.work.loading())
            || app.search.loading()
            || matches!(app.load, Load::Waiting)
            || matches!(app.tasks_load, Tasks::Waiting | Tasks::Live)
            || app.tabs.iter().any(|t| t.state == State::Working);
        let wait = if animate {
            Duration::from_millis(90)
        } else {
            Duration::from_millis(250)
        };
        if !event::poll(wait)? {
            continue;
        }
        match event::read()? {
            Event::Key(k) if k.kind != KeyEventKind::Release && app.quick => {
                if app.quick_key(k, term) {
                    return Ok(());
                }
            }
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                let k = app.list_letter(k);
                if !app.standalone_key(k, term) {
                    app.key(k);
                    if std::mem::take(&mut app.edit_requested) {
                        app.edit_reply(term)?;
                    }
                }
                if let Some(text) = app.copied.take() {
                    use std::io::Write;
                    let mut out = io::stdout();
                    let _ = out
                        .write_all(scrollback::osc52(&text).as_bytes())
                        .and_then(|()| out.flush());
                }
            }
            // cmd+k's `current`, and John's own pastes, for the reply box,
            // transcript search bar, or a work item comment.
            Event::Paste(text)
                if app.fed && protocol::data(&text).is_some()
                    || app.reply.is_some()
                    || app
                        .question
                        .as_ref()
                        .is_some_and(question::QuestionCard::is_writing)
                    || (app.view == View::Search && app.search.typing)
                    || app
                        .items
                        .as_ref()
                        .is_some_and(|i| i.mode == items::Mode::Comment)
                    || protocol::data(&text)
                        .is_some_and(|(k, _)| k == "current" || k == "view" || k == "split") =>
            {
                app.paste(&text);
                if let Some((pick, dir, direction)) = app.pending_split.take()
                    && let Some(p) = standalone::parse_pick(&pick)
                {
                    let label = app.selected_label();
                    app.busy(term, format!("Splitting {label}…"));
                    let r = standalone::split(&p, direction, &dir);
                    if r.is_ok() {
                        app.clear_search();
                    }
                    app.note = Some(match r {
                        Ok(()) => Toast::info(format!("split {label}")),
                        Err(e) => Toast::error(e),
                    });
                    app.refetch();
                }
            }
            _ => {}
        }
    }
}

/// The picker from a terminal: it fetches its own tabs and tasks and acts on
/// Enter itself. `current` is the SESSION/WINDOW to highlight, if any.
///
/// # Errors
///
/// Returns an error if the terminal cannot be drawn to or read from.
pub fn standalone(view: View, current: Option<&str>) -> io::Result<()> {
    start(view, current, false, false)
}

/// The cmd+k quick jump float (see lua/switchyard/tab-picker.lua): Inbox's
/// list alone over the current tab, `current` highlighted. Enter shows the
/// highlighted tab and quits, closing the float; Escape just quits.
/// `fed_by` names the config host: on any other host, it feeds the float
/// and acts on its picks (see fed.rs).
///
/// # Errors
///
/// Returns an error if the terminal cannot be drawn to or read from.
pub fn quick(current: Option<&str>, fed_by: Option<&str>) -> io::Result<()> {
    let fed = fed_by.is_some_and(|h| h != switchyard_core::rex::local_label());
    start(View::Inbox, current, true, fed)
}

/// Feed a cmd+k quick jump float on another host from this, the config
/// host, and act on its picks, until it closes (see fed.rs).
///
/// # Errors
///
/// Fails when rex can't run or the float can't be found.
pub fn feed_float(session: &str, block: &str) -> io::Result<()> {
    fed::feed(session, block)
}

fn start(view: View, current: Option<&str>, quick: bool, fed: bool) -> io::Result<()> {
    standalone::detach_env();
    let mut app = App::new((String::new(), String::new()), view);
    app.quick = quick;
    app.fed = fed;
    let config = switchyard_core::config::read().unwrap_or_default();
    app.excluded_raw = config.inbox.exclude;
    app.harnesses_off = config.harnesses_off;
    app.excluded = resolve_folders(&app.excluded_raw);
    if let Some(c) = current {
        app.set_current(c);
    }
    if view == View::Work {
        app.work.open(None);
    }
    if !fed {
        app.start_feed();
    }
    picker(app)
}

/// Sanitized usage accounting as JSON: per-model totals across configured
/// hosts (what the Usage view renders), or with `local` this host's raw
/// samples (the remote collector protocol, deduplicated by the caller).
///
/// # Errors
///
/// Returns an error if the accounting cannot be serialized.
pub fn usage_json(local: bool) -> io::Result<()> {
    let mut collector = switchyard_core::usage::Collector::default();
    let json = if local {
        let settings = switchyard_core::config::read()
            .map(|c| c.usage)
            .unwrap_or_default();
        serde_json::to_string(&collector.local(
            &settings,
            &switchyard_core::rex::local_label(),
            now(),
        ))
    } else {
        serde_json::to_string(&collector.collect(|| server::snapshot(Fields::Lean)))
    };
    println!("{}", json.map_err(io::Error::other)?);
    Ok(())
}

fn picker(mut app: App) -> io::Result<()> {
    let mut term = ratatui::init();
    // Raw mode is on and nothing has read stdin yet: ask about graphics now,
    // for the reply box's rounded corners.
    if let Some(cell) = chrome::detect(Duration::from_millis(300)) {
        app.cell = Some(cell);
        app.corners =
            chrome::Corners::new(cell, &[app.p.overlay, app.p.surface], &mut io::stdout()).ok();
    }
    // No mouse capture, so the terminal's own selection and copy work. Kitty
    // key reporting makes the reply box's shift-Enter arrive as one
    // crossterm can decode, as in the new-session picker.
    let _ = execute!(
        io::stdout(),
        EnableBracketedPaste,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );
    let result = run(&mut term, &mut app);
    // Never leave an archive half done: wait for one still running.
    if let Some(rx) = app.archiving.take() {
        app.note = Some(Toast::progress("Finishing the archive…"));
        let _ = term.draw(|f| app.draw(f));
        let _ = rx.recv();
    }
    let _ = execute!(
        io::stdout(),
        PopKeyboardEnhancementFlags,
        DisableBracketedPaste
    );
    if let Some(corners) = &app.corners {
        let _ = corners.delete(&mut io::stdout());
    }
    ratatui::restore();
    // A message typed but never sent.
    app.close_reply();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn inbox() -> App {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.deliver(|app| {
            (app.sessions, app.tabs) = parse_rows(concat!(
                "S\t-\tlocal\ts\tdemo\n",
                "T\tbuild\tworking\tbuilding\n",
                "T\twait\tblocked\tapproval\n",
                "T\tfail\terror\tbroken\n",
                "T\tdone\tdone\tready\n",
                "T\tidle\t\tregistered\n",
            ));
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"idle", "status":"idle"},
                {"session_id":"s", "window_id":"old", "name":"older", "status":"blocked", "status_at":10},
                {"session_id":"s", "window_id":"new", "name":"newer", "status":"blocked", "status_at":20, "profile":"work"},
                {"session_id":"s", "window_id":"unknown"},
                {"session_id":"s", "window_id":"future", "status":"future"},
                {"session_id":"s", "window_id":"ended", "ended_at":30}
            ]).to_string()).unwrap();
            app.load = Load::Ready;
            app.tasks_load = Tasks::Ready;
        });
        app
    }

    #[test]
    fn ctrl_l_turns_the_preview_and_slash_searches() {
        let mut app = inbox();
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
        // Letters do nothing until `/` focuses the search box.
        app.key(plain(KeyCode::Char('h')));
        assert!(!app.searching && app.query.is_empty());
        app.key(plain(KeyCode::Char('/')));
        app.key(plain(KeyCode::Char('h')));
        app.key(plain(KeyCode::Char('l')));
        assert!(app.view == View::Inbox && app.searching && app.query == "hl");
        // cmd+1-4 pick the view; ctrl-h and ctrl-l no longer cycle it.
        app.key(ctrl('h'));
        assert!(app.view == View::Inbox && app.query == "hl");
        app.key(ctrl('l'));
        assert!(app.view == View::Inbox && app.lens == changes::Lens::Diff);
        app.key(ctrl('l'));
        assert_eq!(app.lens, changes::Lens::Commits);
        app.key(ctrl('l'));
        assert_eq!(app.lens, changes::Lens::Transcript);
        // Escape clears and leaves the search; letters stop typing.
        app.key(plain(KeyCode::Esc));
        app.key(plain(KeyCode::Char('h')));
        assert!(!app.searching && app.query.is_empty());
        // Unfocused, j and k move as ctrl-j and ctrl-k do, wrapping.
        let first = app.selected;
        app.key(plain(KeyCode::Char('k')));
        let wrapped = app.selected;
        app.key(ctrl('j'));
        assert_eq!(app.selected, first);
        app.key(ctrl('k'));
        assert_eq!(app.selected, wrapped);
        app.key(plain(KeyCode::Char('j')));
        assert!(app.selected == first && app.query.is_empty());
        // Searching, they type.
        app.key(plain(KeyCode::Char('/')));
        app.key(plain(KeyCode::Char('j')));
        assert_eq!(app.query, "j");
    }

    #[test]
    fn cmd_digits_paste_the_view_to_show() {
        let mut app = inbox();
        app.paste("rex-data:view\narchive");
        assert!(app.view == View::Archive);
        app.paste("rex-data:view\nusage");
        assert!(app.view == View::Usage);
        app.paste("rex-data:view\nbogus");
        assert!(app.view == View::Usage);
        app.paste("rex-data:view\ninbox");
        assert!(app.view == View::Inbox);
    }

    #[test]
    fn split_paste_queues_task_worktree_or_tab_dir() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        let omarchy = hex("omarchy");
        app.paste(&format!(
            "rex-data:rows\nS\t{omarchy}\tomarchy\ts1\tswitchyard\nT\tw-task\tworking\tclaude\t~/fallback\nT\tw-tab\tdone\tclaude\t~/dev/demo\n"
        ));
        app.paste(&format!(
            "rex-data:tasks\n{}",
            serde_json::json!([{
                "host": "omarchy", "session_id": "s1", "window_id": "w-task",
                "worktree": "/home/johna/switchyard/.worktrees/feat", "status": "working"
            }])
        ));
        app.select_key(Some(("s1".into(), "w-task".into())));
        app.paste("rex-data:split\ndown");
        let (pick, dir, direction) = app.pending_split.take().unwrap();
        let p = standalone::parse_pick(&pick).unwrap();
        assert_eq!(
            (p.host.as_str(), p.session.as_str(), p.window.as_str()),
            ("omarchy", "s1", "w-task")
        );
        assert_eq!(
            (dir.as_str(), direction),
            ("/home/johna/switchyard/.worktrees/feat", "below")
        );

        app.select_key(Some(("s1".into(), "w-tab".into())));
        app.paste("rex-data:split\nright");
        assert_eq!(
            app.pending_split.take().map(|(_, d, dir)| (d, dir)),
            Some(("~/dev/demo".into(), "right"))
        );

        app.quick = true;
        app.paste("rex-data:split\nright");
        assert!(app.pending_split.is_none());

        app.quick = false;
        app.selected = None;
        app.paste("rex-data:split\nright");
        assert!(app.pending_split.is_none());
    }

    #[test]
    fn cmd_k_without_a_tab_clears_the_search_and_keeps_the_row() {
        let mut app = inbox();
        app.key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        let picked = app.selected_key();
        assert!(picked.is_some());
        app.paste("rex-data:current\n");
        assert_eq!(app.query, "");
        assert_eq!(app.selected_key(), picked);
    }

    #[test]
    fn cmd_i_from_the_archive_shows_inbox_with_the_current_tab_highlighted() {
        let mut app = inbox();
        app.set_view(View::Archive);
        app.paste("rex-data:current\ns/wait");
        assert!(app.view == View::Inbox);
        assert_eq!(
            app.selected_key(),
            Some(("s".to_string(), "wait".to_string()))
        );
    }

    #[test]
    fn agents_group_by_status_by_urgency_and_age() {
        let app = inbox();
        assert_eq!(
            app.rows,
            vec![
                Item::Status("blocked"),
                Item::Task(1),
                Item::Task(2),
                Item::Tab(1),
                Item::Status("error"),
                Item::Tab(2),
                Item::Status("done"),
                Item::Tab(3),
                Item::Status("working"),
                Item::Tab(0),
                Item::Status("idle"),
                Item::Tab(4),
                Item::Status(""),
                Item::Task(3),
                Item::Task(4),
            ]
        );
        assert_eq!(app.selected_item(), Some(Item::Task(1)));
    }

    #[test]
    fn a_task_is_shown_by_its_session_title_and_found_by_its_name() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.deliver(|app| {
            (app.sessions, app.tabs) = parse_rows(concat!(
                "S\t-\tlocal\ts\tdemo\n",
                "T\ttitled\tidle\tcrash-fix\n",
                "T\tbare\tidle\tother\n",
            ));
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"titled", "project":"calc", "name":"fix/crash-fix",
                 "title":"Slack thread issue", "status":"idle"},
                {"session_id":"s", "window_id":"bare", "project":"calc", "name":"other", "status":"idle"}
            ]).to_string()).unwrap();
            app.load = Load::Ready;
            app.tasks_load = Tasks::Ready;
        });
        assert_eq!(app.flat(Item::Tab(0)).name, "Slack thread issue");
        assert_eq!(app.flat(Item::Tab(1)).name, "other");
        for query in ["slack", "crash-fix"] {
            app.query = query.into();
            app.refilter();
            assert_eq!(app.selected_item(), Some(Item::Tab(0)), "{query}");
        }
    }

    #[test]
    fn agents_with_a_timer_pending_are_snoozed_soonest_first() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.now = 1000;
        app.deliver(|app| {
            (app.sessions, app.tabs) = parse_rows(concat!(
                "S\t-\tlocal\ts\tdemo\n",
                "T\tlate\tidle\tlate\n",
                "T\tsoon\tdone\tsoon\n",
                "T\tawake\tworking\tawake\n",
                "T\tplain\tidle\tplain\n",
                "T\tjob\tidle\tjob\n",
            ));
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"job", "name":"job", "status":"scheduled"},
                {"session_id":"s", "window_id":"late", "name":"late", "status":"scheduled", "wake_at":1600},
                {"session_id":"s", "window_id":"soon", "name":"soon", "status":"scheduled", "wake_at":1120},
                // The tab has moved on since the server last looked.
                {"session_id":"s", "window_id":"awake", "name":"awake", "status":"scheduled", "wake_at":1100}
            ]).to_string()).unwrap();
            app.load = Load::Ready;
            app.tasks_load = Tasks::Ready;
        });
        assert_eq!(
            app.rows,
            vec![
                Item::Status("working"),
                Item::Tab(2),
                Item::Status("idle"),
                Item::Tab(3),
                Item::Status("snoozed"),
                Item::Tab(1),
                Item::Tab(0),
                Item::Tab(4),
            ]
        );
        assert_eq!(
            app.status_of(&app.flat(Item::Tab(4)), Item::Tab(4), 0).2,
            "bg job"
        );
        let soon = app.flat(Item::Tab(1));
        assert_eq!(app.status_of(&soon, Item::Tab(1), 0).2, "wakes in");
        let (right, _) = app.right_spans(&soon, Color::Reset, "wakes in", 120, None);
        assert!(right.last().unwrap().content.contains("wakes in  2m"));
        app.now = 2000;
        assert_eq!(
            app.status_of(&app.flat(Item::Tab(1)), Item::Tab(1), 0).2,
            "waking"
        );
    }

    fn spawned() -> App {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.now = 1000;
        app.deliver(|app| {
            (app.sessions, app.tabs) = parse_rows(concat!(
                "S\t-\tlocal\ts\tdemo\n",
                "T\tlead\tidle\tlead\n",
                "T\tkid\tblocked\tkid\n",
                "T\tgrand\tworking\tgrand\n",
                "T\tsib\tdone\tsib\n",
                "T\tnap\tworking\tnap\n",
                "T\tlost\terror\tlost\n",
            ));
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"kid", "name":"kid", "parent_window":"lead"},
                {"session_id":"s", "window_id":"grand", "name":"grand", "parent_window":"kid"},
                {"session_id":"s", "window_id":"sib", "name":"sib", "parent_window":"lead"},
                {"session_id":"s", "window_id":"nap", "name":"nap", "parent_window":"lead", "snoozed_until":5000},
                {"session_id":"s", "window_id":"lost", "name":"lost", "parent_window":"gone"}
            ]).to_string()).unwrap();
            app.load = Load::Ready;
            app.tasks_load = Tasks::Ready;
        });
        app
    }

    /// `spawned` with every spawner unfolded.
    fn spawned_open() -> App {
        let mut app = spawned();
        app.unfolded = (0..app.tabs.len())
            .filter_map(|t| app.key_of(Item::Tab(t)))
            .collect();
        app.refilter();
        app
    }

    #[test]
    fn spawned_agents_nest_under_their_spawner_most_urgent_first() {
        let app = spawned_open();
        // The kid (blocked) and sib (done) leave their groups for the
        // lead's; a spawner that's gone leaves `lost` where it was, and the
        // snoozed `nap` stays snoozed. The idle lead waits on its working
        // grandchild, so is working too.
        assert_eq!(
            app.rows,
            vec![
                Item::Status("error"),
                Item::Tab(5),
                Item::Status("working"),
                Item::Tab(0),
                Item::Tab(1),
                Item::Tab(2),
                Item::Tab(3),
                Item::Status("snoozed"),
                Item::Tab(4),
            ]
        );
        assert!(app.flat(Item::Tab(0)).waiting);
        assert_eq!(app.flat_own(Item::Tab(0)).state, "idle");
        assert_eq!(app.flat(Item::Tab(3)).state, "done");
        let branch = |t| app.tree.get(&Item::Tab(t)).map(Guide::branch);
        assert_eq!(branch(0), None);
        assert_eq!(branch(1).as_deref(), Some("├╴"));
        assert_eq!(branch(2).as_deref(), Some("│ ╰╴"));
        assert_eq!(branch(3).as_deref(), Some("╰╴"));
        assert_eq!(branch(4), None);
    }

    #[test]
    fn spawned_agents_fold_under_their_spawner_until_unfolded() {
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let mut app = spawned();
        // Folded by default: the lead stands for its three (1 blocked, 1 working, 1 done).
        assert_eq!(
            app.rows,
            vec![
                Item::Status("error"),
                Item::Tab(5),
                Item::Status("working"),
                Item::Tab(0),
                Item::Status("snoozed"),
                Item::Tab(4),
            ]
        );
        let lead = app.folds[&Item::Tab(0)];
        assert_eq!(
            (lead.rows, lead.open, lead.blocked, lead.working, lead.done),
            (3, false, 1, 1, 1)
        );
        assert_eq!(lead.badge(0), " ▸ ● 1  ⠋ 1  ✓ 1");
        // ctrl-j passes from the lead to the next group's row, wrapping.
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        app.key(ctrl('j'));
        assert_eq!(app.selected_item(), Some(Item::Tab(5)));
        // A folded row asked for highlights its spawner.
        app.select_key(app.key_of(Item::Tab(2)));
        assert_eq!(app.selected_item(), Some(Item::Tab(0)));
        // Right lists the children; the lead keeps its count and the kid keeps its own folded.
        app.key(plain(KeyCode::Right));
        assert_eq!(&app.rows[3..6], &[Item::Tab(0), Item::Tab(1), Item::Tab(3)]);
        assert_eq!(app.selected_item(), Some(Item::Tab(0)));
        assert_eq!(app.folds[&Item::Tab(0)].badge(0), " ▾3");
        assert_eq!(app.folds[&Item::Tab(1)].badge(0), " ▸ ⠋ 1");
        // Right again moves into them, and on the kid unfolds its own.
        app.key(plain(KeyCode::Right));
        assert_eq!(app.selected_item(), Some(Item::Tab(1)));
        app.key(plain(KeyCode::Right));
        assert_eq!(app.rows[5], Item::Tab(2));
        app.key(ctrl('j'));
        assert_eq!(app.selected_item(), Some(Item::Tab(2)));
        // Left folds a nested row's siblings away, onto their spawner.
        app.key(plain(KeyCode::Left));
        assert_eq!(app.selected_item(), Some(Item::Tab(1)));
        assert!(!app.rows.contains(&Item::Tab(2)));
        app.key(plain(KeyCode::Left));
        assert_eq!(app.selected_item(), Some(Item::Tab(0)));
        assert!(!app.rows.contains(&Item::Tab(1)));
        // A search lists every match, folded or not.
        app.query = "s".into();
        app.refilter();
        assert!(app.rows.contains(&Item::Tab(3)));
    }

    #[test]
    fn tree_sidebar_renders_surface_tint_active_branch_and_project_hierarchy() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.now = 1000;
        app.deliver(|app| {
            (app.sessions, app.tabs) = parse_rows(concat!(
                "S\t-\tlocal\ts\tdemo\n",
                "T\tlead\tworking\tlead\n",
                "T\tkid\tblocked\tkid\n",
                "T\tgrand\tworking\tgrand\n",
                "T\tsib\tdone\tsib\n",
                "T\tother\tworking\tother\n",
            ));
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"lead", "name":"lead", "project":"alpha", "status":"working", "status_msg":"leading"},
                {"session_id":"s", "window_id":"kid", "name":"kid", "project":"alpha", "status":"blocked", "status_msg":"waiting", "parent_window":"lead"},
                {"session_id":"s", "window_id":"grand", "name":"grand", "project":"alpha", "status":"working", "status_msg":"running", "parent_window":"kid"},
                {"session_id":"s", "window_id":"sib", "name":"sib", "project":"beta", "status":"done", "status_msg":"ready", "parent_window":"lead"},
                {"session_id":"s", "window_id":"other", "name":"other", "project":"gamma", "status":"working", "status_msg":"solo"}
            ]).to_string()).unwrap();
            app.load = Load::Ready;
            app.tasks_load = Tasks::Ready;
        });
        app.unfolded = (0..app.tabs.len())
            .filter_map(|t| app.key_of(Item::Tab(t)))
            .collect();
        app.refilter();
        // Highlight `sib` (last child of `lead`): active branch lights lead's drop,
        // kid's vertical trunk `├` (not its `╴` arm), grand's ancestor `│`, and sib's `╰╴`.
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(3));
        let mut terminal = Terminal::new(TestBackend::new(140, 22)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let row_text = |y: u16| -> String { (1..50).map(|x| buf[(x, y)].symbol()).collect() };
        let find_y = |needle: &str| -> u16 {
            (0..22u16)
                .find(|&y| row_text(y).contains(needle))
                .unwrap_or_else(|| {
                    panic!(
                        "missing {needle} in:\n{}",
                        (0..22).map(&row_text).collect::<Vec<_>>().join("\n")
                    )
                })
        };
        let find_x = |y: u16, needle: &str| -> u16 {
            let line = row_text(y);
            let byte = line
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle} in {line:?}"));
            1 + cells(line[..byte].chars().count())
        };
        let y_lead = find_y("lead ▾3");
        let y_kid = find_y("├╴● kid ▾1");
        let y_grand = find_y("│ ╰╴");
        let y_sib = find_y("╰╴✓ sib");
        let y_other = find_y("other");
        // Expanded subtree uses surface tint; selected row uses overlay; unrelated root uses base.
        assert_eq!(buf[(find_x(y_lead, "lead"), y_lead)].bg, app.p.surface);
        assert_eq!(buf[(find_x(y_kid, "kid"), y_kid)].bg, app.p.surface);
        assert_eq!(buf[(find_x(y_sib, "sib"), y_sib)].bg, app.p.overlay);
        assert_eq!(buf[(find_x(y_other, "other"), y_other)].bg, app.p.base);
        // Active-branch highlighting to `sib`.
        assert_eq!(buf[(find_x(y_lead + 1, "│"), y_lead + 1)].fg, app.p.iris);
        let x_kid_corner = find_x(y_kid, "├");
        assert_eq!(buf[(x_kid_corner, y_kid)].fg, app.p.iris);
        assert_eq!(buf[(x_kid_corner + 1, y_kid)].fg, app.p.hl_high);
        assert_eq!(buf[(find_x(y_grand, "│"), y_grand)].fg, app.p.iris);
        assert_eq!(buf[(find_x(y_grand, "╰"), y_grand)].fg, app.p.hl_high);
        let x_sib_corner = find_x(y_sib, "╰");
        assert_eq!(buf[(x_sib_corner, y_sib)].fg, app.p.iris);
        assert_eq!(buf[(x_sib_corner + 1, y_sib)].fg, app.p.iris);
        // Same-project child (`kid`, alpha) uses subtle; cross-project child (`sib`, beta) keeps iris.
        assert_eq!(
            buf[(find_x(y_kid + 1, "alpha"), y_kid + 1)].fg,
            app.p.subtle
        );
        assert_eq!(buf[(find_x(y_sib + 1, "beta"), y_sib + 1)].fg, app.p.iris);
        // Detail header shows the parent breadcrumb when `grand` is selected.
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        assert_eq!(app.detail_rows(80), 3);
        let mut detail = Terminal::new(TestBackend::new(80, 3)).unwrap();
        detail.draw(|f| app.draw_detail(f, f.area())).unwrap();
        let detail_text: String = detail
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(detail_text.contains("  ↳ lead › kid"), "{detail_text}");
    }

    #[test]
    fn fold_badge_falls_back_to_urgency_count_when_narrow_and_flat_budgets_width() {
        let p = Palette::load();
        let f = Fold::from_states(false, ["error", "blocked", "working", "done"]);
        assert_eq!(f.badge(0), " ▸ ✗ 1  ● 1  ⠋ 1  ✓ 1");
        // Wide enough: per-state colored spans matching badge() text.
        let full = f.spans(&p, p.base, 0, 24);
        assert_eq!(full.len(), 5);
        assert_eq!(
            full.iter().map(|s| s.content.as_ref()).collect::<String>(),
            f.badge(0)
        );
        assert_eq!(full[1].style.fg, Some(p.love));
        assert_eq!(full[2].style.fg, Some(p.gold));
        assert_eq!(full[3].style.fg, Some(p.foam));
        assert_eq!(full[4].style.fg, Some(p.pine));
        // Too narrow: compact urgency-tinted count (`love` for error).
        let compact = f.spans(&p, p.base, 0, 6);
        assert_eq!(compact.len(), 1);
        assert_eq!(compact[0].content, " ▸4");
        assert_eq!(compact[0].style.fg, Some(p.love));
        // Flat view budgets fold badge width so parent names aren't clipped early.
        let mut app = spawned();
        app.quick = true;
        let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(text.contains("lead ▸ ● 1"), "{text}");
    }

    #[test]
    fn spawned_agents_stay_in_their_groups_when_the_spawner_is_filtered_out() {
        let mut app = spawned();
        app.query = "kid".into();
        app.refilter();
        assert_eq!(app.rows, vec![Item::Status("blocked"), Item::Tab(1)]);
        assert!(app.tree.is_empty());
    }

    #[test]
    fn a_loop_of_spawners_nests_nothing() {
        let mut app = spawned_open();
        app.deliver(|app| {
            app.tasks.push(parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"lead", "name":"lead", "parent_window":"grand"}
            ]).to_string()).unwrap().remove(0));
        });
        assert_eq!(app.rows.iter().filter(|r| selectable(r)).count(), 6);
        let mut seen = HashSet::new();
        assert!(app.rows.iter().all(|r| !selectable(r) || seen.insert(*r)));
    }

    #[test]
    fn a_work_launch_is_highlighted_in_inbox_once_it_lists() {
        let mut app = inbox();
        let first = app.selected_key();
        app.launched = Some((("s".into(), "fresh".into()), Instant::now()));
        app.deliver(|_| {});
        // Not listed yet: the highlight stays and the launch waits.
        assert_eq!(app.selected_key(), first);
        assert!(app.launched.is_some());
        app.deliver(|app| {
            app.tasks.push(
                parse_tasks(
                    &serde_json::json!([
                        {"session_id":"s", "window_id":"fresh", "name":"fresh", "status":"working"}
                    ])
                    .to_string(),
                )
                .unwrap()
                .remove(0),
            );
        });
        assert_eq!(app.selected_key(), Some(("s".into(), "fresh".into())));
        assert!(app.launched.is_none());
        // Leaving Inbox gives it up.
        app.launched = Some((("s".into(), "later".into()), Instant::now()));
        app.set_view(View::Usage);
        app.deliver(|_| {});
        assert!(app.launched.is_none());
    }

    #[test]
    fn working_agents_keep_their_order_as_they_report() {
        let order = |a: u64, b: u64| {
            let mut app = App::new((String::new(), String::new()), View::Inbox);
            app.follow = false;
            app.deliver(|app| {
                app.tasks = parse_tasks(&serde_json::json!([
                    {"session_id":"s", "window_id":"a", "project":"p", "name":"zeta", "status":"working", "status_at":a},
                    {"session_id":"s", "window_id":"b", "project":"p", "name":"alpha", "status":"working", "status_at":b},
                ]).to_string()).unwrap();
                app.load = Load::Ready;
                app.tasks_load = Tasks::Ready;
            });
            app.rows
        };
        let expected = vec![Item::Status("working"), Item::Task(1), Item::Task(0)];
        assert_eq!(order(10, 20), expected);
        assert_eq!(order(20, 10), expected);
    }

    #[test]
    fn inbox_enter_clears_the_search_and_cmd_enter_jumps() {
        let mut app = inbox();
        app.query = "older".into();
        app.refilter();
        let found = app.selected_key();
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.inbox_enter(enter));
        assert_eq!(app.query, "");
        assert!(app.rows.len() > 2);
        assert_eq!(app.selected_key(), found);
        // cmd+Enter, and Enter on an armed interrupt, act as before.
        assert!(!app.inbox_enter(KeyEvent::new(KeyCode::Enter, KeyModifiers::SUPER)));
        app.armed = Armed::Interrupt;
        assert!(!app.inbox_enter(enter));
        app.armed = Armed::No;
        app.set_view(View::Archive);
        assert!(!app.inbox_enter(enter));
    }

    #[test]
    fn archive_jumps_with_gg_ctrl_g_and_shift_g() {
        let key = |app: &mut App, c, m| app.key(KeyEvent::new(KeyCode::Char(c), m));
        let mut app = App::new((String::new(), String::new()), View::Archive);
        app.follow = false;
        app.deliver(|app| {
            app.tasks = parse_tasks(
                &serde_json::json!([
                    {"session_id":"s", "window_id":"a", "name":"a", "host":"m4", "ended_at":50},
                    {"session_id":"s", "window_id":"b", "name":"b", "host":"m4", "ended_at":40},
                    {"session_id":"s", "window_id":"c", "name":"c", "host":"m4", "ended_at":30}
                ])
                .to_string(),
            )
            .unwrap();
            app.tasks_load = Tasks::Ready;
        });
        assert_eq!(app.rows.len(), 3);
        let (first, last) = (
            app.rows.iter().position(selectable),
            app.rows.iter().rposition(selectable),
        );
        key(&mut app, 'G', KeyModifiers::SHIFT);
        assert_eq!(app.selected, last);
        // One g waits for the second; another key in between drops it.
        key(&mut app, 'g', KeyModifiers::NONE);
        assert_eq!(app.selected, last);
        key(&mut app, 'k', KeyModifiers::NONE);
        let moved = app.selected;
        key(&mut app, 'g', KeyModifiers::NONE);
        assert_eq!(app.selected, moved);
        key(&mut app, 'g', KeyModifiers::NONE);
        assert_eq!(app.selected, first);
        app.edge(true);
        key(&mut app, 'g', KeyModifiers::CONTROL);
        assert_eq!(app.selected, first);
        // Searching, g types, and ctrl-g still jumps.
        app.searching = true;
        key(&mut app, 'g', KeyModifiers::NONE);
        key(&mut app, 'g', KeyModifiers::NONE);
        assert_eq!(app.query, "gg");
    }

    #[test]
    fn inbox_headings_follow_search_and_profile_filters() {
        let mut app = inbox();
        app.query = "older".into();
        app.refilter();
        assert_eq!(app.rows, vec![Item::Status("blocked"), Item::Task(1)]);
        assert_eq!(app.selected_item(), Some(Item::Task(1)));
        app.query.clear();
        app.profile = Profile::Work;
        app.refilter();
        assert_eq!(app.rows, vec![Item::Status("blocked"), Item::Task(2)]);
        app.query = "no-match".into();
        app.refilter();
        assert_eq!(app.rows, [] as [Item; 0]);
        assert!(app.selected.is_none());
    }

    #[test]
    fn inbox_navigation_skips_headings_and_jumps_status_groups() {
        let mut app = inbox();
        app.jump_group(true);
        assert_eq!(app.selected_item(), Some(Item::Tab(2)));
        app.step(-1);
        assert_eq!(app.selected_item(), Some(Item::Tab(1)));
        app.jump_group(false);
        assert_eq!(app.selected_item(), Some(Item::Task(1)));
        app.edge(true);
        assert_eq!(app.selected_item(), Some(Item::Task(4)));
        app.edge(false);
        assert_eq!(app.selected_item(), Some(Item::Task(1)));
        app.selected = Some(4);
        assert_eq!(app.pick(), "");
        assert!(app.selected_key().is_none());
        assert!(app.selected_task().is_none());
    }

    #[test]
    fn status_updates_keep_the_selected_task_and_armed_action() {
        let mut app = inbox();
        let selected = app.selected_key();
        app.armed = Armed::Archive;
        app.deliver(|app| app.tasks[1].state = "working".into());
        assert_eq!(app.selected_key(), selected);
        assert_eq!(app.selected_item(), Some(Item::Task(1)));
        assert!(app.armed == Armed::Archive);
        let at = app.selected.unwrap();
        assert_eq!(app.rows[at - 1], Item::Status("working"));
    }

    fn inbox_with_lifecycle() -> App {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.now = 1000;
        app.deliver(|app| {
            (app.sessions, app.tabs) = parse_rows(concat!(
                "S\t-\tlocal\ts\tdemo\n",
                "T\ta\tworking\tbusy\n",
                "T\tb\tblocked\tasks\n",
                "T\tc\tdone\tdone\n",
                "T\td\tidle\tdone\n",
            ));
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"a", "name":"pinned", "pinned":true},
                {"session_id":"s", "window_id":"b", "name":"later", "snoozed_until":5000},
                {"session_id":"s", "window_id":"c", "name":"woke", "snoozed_until":500},
                {"session_id":"s", "window_id":"d", "name":"both", "pinned":true, "snoozed_until":4000}
            ]).to_string()).unwrap();
            app.load = Load::Ready;
            app.tasks_load = Tasks::Ready;
        });
        app
    }

    #[test]
    fn pinned_tasks_lead_and_snoozed_ones_trail_the_list() {
        let mut app = inbox_with_lifecycle();
        assert_eq!(
            app.rows,
            vec![
                Item::Status("pinned"),
                Item::Tab(0),
                Item::Status("done"),
                Item::Tab(2),
                Item::Status("snoozed"),
                Item::Tab(3),
                Item::Tab(1),
            ]
        );
        // A snoozed blocked task isn't counted as waiting.
        let mut terminal = Terminal::new(TestBackend::new(100, 1)).unwrap();
        terminal.draw(|f| app.draw_search(f, f.area())).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            !text.contains("waiting") && text.contains("1 done"),
            "{text}"
        );
        let mut terminal = Terminal::new(TestBackend::new(100, 8)).unwrap();
        terminal.draw(|f| app.draw_list(f, f.area())).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            text.contains("Pinned") && text.contains("Snoozed") && text.contains("snoozed  1h"),
            "{text}"
        );
    }

    #[test]
    fn frame_names_the_views_and_footer_their_keys() {
        // The frame drawn `width` wide, and its top and bottom rows.
        let draw = |app: &mut App, width: u16| {
            let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
            terminal.draw(|f| app.draw(f)).unwrap();
            let buf = terminal.backend().buffer().clone();
            let row = |y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>();
            (row(0), row(11), buf)
        };
        let mut app = App::new((String::new(), String::new()), View::Archive);
        let (top, footer, buf) = draw(&mut app, 100);
        assert!(
            top.starts_with("╭─ Inbox · Work · Usage · Archive · Search "),
            "{top}"
        );
        assert!(footer.contains("⌘1-5 views"), "{footer}");
        // The current view lit, the others not.
        let fg = |name: &str| {
            let x = top[..top.find(name).unwrap()].chars().count();
            buf[(u16::try_from(x).unwrap(), 0)].fg
        };
        assert_eq!(fg("Archive"), app.p.iris);
        assert_eq!(fg("Inbox"), app.p.muted);
        // Too narrow for every name: the current one alone.
        let (top, ..) = draw(&mut app, 24);
        assert!(
            top.starts_with("╭─ Archive ") && !top.contains("Inbox"),
            "{top}"
        );
        // The quick float has one list and no views to move between.
        app.view = View::Inbox;
        app.quick = true;
        let (top, footer, _) = draw(&mut app, 100);
        assert!(!top.contains("Inbox") && !footer.contains("views"), "{top}");
    }

    #[test]
    fn searching_a_session_finds_its_rows_in_every_group() {
        let mut app = inbox_with_lifecycle();
        app.query = "demo".into();
        app.refilter();
        for tab in 0..4 {
            assert!(app.rows.contains(&Item::Tab(tab)), "missing tab {tab}");
        }
    }

    #[test]
    fn all_leaves_out_the_pickers_own_tab() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.deliver(|app| {
            (app.sessions, app.tabs) = parse_rows(concat!(
                "S\t-\tlocal\ta\tagents\n",
                "T\tpicker\t\tswitchyard\t~\n",
                "T\tshell\t\tshell\t~\n",
                "T\tagent\tworking\tswitchyard\t~\n",
                "S\t6d696c6c6572\tmiller\tb\tagents\n",
                "T\tremote\t\tswitchyard\t~\n",
            ));
            app.load = Load::Ready;
            app.tasks_load = Tasks::Ready;
        });
        // Inbox leaves out plain tabs: the config host's switchyard tab, and
        // the other plain tabs too. The agent stays.
        assert_eq!(app.rows, vec![Item::Status("working"), Item::Tab(2)]);
        // The quick float (cmd+k) keeps the plain tabs, the picker's own
        // tab still out.
        app.quick = true;
        app.refilter();
        assert_eq!(
            app.rows,
            vec![
                Item::Status("working"),
                Item::Tab(2),
                Item::Status("tabs"),
                Item::Tab(1),
                Item::Tab(3),
            ]
        );
    }

    #[test]
    fn every_session_shares_the_status_sections_and_plain_tabs_stay_out() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.deliver(|app| {
            (app.sessions, app.tabs) = parse_rows(concat!(
                "S\t-\tlocal\ta\tquiet\n",
                "T\tshell\t\tshell\t~\n",
                "T\tbusy\tworking\tbuilding\t~\n",
                "S\t-\tlocal\tb\tbusy\n",
                "T\tnotes\t\tnotes\t~\n",
                "T\tasks\tblocked\tapproval\t~\n",
                "S\t-\tlocal\tc\tplain\n",
                "T\tsh\t\tsh\t~\n",
            ));
            app.tasks = parse_tasks(
                &serde_json::json!([
                    {"session_id":"gone", "window_id":"w", "name":"stray", "status":"done"}
                ])
                .to_string(),
            )
            .unwrap();
            app.load = Load::Ready;
            app.tasks_load = Tasks::Ready;
        });
        // Agents from every session share the status sections, and the open
        // task with no listed session among them. The plain tabs are left
        // out of Inbox.
        assert_eq!(
            app.rows,
            vec![
                Item::Status("blocked"),
                Item::Tab(3),
                Item::Status("done"),
                Item::Task(0),
                Item::Status("working"),
                Item::Tab(1),
            ]
        );
        let mut terminal = Terminal::new(TestBackend::new(100, 10)).unwrap();
        terminal.draw(|f| app.draw_list(f, f.area())).unwrap();
        let line = |y: u16| -> String {
            let buf = terminal.backend().buffer();
            (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
        };
        for label in ["Waiting", "Done", "Working", "approval", "stray"] {
            assert!((0..10).any(|y| line(y).contains(label)), "{label}");
        }
        assert!(
            (0..10).all(|y| !line(y).contains("Tabs")),
            "plain tabs in Inbox"
        );
        // Each row names its session: no session headings or tree guides.
        assert!(
            line(1).contains("busy") && line(5).contains("quiet"),
            "{}",
            line(5)
        );
        assert!((0..10).all(|y| !line(y).contains('├') && !line(y).contains('╰')));
    }

    #[test]
    fn ctrl_r_pins_and_unpins_and_holds_over_stale_data() {
        let mut app = inbox_with_lifecycle();
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        // ctrl-r saves the pin in the registry (standalone_key), then shows it.
        assert!(app.can_pin());
        app.toggle_pin();
        assert!(app.tasks[2].pinned);
        assert_eq!(app.selected_item(), Some(Item::Tab(2)));
        // Done ranks above working, pinned or not.
        assert_eq!(
            &app.rows[..3],
            &[Item::Status("pinned"), Item::Tab(2), Item::Tab(0)]
        );
        // Data read before the pin was saved doesn't undo it ...
        app.deliver(|app| app.tasks[2].pinned = false);
        assert!(app.tasks[2].pinned);
        // ... and once it agrees, it is the data's again.
        app.deliver(|app| app.tasks[2].pinned = true);
        assert!(app.pending.is_empty());
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        app.toggle_pin();
        assert!(!app.tasks[2].pinned);
        // Not in the archive.
        app.set_view(View::Archive);
        assert!(!app.can_pin());
    }

    #[test]
    fn ctrl_z_snoozes_until_a_typed_time_and_wakes() {
        let mut app = inbox_with_lifecycle();
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        let target = app.pick().split_once(':').unwrap().1.to_string();
        app.key(ctrl('z'));
        assert!(app.snooze.as_ref().is_some_and(|z| z.until.is_err()));
        for c in "2x".chars() {
            app.key(plain(KeyCode::Char(c)));
        }
        assert!(app.snooze.as_ref().is_some_and(|z| z.until.is_err()));
        // Enter on unreadable text does nothing; the search is untouched.
        app.key(plain(KeyCode::Enter));
        assert!(app.snooze.is_some() && app.query.is_empty());
        app.key(plain(KeyCode::Backspace));
        app.key(plain(KeyCode::Char('h')));
        assert_eq!(app.snooze.as_ref().unwrap().until, Ok(1000 + 7200));
        assert_eq!(app.pick().split_once(':').unwrap().1, target);
        let mut terminal = Terminal::new(TestBackend::new(100, 16)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            text.contains("Snooze /woke") && text.contains("until 2h"),
            "{text}"
        );
        app.key(plain(KeyCode::Enter));
        assert!(app.snooze.is_none());
        assert_eq!(app.tasks[2].snoozed_until, 8200);
        assert_eq!(app.rows.last(), Some(&Item::Tab(2)));
        // The highlight moved on to the row that followed.
        assert_eq!(app.selected_item(), Some(Item::Tab(3)));
        // On a snoozed task, an empty prompt wakes it.
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        app.key(ctrl('z'));
        assert_eq!(app.snooze.as_ref().unwrap().until, Ok(0));
        app.key(plain(KeyCode::Enter));
        assert_eq!(app.tasks[2].snoozed_until, 0);
        assert_eq!(app.selected_item(), Some(Item::Tab(2)));
        // Escape closes the prompt; the archive doesn't snooze.
        app.key(ctrl('z'));
        app.key(plain(KeyCode::Esc));
        assert!(app.snooze.is_none());
        app.set_view(View::Archive);
        app.key(ctrl('z'));
        assert!(app.snooze.is_none());
    }

    #[test]
    fn ctrl_j_and_k_pass_over_snoozed_rows() {
        let mut app = inbox_with_lifecycle();
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        app.deliver(|app| app.tasks[2].snoozed_until = 8200);
        assert_eq!(app.rows.last(), Some(&Item::Tab(2)));
        let snoozed = app
            .rows
            .iter()
            .position(|r| *r == Item::Status("snoozed"))
            .unwrap();
        let first = app.rows.iter().position(selectable).unwrap();
        let last = app.rows[..snoozed].iter().rposition(selectable).unwrap();
        // ctrl-j wraps from the last awake row to the first ...
        app.selected = Some(last);
        app.key(ctrl('j'));
        assert_eq!(app.selected, Some(first));
        // ... and ctrl-k back, over the snoozed one.
        app.key(ctrl('k'));
        assert_eq!(app.selected, Some(last));
        // From a snoozed row, they move onto awake ones.
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        app.key(ctrl('j'));
        assert_eq!(app.selected, Some(first));
    }

    #[test]
    fn ctrl_y_copies_the_highlighted_agents_log_path() {
        let mut app = inbox_with_lifecycle();
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(3));
        // Before its transcript loads, there's nothing to copy.
        app.key(ctrl('y'));
        assert!(app.copied.is_none());
        let want = app.preview_want().unwrap();
        let body = |target: &str| {
            format!(
                "{target}/{}/{}\n{{\"entries\":[],\"log\":\"/l/x.jsonl\",\
                 \"agent\":{{\"host\":\"box\",\"profile\":\"p\",\"harness\":\"claude\",\"dir\":\"/d\"}}}}",
                want.session, want.window
            )
        };
        app.preview = preview::parse(&body(&want.target));
        app.key(ctrl('y'));
        assert_eq!(
            app.copied.as_deref(),
            Some("host: box\nsession: x\nlog: /l/x.jsonl")
        );
        assert_eq!(
            app.note.as_ref().map(|n| (n.text.as_str(), n.is_error())),
            Some(("copied box · x and log path", false))
        );
        // Pi's logs carry a timestamp before the ID.
        assert_eq!(log_session_id("/p/2026-11-20T09-00_abc-1.jsonl"), "abc-1");
    }

    #[test]
    fn tab_leaves_a_box_holding_only_the_suggestion_it_took() {
        let mut app = inbox_with_lifecycle();
        let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
        // Tab 3 is idle, so the box shows its suggestion.
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(3));
        app.preview = preview::parse("local/s/d\n{\"entries\":[],\"suggestion\":\"run it\"}");
        app.key(plain(KeyCode::Tab));
        app.key(plain(KeyCode::Tab));
        assert_eq!(app.reply.as_ref().unwrap().prompt.text(), "run it");
        // Tab leaves the box while it holds the suggestion unedited.
        app.key(plain(KeyCode::Tab));
        assert!(app.reply.is_none());
        // Once edited, it keeps the message.
        app.key(plain(KeyCode::Tab));
        app.key(plain(KeyCode::Tab));
        app.key(plain(KeyCode::Char('!')));
        app.key(plain(KeyCode::Tab));
        assert_eq!(app.reply.as_ref().unwrap().prompt.text(), "run it!");
    }

    #[test]
    fn tab_messages_the_highlighted_agent() {
        let mut app = inbox_with_lifecycle();
        let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        let target = app.pick().split_once(':').unwrap().1.to_string();
        app.key(plain(KeyCode::Tab));
        assert!(
            app.reply
                .as_ref()
                .is_some_and(|r| r.prompt.text().is_empty())
        );
        for c in "run the tests".chars() {
            app.key(plain(KeyCode::Char(c)));
        }
        // alt-Enter and pastes add lines; data pastes still deliver.
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
        app.paste("then\r\nreport");
        app.paste("rex-data:usage-error\nx");
        let r = app.reply.as_ref().unwrap();
        assert_eq!(r.prompt.text(), "run the tests\nthen\nreport");
        // The message goes to the highlighted agent's tab.
        assert_eq!(app.pick().split_once(':').unwrap().1, target);
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            text.contains("to /woke") && text.contains("report") && text.contains("F1 keys"),
            "{text}"
        );
        assert!(
            help_text(&app).starts_with(
                "Reply box\n⏎ send (empty: Claude's suggestion)\n⇥ → take Claude's suggestion\n⌥⏎ ⇧⏎ new line"
            ),
            "{}",
            help_text(&app)
        );
        // Enter, typed back by the config once the message is sent, closes
        // the box without a toast.
        app.key(plain(KeyCode::Enter));
        assert!(app.reply.is_none());
        assert!(app.note.is_none());
        // Standalone send shows no progress or success toast, keeps the reply
        // box with an error toast on failure, and clears that error on retry.
        app.key(plain(KeyCode::Tab));
        app.key(KeyEvent::from(KeyCode::Char('y')));
        assert!(app.send_reply_with(plain(KeyCode::Enter), |_, text| {
            assert_eq!(text, "y");
            Err("disconnected".into())
        }));
        assert_eq!(app.reply.as_ref().unwrap().prompt.text(), "y");
        assert_eq!(
            app.note.as_ref().map(|n| (n.text.as_str(), n.is_error())),
            Some(("/woke: disconnected", true))
        );
        assert!(app.send_reply_with(plain(KeyCode::Enter), |_, text| {
            assert_eq!(text, "y");
            Ok("sent to /woke".into())
        }));
        assert!(app.reply.is_none());
        assert!(app.note.is_none());
        // Tab leaves an empty box, but not one with a message.
        app.key(plain(KeyCode::Tab));
        app.key(KeyEvent::from(KeyCode::Char('x')));
        app.key(plain(KeyCode::Tab));
        assert!(app.reply.is_some());
        app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        app.key(plain(KeyCode::Tab));
        assert!(app.reply.is_none());
        // Escape cancels, keeping the highlight; an agent waiting on a
        // prompt is refused.
        app.key(plain(KeyCode::Tab));
        app.key(plain(KeyCode::Esc));
        assert!(app.reply.is_none() && app.selected_item() == Some(Item::Tab(2)));
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(1));
        app.key(plain(KeyCode::Tab));
        assert!(app.reply.is_none());
        assert!(
            app.note
                .as_ref()
                .is_some_and(|n| n.is_error() && n.text.contains("waiting on a prompt"))
        );
    }

    #[test]
    fn question_card_answers_blocked_agy_prompt_and_keeps_draft() {
        let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let mut app = inbox_with_lifecycle();
        // Tab(1) is blocked ("waiting on a prompt").
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(1));
        let pane = app.preview_want().unwrap();
        let body = format!(
            "{}preview\n{}\n{}",
            protocol::DATA,
            pane.header(),
            serde_json::json!({
                "harness": "agy",
                "entries": [{"kind": "ask", "text": "Which layout?"}],
                "question": [
                    {
                        "question": "Which layout?",
                        "options": ["(Recommended) Inline", "Separate"],
                        "multi_select": false
                    },
                    {
                        "question": "Extras?",
                        "options": ["Badge", "Tooltip"],
                        "multi_select": true
                    }
                ]
            })
        );
        app.paste(&body);
        assert!(app.pending_question().is_some());

        let screen = |app: &mut App| {
            let mut terminal = Terminal::new(TestBackend::new(110, 34)).unwrap();
            terminal.draw(|f| app.draw(f)).unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
        };

        // Unfocused card advertises answering the question instead of refusing.
        let unfocused = screen(&mut app);
        assert!(unfocused.contains("Tab to answer"), "{unfocused}");
        assert!(unfocused.contains("2 questions"), "{unfocused}");

        // Tab focuses the interactive question card (not the reply box).
        app.key(plain(KeyCode::Tab));
        assert!(app.question.is_some());
        assert!(app.reply.is_none());
        let focused = screen(&mut app);
        assert!(focused.contains("Question 1/2"), "{focused}");
        assert!(focused.contains("(Recommended) Inline"), "{focused}");
        assert!(focused.contains("Write-in…"), "{focused}");

        // Pick option 1 -> advances to step 2; Escape leaves and preserves draft.
        app.key(plain(KeyCode::Char('1')));
        assert_eq!(app.question.as_ref().unwrap().progress(), (2, 2));
        app.key(plain(KeyCode::Esc));
        assert!(app.question.is_none());

        // Re-opening restores step 2.
        app.key(plain(KeyCode::Tab));
        assert_eq!(app.question.as_ref().unwrap().progress(), (2, 2));

        // Toggle option 1 and submit -> closes card, drops draft, shows toast.
        app.key(plain(KeyCode::Char('1')));
        app.key(plain(KeyCode::Enter));
        assert!(app.question.is_none());
        assert!(app.question_drafts.is_empty());
        assert!(
            app.note
                .as_ref()
                .is_some_and(|n| !n.is_error() && n.text.starts_with("answered "))
        );

        // If the agent stops being blocked while the card is open, deliver() closes it.
        app.key(plain(KeyCode::Tab));
        assert!(app.question.is_some());
        app.deliver(|a| {
            a.tabs[1].state = State::Working;
        });
        assert!(app.question.is_none());
    }

    #[test]
    fn the_reply_box_stays_under_the_preview_expanded_or_not() {
        let mut app = inbox_with_lifecycle();
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        let screen = |app: &mut App| {
            let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
            terminal.draw(|f| app.draw(f)).unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
        };
        let text = screen(&mut app);
        assert!(
            text.contains("Tab to type a message") && text.contains("to /woke"),
            "{text}"
        );
        app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(app.expanded);
        let text = screen(&mut app);
        assert!(text.contains("Tab to type a message"), "{text}");
        // ctrl-y no longer opens it.
        app.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
        assert!(app.reply.is_none());
        // With nothing highlighted, it gives way, expanded or not.
        app.selected = None;
        for _ in 0..2 {
            let text = screen(&mut app);
            assert!(
                text.contains("Highlight an agent") && !text.contains("message it"),
                "{text}"
            );
            app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        }
    }

    #[test]
    fn ctrl_s_toggles_the_sidebar_in_scrollback() {
        let mut app = inbox_with_lifecycle();
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        app.scrollback = Some(scrollback::Scrollback::new(
            app.preview_want().unwrap(),
            10,
            5,
        ));
        let ctrl_s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        app.key(ctrl_s);
        assert!(app.expanded && app.scrollback.is_some());
        app.key(ctrl_s);
        assert!(!app.expanded && app.scrollback.is_some());
        // So does a search being typed, which keeps its query.
        app.scrollback.as_mut().unwrap().typing = Some(scrollback::Typing {
            forward: true,
            query: "x".into(),
        });
        app.key(ctrl_s);
        let sb = app.scrollback.as_ref().unwrap();
        assert!(app.expanded && sb.typing.as_ref().is_some_and(|t| t.query == "x"));
    }

    #[test]
    fn ctrl_j_and_k_in_scrollback_change_inbox_selection() {
        let mut app = inbox_with_lifecycle();
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let plain = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);

        // Load a preview on Tab(0) so plain j/k in scrollback can also be verified.
        let entries: Vec<_> = (0..20)
            .map(|i| serde_json::json!({"kind": "assistant", "text": format!("line {i}")}))
            .collect();
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        app.paste(&format!(
            "rex-data:preview\n-/s/a\n{}",
            serde_json::json!({"entries": entries})
        ));
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();

        // Enter scrollback; plain k moves the scrollback cursor without leaving.
        app.key(ctrl('v'));
        assert!(app.scrollback.is_some());
        let cursor_before = app.scrollback.as_ref().unwrap().cursor;
        app.key(plain('k'));
        assert!(app.scrollback.is_some());
        assert_eq!(app.selected_item(), Some(Item::Tab(0)));
        assert!(app.scrollback.as_ref().unwrap().cursor < cursor_before);

        // ctrl-j leaves scrollback and moves to the next awake Inbox item.
        app.key(ctrl('j'));
        assert!(app.scrollback.is_none());
        assert_eq!(app.selected_item(), Some(Item::Tab(2)));

        // ctrl-k in scrollback leaves scrollback and moves to the previous awake item.
        app.scrollback = Some(scrollback::Scrollback::new(
            app.preview_want().unwrap(),
            10,
            5,
        ));
        app.key(ctrl('k'));
        assert!(app.scrollback.is_none());
        assert_eq!(app.selected_item(), Some(Item::Tab(0)));

        // ctrl-k wraps past the top (skipping snoozed) even while typing a search.
        let mut sb = scrollback::Scrollback::new(app.preview_want().unwrap(), 10, 5);
        sb.typing = Some(scrollback::Typing {
            forward: true,
            query: "foo".into(),
        });
        app.scrollback = Some(sb);
        app.key(ctrl('k'));
        assert!(app.scrollback.is_none());
        assert_eq!(app.selected_item(), Some(Item::Tab(2)));

        // Entered from the reply box (via ctrl-v), ctrl-j leaves both and keeps the draft.
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        app.open_reply();
        app.key(plain('h'));
        app.key(plain('i'));
        app.key(ctrl('v'));
        assert!(app.scrollback.is_some() && app.reply.is_some());
        app.key(ctrl('j'));
        assert!(app.scrollback.is_none() && app.reply.is_none());
        assert_eq!(app.selected_item(), Some(Item::Tab(2)));
        assert_eq!(
            app.drafts
                .get(&("s".into(), "a".into()))
                .map(String::as_str),
            Some("hi")
        );

        // Entered from a question card (via ctrl-v), ctrl-j leaves both and keeps the draft.
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        let qkey = ("s".to_string(), "a".to_string());
        app.question = Some(question::QuestionCard::new(
            qkey.clone(),
            "pinned".into(),
            vec![switchyard_core::transcript::PromptQuestion {
                question: "Pick?".into(),
                options: vec!["A".into(), "B".into()],
                multi_select: false,
            }],
        ));
        app.scrollback = Some(scrollback::Scrollback::new(
            app.preview_want().unwrap(),
            10,
            5,
        ));
        app.key(ctrl('j'));
        assert!(app.scrollback.is_none() && app.question.is_none());
        assert!(app.question_drafts.contains_key(&qkey));
        assert_eq!(app.selected_item(), Some(Item::Tab(2)));
    }

    #[test]
    fn leaving_the_reply_box_keeps_its_message_as_a_draft() {
        let mut app = inbox_with_lifecycle();
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let text = |app: &App| app.reply.as_ref().map(|r| r.prompt.text());
        app.open_reply();
        app.key(key(KeyCode::Char('h')));
        app.key(key(KeyCode::Char('i')));
        // Escape leaves the box; Tab comes back to the message.
        app.key(key(KeyCode::Esc));
        assert!(app.reply.is_none());
        app.open_reply();
        assert_eq!(text(&app).as_deref(), Some("hi"));
        // As does ctrl-u for scrollback; the box shows it meanwhile.
        app.key(ctrl('u'));
        assert!(app.reply.is_none());
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            screen.contains("hi") && !screen.contains("Tab to type"),
            "{screen}"
        );
        app.open_reply();
        assert_eq!(text(&app).as_deref(), Some("hi"));
        // ctrl-c clears it for good.
        app.key(ctrl('c'));
        app.key(key(KeyCode::Esc));
        app.open_reply();
        assert_eq!(text(&app).as_deref(), Some(""));
        // Sending drops the draft.
        app.reply.as_mut().unwrap().prompt.set_text("sent");
        app.sent_reply();
        assert!(app.drafts.is_empty());
    }

    #[test]
    fn ctrl_s_toggles_the_sidebar_from_the_reply_box() {
        let mut app = inbox_with_lifecycle();
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        app.open_reply();
        let ctrl_s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        app.key(ctrl_s);
        assert!(app.expanded && app.reply.is_some());
        app.key(ctrl_s);
        assert!(!app.expanded && app.reply.is_some());
        // ctrl-e is the box's again: the end of the line.
        let r = app.reply.as_mut().unwrap();
        r.prompt.set_text("ab");
        app.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
        app.key(KeyEvent::from(KeyCode::Char('c')));
        assert!(!app.expanded);
        assert_eq!(&*app.reply.as_ref().unwrap().prompt.text(), "abc");
    }

    #[test]
    fn a_narrow_search_cuts_its_placeholder_before_the_counts() {
        let mut app = inbox_with_lifecycle();
        let mut terminal = Terminal::new(TestBackend::new(44, 20)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let row = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .find(|r| r.contains("Search"))
            .unwrap();
        assert!(row.contains("Search… 1 done  1 working  4 tabs"), "{row}");
    }

    #[test]
    fn failed_hosts_keep_the_other_rows_and_show_in_the_header() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        let chips = |app: &App| {
            app.header_chips()
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        app.paste(
            "rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tw\t\tshell\t~\nE\tmiller\tmiller: timed out\n",
        );
        assert!(matches!(app.load, Load::Ready));
        assert_eq!(
            (app.tabs.len(), app.failed.as_slice()),
            (1, ["miller".to_string()].as_slice())
        );
        assert!(chips(&app).contains("miller failed"));
        app.paste("rex-data:rows\nE\tmiller\tx\nE\tdrummer\tnot listed yet\n");
        assert!(chips(&app).contains("2 hosts failed"));
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\n");
        assert!(app.failed.is_empty() && !chips(&app).contains("failed"));
    }

    #[test]
    fn task_rows_show_work_item_badges_and_open_hint() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.deliver(|app| {
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"a", "name":"linked", "status":"done", "links":[
                    {"kind":"issue","system":"github","ref":"o/r#42","url":"i"},
                    {"kind":"pr","system":"github","ref":"o/r#57","url":"p","state":"merged","checks":"pass"}]},
                {"session_id":"s", "window_id":"b", "name":"local", "status":"working", "branch_merged":"merged"}
            ]).to_string()).unwrap();
            app.tasks_load = Tasks::Ready;
        });
        assert_eq!(app.tasks[0].links[0].kind, "pr");
        let mut terminal = Terminal::new(TestBackend::new(120, 6)).unwrap();
        terminal.draw(|f| app.draw_list(f, f.area())).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(text.contains("PR #57 ✓ merged · issue #42"), "{text}");
        assert!(text.contains("merged"));
        let mut terminal = Terminal::new(TestBackend::new(160, 3)).unwrap();
        terminal.draw(|f| app.draw_footer(f, f.area())).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(text.contains("? keys"), "{text}");
        assert!(help_text(&app).contains("⌃B work items"));
    }

    #[test]
    fn picks_carry_no_link_count_and_the_header_shows_titled_items() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.deliver(|app| {
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"a", "name":"many", "status":"done", "links":[
                    {"kind":"issue","system":"github","ref":"o/r#42","url":"https://i"},
                    {"kind":"card","system":"fizzy","ref":"1041","url":"https://c","title":"Work item titles"},
                    {"kind":"pr","system":"github","ref":"o/r#57","url":"https://p"}]}
            ]).to_string()).unwrap();
            app.tasks_load = Tasks::Ready;
        });
        app.selected = app.rows.iter().position(|&i| i == Item::Task(0));
        assert_eq!(app.pick(), format!("task:{}/s/a", hex("")));
        assert_eq!(standalone::parse_pick(&app.pick()).unwrap().window, "a");
        // The header shows the titled work item under the name line.
        assert_eq!(app.detail_rows(80), 2);
        let mut terminal = Terminal::new(TestBackend::new(80, 2)).unwrap();
        terminal.draw(|f| app.draw_detail(f, f.area())).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(text.contains("  card 1041  Work item titles"), "{text}");
    }

    #[test]
    fn ctrl_b_opens_work_items_even_for_one_link_and_asks_before_closing() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.deliver(|app| {
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"a", "name":"one", "status":"idle", "links":[
                    {"kind":"card","system":"fizzy","ref":"1042","url":"https://app.fizzy.do/6284043/cards/1042"}]},
                {"session_id":"s", "window_id":"b", "name":"none", "status":"idle"}
            ]).to_string()).unwrap();
            app.tasks_load = Tasks::Ready;
        });
        let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let ctrl_b = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
        let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        app.selected = app.rows.iter().position(|&i| i == Item::Task(1));
        app.key(ctrl_b);
        assert!(app.items.is_none());
        assert_eq!(
            app.note.as_ref().map(|n| n.text.as_str()),
            Some("/none has no linked work items")
        );
        app.selected = app.rows.iter().position(|&i| i == Item::Task(0));
        assert!(help_text(&app).contains("⌃B work items"));
        assert!(!help_text(&app).contains("⌃R work items"));
        // ctrl-r is only the Work view's reload now.
        app.key(ctrl_r);
        assert!(app.items.is_none());
        app.key(ctrl_b);
        assert!(app.items.is_some());
        // Its letters don't search, and x asks first, naming the card.
        app.key(KeyEvent::from(KeyCode::Char('x')));
        assert_eq!(app.query, "");
        assert_eq!(
            app.items
                .as_ref()
                .and_then(super::items::Items::question)
                .as_deref(),
            Some("Close card 1042?")
        );
        let mut terminal = Terminal::new(TestBackend::new(100, 16)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            text.contains("Work items")
                && text.contains("Close card 1042?")
                && text.contains("yes"),
            "{text}"
        );
        assert!(help_text(&app).starts_with("Work items"));
        // Escape backs out of the confirmation, then closes the float.
        app.key(plain(KeyCode::Esc));
        assert!(app.items.as_ref().is_some_and(|i| i.question().is_none()));
        app.key(plain(KeyCode::Esc));
        assert!(app.items.is_none());
        // ctrl-b again closes it too.
        app.key(ctrl_b);
        app.key(ctrl_b);
        assert!(app.items.is_none());
    }

    /// The keys float's bindings as text: each group's title, then a line
    /// per binding.
    fn help_text(app: &App) -> String {
        let mut out = Vec::new();
        for s in app.help_sections() {
            out.push(s.title.to_string());
            out.extend(s.keys.iter().map(|(k, d)| format!("{k} {d}")));
        }
        out.join("\n")
    }

    #[test]
    fn question_mark_opens_a_filterable_keys_float_over_the_picker() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tagent\tdone\tclaude\t~/r\n");
        app.paste("rex-data:tasks\n[]");
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        let mut screen = |app: &mut App| {
            terminal.draw(|f| app.draw(f)).unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
        };
        let plain = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        app.key(plain('?'));
        assert_eq!(app.query, "");
        let text = screen(&mut app);
        assert!(
            text.contains(" Keys ") && text.contains("Highlighted row") && text.contains("archive"),
            "{text}"
        );
        for c in "/copy".chars() {
            app.key(plain(c));
        }
        let text = screen(&mut app);
        assert!(
            text.contains("copy the line, then reply") && !text.contains("Highlighted row"),
            "{text}"
        );
        // Escape stops typing, clears the filter, then closes.
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.help.is_some());
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.help.is_none() && app.query.is_empty());
        // F1 opens it from the reply box, which takes `?` as text.
        app.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        app.key(plain('?'));
        assert!(app.help.is_none());
        app.key(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
        assert!(app.help.is_some() && help_text(&app).starts_with("Reply box"));
    }

    #[test]
    fn up_and_down_in_the_reply_box_step_through_the_sessions_messages() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tagent\tdone\tclaude\t~/r\n");
        app.paste("rex-data:tasks\n[]");
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        app.paste(&format!(
            "rex-data:preview\n-/s/agent\n{}",
            serde_json::json!({"entries": [
                {"kind": "user", "text": "fix it"},
                {"kind": "notice", "text": "[switchyard] From your child task app/sub: done"},
                {"kind": "user", "text": "[switchyard] Your child task app/sub is done."},
                {"kind": "assistant", "text": "done"},
                {"kind": "user", "text": "now\ntest it"},
            ]})
        ));
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        let text = |app: &App| app.reply.as_ref().unwrap().prompt.field.lines().join("\n");
        app.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        app.key(up);
        assert_eq!(text(&app), "now\ntest it");
        // Up on the second line moves to the first; again recalls further.
        app.key(up);
        assert_eq!(text(&app), "now\ntest it");
        app.key(up);
        assert_eq!(text(&app), "fix it");
        app.key(up);
        assert_eq!(text(&app), "fix it");
        app.key(down);
        assert_eq!(text(&app), "now\ntest it");
        app.key(down);
        assert_eq!(text(&app), "x");
    }

    #[test]
    fn scrollback_moves_searches_and_copies_the_transcript() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tagent\tdone\tclaude\t~/r\n");
        app.paste("rex-data:tasks\n[]");
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        let entries: Vec<_> = (0..40)
            .map(|i| serde_json::json!({"kind": "assistant", "text": format!("answer {i}")}))
            .collect();
        app.paste(&format!(
            "rex-data:preview\n-/s/agent\n{}",
            serde_json::json!({"entries": entries})
        ));
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        let mut screen = |app: &mut App| {
            terminal.draw(|f| app.draw(f)).unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
        };
        let text = screen(&mut app);
        assert!(
            app.sidebar && text.contains("answer 39") && !text.contains("answer 30 "),
            "{text}"
        );
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let plain = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        app.key(ctrl('v'));
        let text = screen(&mut app);
        assert!(text.contains("SCROLLBACK 79/79"), "{text}");
        // Search back for an early answer: the view moves to it.
        for c in "?answer 3\n".chars() {
            app.key(if c == '\n' {
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            } else {
                plain(c)
            });
        }
        app.key(plain('N'));
        app.key(plain('N'));
        let text = screen(&mut app);
        assert!(
            text.contains("answer 3 ") && !text.contains("answer 39"),
            "{text}"
        );
        // New output arriving leaves the view where it is.
        let more: Vec<_> = (0..45)
            .map(|i| serde_json::json!({"kind": "assistant", "text": format!("answer {i}")}))
            .collect();
        app.paste(&format!(
            "rex-data:preview\n-/s/agent\n{}",
            serde_json::json!({"entries": more})
        ));
        let text = screen(&mut app);
        assert!(
            text.contains("answer 3 ") && !text.contains("answer 44"),
            "{text}"
        );
        app.key(plain('V'));
        app.key(plain('j'));
        app.key(plain('j'));
        app.key(plain('y'));
        assert_eq!(app.copied.as_deref(), Some("answer 3\n\nanswer 4"));
        // The copy leaves for the reply box, to paste it in.
        assert!(app.scrollback.is_none() && app.reply.is_some());
        let text = screen(&mut app);
        assert!(
            text.contains("copied 3 lines") && text.contains("answer 44"),
            "{text}"
        );
        // From the reply box, ctrl-v toggles scrollback and leaves the box
        // as it was.
        app.key(plain('h'));
        app.key(ctrl('v'));
        assert!(app.scrollback.is_some() && app.reply.is_some());
        app.key(plain('k'));
        app.key(ctrl('v'));
        assert!(app.scrollback.is_none());
        assert_eq!(
            app.reply.as_ref().map(|r| r.prompt.text()).as_deref(),
            Some("h")
        );
    }

    #[test]
    fn ctrl_x_arms_on_any_agent_tab_and_says_why_elsewhere() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        // An agent with no task (started by hand, or its task ended by
        // mistake) and a plain shell.
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tagent\tdone\tclaude\t~/r\nT\tshell\t\tzsh\t~\nT\tready\tidle\tpi\t~/r\n");
        app.paste("rex-data:tasks\n[]");
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let at = |app: &App, t: usize| app.rows.iter().position(|&i| i == Item::Tab(t)).unwrap();
        app.selected = Some(at(&app, 0));
        app.key(ctrl('x'));
        assert_eq!(app.pick(), "archive:-/s/agent");
        let mut terminal = Terminal::new(TestBackend::new(100, 16)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            text.contains("archive claude") && text.contains("removes its worktree"),
            "{text}"
        );
        // An agent waiting at its prompt is one too. (The plain shell tab
        // isn't listed in Inbox, so there is no row to arm there.)
        app.selected = Some(at(&app, 2));
        app.key(ctrl('x'));
        assert_eq!(app.pick(), "archive:-/s/ready");
    }

    #[test]
    fn archive_takes_the_row_away_and_keeps_it_away_until_the_full_read_settles_it() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\ta\tdone\tclaude\t~/r\nT\tb\tdone\tclaude\t~/r\n");
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        let key = app.selected_key().unwrap();
        let open = format!(
            r#"[{{"session_id":"{}","window_id":"{}","name":"a"}}]"#,
            key.0, key.1
        );
        app.paste(&format!("rex-data:tasks\n{open}"));
        let shows = |app: &App| {
            app.rows
                .iter()
                .any(|&i| app.key_of(i).as_ref() == Some(&key))
        };
        assert!(shows(&app));
        // Hidden at once, with the highlight on the row below.
        app.hide_for_archive(true);
        assert!(!shows(&app), "{:?}", app.rows);
        assert_eq!(app.selected_item(), Some(Item::Tab(1)));
        // Still hidden while the archive runs, whatever data arrives.
        let (tx, rx) = std::sync::mpsc::channel();
        app.archiving = Some(rx);
        app.paste(&format!("rex-data:tasks\n{open}"));
        assert!(!shows(&app));
        // The archive succeeds. The next live read has the tab gone but
        // the task still open, from before the archive: still hidden, and
        // no orphan row for the task.
        tx.send(Ok("archived a".into())).unwrap();
        app.take_archived();
        assert!(app.archiving.is_none());
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tb\tdone\tclaude\t~/r\n");
        app.paste(&format!("rex-data:live\n{open}"));
        assert!(!shows(&app), "{:?}", app.rows);
        assert!(app.gone.is_some());
        // The full read, after the archive, shows the task ended: settled.
        let ended = format!(
            r#"[{{"session_id":"{}","window_id":"{}","name":"a","ended_at":50,"ended_reason":"archived"}}]"#,
            key.0, key.1
        );
        app.paste(&format!("rex-data:tasks\n{ended}"));
        assert!(app.gone.is_none());
        assert!(!shows(&app));
    }

    #[test]
    fn archived_row_stays_hidden_while_the_tab_list_lags_the_registry() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        let both = "rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\ta\tdone\tclaude\t~/r\nT\tb\tdone\tclaude\t~/r\n";
        app.paste(both);
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        let key = app.selected_key().unwrap();
        let task = |extra: &str| {
            format!(
                r#"rex-data:tasks
[{{"session_id":"{}","window_id":"{}","name":"a"{extra}}}]"#,
                key.0, key.1
            )
        };
        app.paste(&task(""));
        let shows = |app: &App| {
            app.rows
                .iter()
                .any(|&i| app.key_of(i).as_ref() == Some(&key))
        };
        app.hide_for_archive(true);
        let (tx, rx) = std::sync::mpsc::channel();
        app.archiving = Some(rx);
        tx.send(Ok("archived a".into())).unwrap();
        app.take_archived();
        // The full read shows the task ended before the tab list drops its
        // closed tab: still hidden, rather than back as a tab row.
        app.paste(&task(r#","ended_at":50,"ended_reason":"archived""#));
        assert!(app.gone.is_some());
        assert!(!shows(&app), "{:?}", app.rows);
        app.paste(both);
        assert!(!shows(&app), "{:?}", app.rows);
        // The tab list catches up: settled.
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tb\tdone\tclaude\t~/r\n");
        assert!(app.gone.is_none());
        assert!(!shows(&app));
    }

    #[test]
    fn a_failed_archive_brings_the_row_back_at_once() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\ta\tdone\tclaude\t~/r\nT\tb\tdone\tclaude\t~/r\n");
        app.paste("rex-data:tasks\n[]");
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        app.hide_for_archive(true);
        assert!(!app.rows.contains(&Item::Tab(0)));
        let (tx, rx) = std::sync::mpsc::channel();
        app.archiving = Some(rx);
        tx.send(Err("refused".into())).unwrap();
        app.take_archived();
        assert!(app.gone.is_none());
        assert!(app.rows.contains(&Item::Tab(0)), "{:?}", app.rows);
    }

    #[test]
    fn archiving_a_parent_hides_its_whole_family_until_all_settle() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        let all_rows = concat!(
            "rex-data:rows\n",
            "S\t-\tlocal\ts\tdemo\n",
            "T\tlead\tdone\tclaude\t~/r\n",
            "T\tkid1\tdone\tclaude\t~/r\n",
            "T\tgrand\tworking\tclaude\t~/r\n",
            "T\tpin-kid\tdone\tclaude\t~/r\n",
            "T\tother\tdone\tclaude\t~/r\n",
        );
        let all_tasks = concat!(
            "rex-data:tasks\n[",
            r#"{"session_id":"s","window_id":"lead","name":"lead"},"#,
            r#"{"session_id":"s","window_id":"kid1","name":"kid1","parent_window":"lead"},"#,
            r#"{"session_id":"s","window_id":"grand","name":"grand","parent_window":"kid1"},"#,
            r#"{"session_id":"s","window_id":"pin-kid","name":"pin-kid","parent_window":"lead","pinned":true},"#,
            r#"{"session_id":"s","window_id":"other","name":"other"}]"#,
        );
        app.paste(all_rows);
        app.paste(all_tasks);
        let has = |app: &App, win: &str| {
            app.rows
                .iter()
                .any(|&i| app.key_of(i).is_some_and(|(_, w)| w == win))
        };
        assert!(has(&app, "lead") && has(&app, "pin-kid") && has(&app, "other"));
        // Unfold lead so kid1 sits directly beneath it in the list.
        app.selected = app
            .rows
            .iter()
            .position(|&i| app.key_of(i).is_some_and(|(_, w)| w == "lead"));
        app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert!(has(&app, "kid1"));

        // Archive lead: lead, kid1, grand, and pin-kid vanish immediately and
        // highlight skips past hidden children onto `other`.
        app.hide_for_archive(true);
        for w in ["lead", "kid1", "grand", "pin-kid"] {
            assert!(!has(&app, w), "{w} should be hidden: {:?}", app.rows);
        }
        assert!(has(&app, "other"));
        assert_eq!(
            app.selected_key(),
            Some(("s".to_string(), "other".to_string()))
        );

        // While archive_family removes windows one by one, children never
        // explode out into the list (including a newly-discovered descendant).
        let (tx, rx) = std::sync::mpsc::channel();
        app.archiving = Some(rx);
        app.paste(concat!(
            "rex-data:rows\nS\t-\tlocal\ts\tdemo\n",
            "T\tkid1\tdone\tclaude\t~/r\nT\tgrand\tworking\tclaude\t~/r\n",
            "T\tpin-kid\tdone\tclaude\t~/r\nT\tother\tdone\tclaude\t~/r\n",
        ));
        app.paste(concat!(
            "rex-data:tasks\n[",
            r#"{"session_id":"s","window_id":"lead","name":"lead","ended_at":50,"ended_reason":"archived"},"#,
            r#"{"session_id":"s","window_id":"kid1","name":"kid1","parent_window":"lead"},"#,
            r#"{"session_id":"s","window_id":"grand","name":"grand","parent_window":"kid1"},"#,
            r#"{"session_id":"s","window_id":"pin-kid","name":"pin-kid","parent_window":"lead","pinned":true},"#,
            r#"{"session_id":"s","window_id":"late-kid","name":"late-kid","parent_window":"kid1"},"#,
            r#"{"session_id":"s","window_id":"other","name":"other"}]"#,
        ));
        for w in ["lead", "kid1", "grand", "pin-kid", "late-kid"] {
            assert!(!has(&app, w), "{w} leaked into rows: {:?}", app.rows);
        }
        assert!(has(&app, "other"));

        // Archive finishes cleanly, but a stale tasks snapshot still lists
        // `grand` open: everything stays hidden until all keys settle.
        tx.send(Ok("archived demo/lead and 4 child tasks".into()))
            .unwrap();
        app.take_archived();
        assert!(app.archiving.is_none());
        app.paste(concat!(
            "rex-data:tasks\n[",
            r#"{"session_id":"s","window_id":"lead","name":"lead","ended_at":50,"ended_reason":"archived"},"#,
            r#"{"session_id":"s","window_id":"kid1","name":"kid1","parent_window":"lead","ended_at":51,"ended_reason":"archived"},"#,
            r#"{"session_id":"s","window_id":"grand","name":"grand","parent_window":"kid1"},"#,
            r#"{"session_id":"s","window_id":"pin-kid","name":"pin-kid","parent_window":"lead","ended_at":52,"ended_reason":"archived"},"#,
            r#"{"session_id":"s","window_id":"late-kid","name":"late-kid","parent_window":"kid1","ended_at":53,"ended_reason":"archived"},"#,
            r#"{"session_id":"s","window_id":"other","name":"other"}]"#,
        ));
        assert!(app.gone.is_some() && !has(&app, "grand"));

        // Full post-archive read shows every hidden task ended: settled.
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tother\tdone\tclaude\t~/r\n");
        app.paste(concat!(
            "rex-data:tasks\n[",
            r#"{"session_id":"s","window_id":"lead","name":"lead","ended_at":50,"ended_reason":"archived"},"#,
            r#"{"session_id":"s","window_id":"kid1","name":"kid1","parent_window":"lead","ended_at":51,"ended_reason":"archived"},"#,
            r#"{"session_id":"s","window_id":"grand","name":"grand","parent_window":"kid1","ended_at":52,"ended_reason":"archived"},"#,
            r#"{"session_id":"s","window_id":"pin-kid","name":"pin-kid","parent_window":"lead","ended_at":53,"ended_reason":"archived"},"#,
            r#"{"session_id":"s","window_id":"late-kid","name":"late-kid","parent_window":"kid1","ended_at":54,"ended_reason":"archived"},"#,
            r#"{"session_id":"s","window_id":"other","name":"other"}]"#,
        ));
        assert!(app.gone.is_none() && has(&app, "other"));
    }

    #[test]
    fn partial_parent_archive_reveals_kept_child_once_parent_settles() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.paste(concat!(
            "rex-data:rows\n",
            "S\t-\tlocal\ts\tdemo\n",
            "T\tlead\tdone\tclaude\t~/r\n",
            "T\tclean\tdone\tclaude\t~/r\n",
            "T\tdirty\tdone\tclaude\t~/r\n",
            "T\tother\tdone\tclaude\t~/r\n",
        ));
        app.paste(
            r#"rex-data:tasks
[
  {"session_id":"s","window_id":"lead","name":"lead"},
  {"session_id":"s","window_id":"clean","name":"clean","parent_window":"lead"},
  {"session_id":"s","window_id":"dirty","name":"dirty","parent_window":"lead"},
  {"session_id":"s","window_id":"other","name":"other"}
]"#,
        );
        let has = |app: &App, win: &str| {
            app.rows
                .iter()
                .any(|&i| app.key_of(i).is_some_and(|(_, w)| w == win))
        };
        app.selected = app
            .rows
            .iter()
            .position(|&i| app.key_of(i).is_some_and(|(_, w)| w == "lead"));
        app.hide_for_archive(true);
        assert!(!has(&app, "lead") && !has(&app, "clean") && !has(&app, "dirty"));

        let (tx, rx) = std::sync::mpsc::channel();
        app.archiving = Some(rx);
        tx.send(Ok(
            "archived demo/lead and 1 child task; kept demo/dirty has uncommitted changes".into(),
        ))
        .unwrap();
        app.take_archived();
        assert!(app.gone.as_ref().is_some_and(|g| g.partial));

        // Post-archive full read has lead & clean ended, dirty still open:
        // settles on root and brings the kept dirty child back into Inbox.
        app.paste(concat!(
            "rex-data:rows\n",
            "S\t-\tlocal\ts\tdemo\n",
            "T\tdirty\tdone\tclaude\t~/r\n",
            "T\tother\tdone\tclaude\t~/r\n",
        ));
        app.paste(
            r#"rex-data:tasks
[
  {"session_id":"s","window_id":"lead","name":"lead","ended_at":50,"ended_reason":"archived"},
  {"session_id":"s","window_id":"clean","name":"clean","parent_window":"lead","ended_at":51,"ended_reason":"archived"},
  {"session_id":"s","window_id":"dirty","name":"dirty","parent_window":"lead"},
  {"session_id":"s","window_id":"other","name":"other"}
]"#,
        );
        assert!(app.gone.is_none());
        assert!(!has(&app, "lead"));
        assert!(!has(&app, "clean"));
        assert!(has(&app, "dirty"));
        assert!(has(&app, "other"));
    }

    #[test]
    fn failed_parent_archive_and_suspend_behave_distinctly_for_children() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.paste(concat!(
            "rex-data:rows\n",
            "S\t-\tlocal\ts\tdemo\n",
            "T\tgp\tdone\tclaude\t~/r\n",
            "T\tlead\tdone\tclaude\t~/r\n",
            "T\tkid\tworking\tclaude\t~/r\n",
        ));
        app.paste(
            r#"rex-data:tasks
[
  {"session_id":"s","window_id":"gp","name":"gp"},
  {"session_id":"s","window_id":"lead","name":"lead","parent_window":"gp"},
  {"session_id":"s","window_id":"kid","name":"kid","parent_window":"lead","status":"working"}
]"#,
        );
        let has = |app: &App, win: &str| {
            app.rows
                .iter()
                .any(|&i| app.key_of(i).is_some_and(|(_, w)| w == win))
        };
        // Grandparent is initially shown as waiting on its working descendant.
        assert!(app.kids_working("gp"));

        // Unfold gp and archive lead: hides lead + kid and clears gp's working wait.
        app.selected = app
            .rows
            .iter()
            .position(|&i| app.key_of(i).is_some_and(|(_, w)| w == "gp"));
        app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        app.selected = app
            .rows
            .iter()
            .position(|&i| app.key_of(i).is_some_and(|(_, w)| w == "lead"));
        app.hide_for_archive(true);
        assert!(!has(&app, "lead") && !has(&app, "kid"));
        assert!(!app.kids_working("gp"));

        // Failed archive restores both lead and kid (and gp's working wait).
        let (tx, rx) = std::sync::mpsc::channel();
        app.archiving = Some(rx);
        tx.send(Err("refused".into())).unwrap();
        app.take_archived();
        assert!(app.gone.is_none());
        assert!(has(&app, "lead"));
        assert!(app.kids_working("gp"));

        // Suspending lead (`cascade: false`) hides only lead, keeping kid visible.
        app.selected = app
            .rows
            .iter()
            .position(|&i| app.key_of(i).is_some_and(|(_, w)| w == "lead"));
        app.hide_for_archive(false);
        assert!(!has(&app, "lead"));
        assert!(has(&app, "kid"));
    }

    #[test]
    fn expired_gone_clears_when_a_finished_archive_never_settles() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.paste(concat!(
            "rex-data:rows\n",
            "S\t-\tlocal\ts\tdemo\n",
            "T\ta\tdone\tclaude\t~/r\n",
            "T\tb\tdone\tclaude\t~/r\n",
        ));
        app.paste(
            r#"rex-data:tasks
[{"session_id":"s","window_id":"a","name":"a"},{"session_id":"s","window_id":"b","name":"b"}]"#,
        );
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        app.hide_for_archive(true);
        app.gone.as_mut().unwrap().finished = Some(
            Instant::now()
                .checked_sub(GONE_TTL + Duration::from_secs(1))
                .unwrap(),
        );
        app.expire_gone();
        assert!(app.gone.is_none());
        assert!(app.rows.contains(&Item::Tab(0)));
    }

    #[test]
    fn archive_search_finds_tasks_by_work_item_and_merged_work_is_safe() {
        let mut app = App::new((String::new(), String::new()), View::Archive);
        app.follow = false;
        app.deliver(|app| {
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"a", "name":"carded", "ended_at":5, "ended_reason":"merged",
                 "links":[{"kind":"card","system":"fizzy","ref":"1041","url":"c"}]},
                {"session_id":"s", "window_id":"b", "name":"other", "ended_at":6, "ended_reason":"tab closed",
                 "worktree_left":true, "dirty_count":0, "branch_merged":"merged"},
                {"session_id":"s", "window_id":"c", "name":"dirty", "dirty_count":2,
                 "links":[{"kind":"pr","system":"github","ref":"o/r#1","url":"p","state":"merged"}]},
                {"session_id":"s", "window_id":"d", "name":"open",
                 "links":[{"kind":"pr","system":"github","ref":"o/r#2","url":"p","state":"merged"}]},
                {"session_id":"s", "window_id":"e", "name":"closed card",
                 "links":[{"kind":"card","system":"fizzy","ref":"2000","url":"c","state":"closed","column":"Done"}]},
                {"session_id":"s", "window_id":"f", "name":"one card open",
                 "links":[{"kind":"card","system":"fizzy","ref":"2001","url":"c","state":"closed"},
                          {"kind":"card","system":"fizzy","ref":"2002","url":"c","state":"open"}]}
            ]).to_string()).unwrap();
            app.tasks_load = Tasks::Ready;
        });
        app.query = "card 1041".into();
        app.refilter();
        assert_eq!(app.rows, vec![Item::Task(0)]);
        assert_eq!(app.pick(), format!("resume:{}/s/a", hex("")));
        assert!(app.tasks[0].archived());
        assert!(
            !app.tasks[0].safe()
                && app.tasks[1].safe()
                && !app.tasks[2].safe()
                && app.tasks[3].safe()
        );
        assert!(
            app.tasks[4].safe(),
            "all its cards closed counts as merged work"
        );
        assert!(!app.tasks[5].safe(), "one open card means work remains");
    }

    #[test]
    fn status_headings_render_without_changing_other_views() {
        let mut app = inbox();
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal.draw(|f| app.draw_list(f, f.area())).unwrap();
        let buffer = terminal.backend().buffer();
        let text: String = buffer
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        for label in ["Waiting", "Failed", "Done", "Working", "Idle", "No status"] {
            assert!(text.contains(label), "missing status heading: {label}");
        }
        app.set_view(View::Archive);
        assert_eq!(app.rows, vec![Item::Task(5)]);
    }

    #[test]
    fn archive_columns_line_up_under_headers_and_glyphs_name_the_outcome() {
        let mut app = App::new((String::new(), String::new()), View::Archive);
        app.follow = false;
        app.now = 60 * 60 * 24 * 30;
        app.deliver(|app| {
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"a", "name":"landed", "host":"m4", "ended_at":50,
                 "ended_reason":"merged", "links":[{"kind":"card","system":"fizzy","ref":"1","url":"c"}]},
                {"session_id":"s", "window_id":"b", "name":"kept", "host":"drummer", "ended_at":40,
                 "ended_reason":"tab closed", "worktree_left":true,
                 "links":[{"kind":"card","system":"fizzy","ref":"1160","url":"c","state":"closed","column":"Done"}]},
                {"session_id":"s", "window_id":"c", "name":"boxed", "host":"m4", "ended_at":30,
                 "ended_reason":"archived"}
            ]).to_string()).unwrap();
            app.tasks_load = Tasks::Ready;
        });
        let mut terminal = Terminal::new(TestBackend::new(110, 5)).unwrap();
        terminal.draw(|f| app.draw_list(f, f.area())).unwrap();
        let buffer = terminal.backend().buffer();
        let lines: Vec<Vec<&str>> = (0..4)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect()
            })
            .collect();
        // The column a word starts in (cells, not bytes: the glyphs are
        // multibyte).
        let at = |line: &[&str], word: &str| {
            let text = line.concat();
            text[..text.find(word).unwrap()].chars().count()
        };
        let head = &lines[0];
        let (items_at, host_at) = (at(head, "work items"), at(head, "host"));
        assert_eq!(at(&lines[1], "card 1"), items_at);
        assert_eq!(at(&lines[2], "card 1160"), items_at);
        assert_eq!(at(&lines[1], "m4"), host_at);
        assert_eq!(at(&lines[2], "drummer"), host_at);
        assert_eq!(at(&lines[3], "m4"), host_at);
        let outcome_end = at(head, "outcome") + "outcome".len();
        for (y, verb) in [(1, "merged"), (2, "closed"), (3, "archived")] {
            assert_eq!(at(&lines[y], verb) + verb.len(), outcome_end);
        }
        let glyphs: Vec<&str> = lines[1..].iter().map(|l| l[1]).collect();
        assert_eq!(glyphs, ["✓", "○", "▢"]);
    }

    #[test]
    fn an_orphan_pick_keeps_the_slashes_in_its_window() {
        let p = standalone::parse_pick("archive:6d//orphan:mac:/r/.worktrees/x").unwrap();
        assert_eq!(
            (p.session.as_str(), p.window.as_str()),
            ("", "orphan:mac:/r/.worktrees/x")
        );
    }

    #[test]
    fn archive_is_one_flat_list_newest_first() {
        let mut app = App::new((String::new(), String::new()), View::Archive);
        app.follow = false;
        app.deliver(|app| {
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"a", "project":"alpha", "name":"merged", "ended_at":50, "ended_reason":"merged"},
                {"session_id":"s", "window_id":"b", "project":"beta", "name":"closed", "ended_at":10, "ended_reason":"tab closed"},
                {"session_id":"s", "window_id":"c", "project":"beta", "name":"left", "ended_at":5, "ended_reason":"tab closed",
                 "worktree_left":true},
                {"session_id":"s", "window_id":"d", "project":"alpha", "name":"archived", "ended_at":40, "ended_reason":"archived"},
                {"session_id":"s", "window_id":"e", "project":"alpha", "name":"newer", "ended_at":60, "ended_reason":"archived"},
                {"session_id":"s", "window_id":"f", "project":"alpha", "name":"open"}
            ]).to_string()).unwrap();
            app.tasks_load = Tasks::Ready;
        });
        // One flat list, newest first, whatever the project or ending.
        assert_eq!(
            app.rows,
            vec![
                Item::Task(4),
                Item::Task(0),
                Item::Task(3),
                Item::Task(1),
                Item::Task(2)
            ]
        );
        assert_eq!(app.selected, Some(0));
        // ctrl-d and ctrl-u page by half a page, leaving the search be.
        app.list_area = Rect::new(0, 0, 100, 6);
        app.query = "a".into();
        app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!((app.selected, app.query.as_str()), (Some(2), "a"));
        app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!((app.selected, app.query.as_str()), (Some(0), "a"));
        app.query.clear();
        // ctrl-f hides the archived (and merged) ones.
        app.key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        assert_eq!(app.rows, vec![Item::Task(1), Item::Task(2)]);
        let mut terminal = Terminal::new(TestBackend::new(100, 10)).unwrap();
        terminal.draw(|f| app.draw_list(f, f.area())).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        // Each row names its project and how it ended; no headings.
        assert!(text.contains("beta") && text.contains("closed"), "{text}");
        assert!(
            !text.contains("Left behind") && !text.contains("─"),
            "{text}"
        );
    }

    #[test]
    fn archive_tab_chooses_a_project_and_drops_one_that_empties() {
        let mut app = App::new((String::new(), String::new()), View::Archive);
        app.follow = false;
        app.deliver(|app| {
            app.tasks = parse_tasks(&serde_json::json!([
                {"session_id":"s", "window_id":"a", "project":"alpha", "name":"merged", "ended_at":50, "ended_reason":"merged"},
                {"session_id":"s", "window_id":"b", "project":"beta", "name":"closed", "ended_at":10, "ended_reason":"tab closed"},
                {"session_id":"s", "window_id":"c", "project":"beta", "name":"left", "ended_at":5, "ended_reason":"tab closed",
                 "worktree_left":true},
                {"session_id":"s", "window_id":"d", "project":"alpha", "name":"archived", "ended_at":40, "ended_reason":"archived"},
                {"session_id":"s", "window_id":"e", "project":"alpha", "name":"newer", "ended_at":60, "ended_reason":"archived"},
                {"session_id":"s", "window_id":"f", "project":"alpha", "name":"open"}
            ]).to_string()).unwrap();
            app.tasks_load = Tasks::Ready;
        });
        let press = |app: &mut App, code: KeyCode| app.key(KeyEvent::new(code, KeyModifiers::NONE));
        let all = vec![
            Item::Task(4),
            Item::Task(0),
            Item::Task(3),
            Item::Task(1),
            Item::Task(2),
        ];
        assert_eq!(app.rows, all);
        // Tab opens the chooser; typing filters it and Enter shows the pick.
        press(&mut app, KeyCode::Tab);
        assert!(app.projects.is_some());
        for c in "bet".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        // Letters went to the chooser, not the archive's search.
        assert_eq!(app.query, "");
        press(&mut app, KeyCode::Enter);
        assert!(app.projects.is_none());
        assert_eq!(app.project.as_deref(), Some("beta"));
        assert_eq!(app.rows, vec![Item::Task(1), Item::Task(2)]);
        // It reopens on beta; Home picks All projects again.
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Home);
        press(&mut app, KeyCode::Enter);
        assert_eq!((app.project.clone(), app.rows.clone()), (None, all));
        // Escape closes it unchanged.
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Esc);
        assert!(app.projects.is_none() && app.project.is_none());
        // ctrl-f hides alpha's every task, so a filter on alpha goes back to all.
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.project.as_deref(), Some("alpha"));
        app.key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        assert_eq!(app.project, None);
        assert_eq!(app.rows, vec![Item::Task(1), Item::Task(2)]);
    }

    #[test]
    fn usage_is_integrated_read_only_and_handles_narrow_frames() {
        let mut app = inbox();
        app.set_view(View::Usage);
        assert_eq!(app.rows, [] as [Item; 0]);
        assert_eq!(app.pick(), "");
        assert!(!app.can_pin() && !app.can_snooze() && !app.armable());
        app.paste("rex-data:usage\n{\"fetched\":1,\"totals\":[],\"quotas\":[],\"warnings\":[\"remote host unavailable\"]}");
        app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        for (width, height) in [(120, 35), (32, 10), (12, 5)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|f| app.draw(f)).unwrap();
            assert_eq!(app.pick(), "");
        }
        app.set_view(View::Inbox);
        assert_ne!(app.rows, [] as [Item; 0]);
    }

    #[test]
    fn long_tab_names_stop_at_a_third_of_the_row() {
        // Plain tabs are listed only in the quick float.
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.quick = true;
        let long = "x".repeat(200);
        app.paste(&format!(
            "rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tw\t\t{long}\t~/dev/src/project\n"
        ));
        let mut terminal = Terminal::new(TestBackend::new(100, 3)).unwrap();
        terminal.draw(|f| app.draw_list(f, f.area())).unwrap();
        let buf = terminal.backend().buffer();
        let row: String = (0..100).map(|x| buf[(x, 1)].symbol().to_string()).collect();
        let shown = row.matches('x').count();
        assert!(
            row.contains('…') && row.contains("~/dev/src/project") && (24..=34).contains(&shown),
            "{row}"
        );
    }
    #[test]
    fn wide_all_shows_a_collapsible_sidebar_beside_the_highlighted_agent() {
        let mut app = inbox_with_lifecycle();
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(2));
        let screen = |app: &mut App, w: u16| {
            let mut terminal = Terminal::new(TestBackend::new(w, 30)).unwrap();
            terminal.draw(|f| app.draw(f)).unwrap();
            let buf = terminal.backend().buffer();
            (0..30)
                .map(|y| {
                    (0..w)
                        .map(|x| buf[(x, y)].symbol().to_string())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
        };
        // The list on the left, the agent's name, transcript and reply box
        // on the right, on the same rows.
        let rows = screen(&mut app, 140);
        assert!(app.sidebar);
        let row = rows.iter().skip(1).find(|r| r.contains("Search")).unwrap();
        assert!(
            row.contains('│') && row.contains("woke") && row.contains("done"),
            "{row}"
        );
        assert!(
            rows.iter().any(|r| r.contains("pinned") && r.contains('│')),
            "{rows:#?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains("Tab to type a message") && r.contains('│')),
            "{rows:#?}"
        );
        // ctrl-s collapses the sidebar; `/` to search brings it back.
        app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        let rows = screen(&mut app, 140);
        assert!(
            !rows
                .iter()
                .skip(1)
                .any(|r| r.contains("Search") || r.contains("pinned")),
            "{rows:#?}"
        );
        assert!(help_text(&app).contains("⌃S show the sidebar"));
        app.key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        assert!(!app.expanded && app.query == "w");
        // Too narrow, Inbox stacks the list over the reply box as before.
        app.key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        let rows = screen(&mut app, 80);
        assert!(!app.sidebar);
        assert!(
            rows.iter()
                .any(|r| r.contains("Search tabs, agents, and work items")),
            "{rows:#?}"
        );
    }

    #[test]
    fn sidebar_rows_take_two_lines_and_scroll_to_the_highlight() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.now = 1000;
        let mut rows = String::from("S\t-\tlocal\ts\tdemo\n");
        let mut tasks = Vec::new();
        for i in 0..12 {
            let _ = writeln!(rows, "T\tw{i}\tworking\tt{i}");
            tasks.push(serde_json::json!({"session_id":"s", "window_id":format!("w{i}"), "name":format!("task-{i:02}"),
                "project":"proj", "status":"working", "status_msg":format!("step {i}"), "status_at":900}));
        }
        app.deliver(|app| {
            (app.sessions, app.tabs) = parse_rows(&rows);
            app.tasks = parse_tasks(&serde_json::Value::from(tasks).to_string()).unwrap();
            app.load = Load::Ready;
            app.tasks_load = Tasks::Ready;
        });
        let screen = |app: &mut App| {
            let mut terminal = Terminal::new(TestBackend::new(140, 20)).unwrap();
            terminal.draw(|f| app.draw(f)).unwrap();
            let buf = terminal.backend().buffer();
            (0..20)
                .map(|y| {
                    (0..50)
                        .map(|x| buf[(x, y)].symbol().to_string())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
        };
        // Every project is the same colour, edits or not; only the pencil
        // is gold, and the name keeps the text colour beside the age.
        app.tasks[1].dirty = 3;
        let mut terminal = Terminal::new(TestBackend::new(140, 20)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let find = |text: &str| {
            (0..20u16)
                .find_map(|y| {
                    let row: String = (0..50).map(|x| buf[(x, y)].symbol().to_string()).collect();
                    row.find(text).map(|i| (cells(row[..i].chars().count()), y))
                })
                .unwrap()
        };
        for (x, y) in [find("proj · step 0"), find("proj · step 1")] {
            assert_eq!(buf[(x, y)].fg, app.p.iris);
        }
        let (x, y) = find("✎3");
        assert_eq!(buf[(x, y)].fg, app.p.gold);
        let (x, y) = find("task-01");
        assert_eq!(buf[(x, y)].fg, app.p.text);
        let lines = screen(&mut app);
        assert!(app.sidebar);
        let at = lines.iter().position(|l| l.contains("task-00")).unwrap();
        assert!(
            lines[at].contains("1m") && lines[at + 1].contains("proj · step 0"),
            "{lines:#?}"
        );
        // The last row scrolls into view with both its lines.
        app.edge(true);
        let lines = screen(&mut app);
        let at = lines.iter().position(|l| l.contains("task-11")).unwrap();
        assert!(
            lines[at + 1].contains("step 11") && !lines.iter().any(|l| l.contains("task-00")),
            "{lines:#?}"
        );
    }

    #[test]
    fn plain_tabs_name_their_project_like_tasks_do() {
        assert_eq!(folder_project("~/dev/src/amfaro"), "amfaro");
        assert_eq!(
            folder_project("~/dev/src/playground/switchyard/.worktrees/more-t3-code-like/crates"),
            "switchyard"
        );
        assert_eq!(folder_project("~"), "~");
        assert_eq!(folder_project("/"), "/");
    }

    #[test]
    fn ctrl_e_opens_harness_chooser_for_claude_and_agy_and_refuses_notes() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.paste(&format!(
            "{}rows\nS\t-\tmac\ts1\tswitchyard\nT\tw1\tidle\ta\t~\nT\tw2\tidle\tb\t~\nT\tw3\tidle\tc\t~\n",
            protocol::DATA
        ));
        app.paste(&format!(
            "{}tasks\n[\
            {{\"host\":\"mac\",\"session_id\":\"s1\",\"window_id\":\"w1\",\"project\":\"switchyard\",\"name\":\"a\",\"profile\":\"personal\",\"harness\":\"claude\",\"model\":\"opus\",\"created_at\":1,\"ended_at\":null}},\
            {{\"host\":\"mac\",\"session_id\":\"s1\",\"window_id\":\"w2\",\"project\":\"switchyard\",\"name\":\"b\",\"profile\":\"personal\",\"harness\":\"agy\",\"created_at\":1,\"ended_at\":null}},\
            {{\"host\":\"mac\",\"session_id\":\"s1\",\"window_id\":\"w3\",\"project\":\"notes\",\"name\":\"c\",\"profile\":\"notes\",\"harness\":\"pi\",\"created_at\":1,\"ended_at\":null}}\
            ]",
            protocol::DATA
        ));
        let ctrl_e = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
        // Task a (claude): opens the chooser popup.
        app.select_key(Some(("s1".into(), "w1".into())));
        app.key(ctrl_e);
        assert!(app.harness.is_some());
        assert_eq!(app.note, None);
        // Escape closes it.
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.harness.is_none());

        // Task b (agy): opens the chooser popup too.
        app.select_key(Some(("s1".into(), "w2".into())));
        app.key(ctrl_e);
        assert!(app.harness.is_some());
        assert_eq!(app.note, None);
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.harness.is_none());

        // Task c (notes profile): refuses with a clear note.
        app.select_key(Some(("s1".into(), "w3".into())));
        app.key(ctrl_e);
        assert!(app.harness.is_none());
        let note = app.note.as_ref().unwrap();
        assert!(
            note.is_error() && note.text.contains("notes"),
            "{}",
            note.text
        );
    }

    #[test]
    fn ctrl_h_allows_agy_past_atuin_check_and_refuses_work_notes_and_primary_checkout() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.paste(&format!(
            "{}rows\nS\t-\tmac\ts1\tswitchyard\nT\tw1\tidle\tw\t~\nT\tw2\tidle\ta\t~\nT\tw3\tidle\tn\t~\nT\tw4\tidle\tp\t~\n",
            protocol::DATA
        ));
        app.paste(&format!(
            "{}tasks\n[\
            {{\"host\":\"miller\",\"session_id\":\"s1\",\"window_id\":\"w1\",\"project\":\"calc\",\"repo\":\"/home/j/dev/amfaro/calc\",\"worktree\":\"/home/j/dev/amfaro/calc/.worktrees/w\",\"name\":\"w\",\"profile\":\"work\",\"harness\":\"claude\",\"created_at\":1,\"ended_at\":null}},\
            {{\"host\":\"mac\",\"session_id\":\"s1\",\"window_id\":\"w2\",\"project\":\"switchyard\",\"repo\":\"/r\",\"worktree\":\"/r/.worktrees/a\",\"name\":\"a\",\"profile\":\"personal\",\"harness\":\"agy\",\"created_at\":1,\"ended_at\":null}},\
            {{\"host\":\"mac\",\"session_id\":\"s1\",\"window_id\":\"w3\",\"project\":\"notes\",\"repo\":\"/n\",\"worktree\":\"/n/.worktrees/n\",\"name\":\"n\",\"profile\":\"notes\",\"harness\":\"pi\",\"created_at\":1,\"ended_at\":null}},\
            {{\"host\":\"mac\",\"session_id\":\"s1\",\"window_id\":\"w4\",\"project\":\"switchyard\",\"repo\":\"/r\",\"worktree\":\"/r\",\"name\":\"p\",\"profile\":\"personal\",\"harness\":\"claude\",\"created_at\":1,\"ended_at\":null}}\
            ]",
            protocol::DATA
        ));
        let ctrl_h = KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL);

        // Work task: refuses clearly because atuin-work is local-only.
        app.select_key(Some(("s1".into(), "w1".into())));
        app.key(ctrl_h);
        assert!(app.move_host.is_none());
        let note = app.note.as_ref().unwrap();
        assert!(
            note.is_error() && note.text.contains("atuin-work") && note.text.contains("not synced"),
            "{}",
            note.text
        );

        // Antigravity task: passes Atuin validation (only fails catalog lookup
        // for the fake `/r` repo, never claiming Atuin doesn't capture agy).
        app.select_key(Some(("s1".into(), "w2".into())));
        app.key(ctrl_h);
        if let Some(note) = app.note.as_ref() {
            assert!(
                !note.text.contains("Atuin doesn't capture"),
                "{}",
                note.text
            );
        }

        // Notes profile: refuses clearly.
        app.select_key(Some(("s1".into(), "w3".into())));
        app.key(ctrl_h);
        assert!(app.move_host.is_none());
        let note = app.note.as_ref().unwrap();
        assert!(
            note.is_error() && note.text.contains("notes"),
            "{}",
            note.text
        );

        // Primary checkout: refuses clearly.
        app.select_key(Some(("s1".into(), "w4".into())));
        app.key(ctrl_h);
        assert!(app.move_host.is_none());
        let note = app.note.as_ref().unwrap();
        assert!(
            note.is_error() && note.text.contains("primary checkout"),
            "{}",
            note.text
        );
    }

    #[test]
    fn ctrl_q_opens_transcript_search_and_enter_focuses_mapped_tasks() {
        use switchyard_core::atuin::{SearchHit, SearchResult, Store};

        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.paste(&format!(
            "{}rows\nS\t-\tmac\ts1\tswitchyard\nT\tw-live\tdone\tlive-task\t~/dev/switchyard\n",
            protocol::DATA
        ));
        app.paste(&format!(
            "{}tasks\n[\
            {{\"host\":\"mac\",\"session_id\":\"s1\",\"window_id\":\"w-live\",\"project\":\"switchyard\",\"name\":\"live-task\",\"profile\":\"personal\",\"harness\":\"claude\",\"agent_session\":\"sess-live\",\"created_at\":10,\"ended_at\":null}},\
            {{\"host\":\"mac\",\"session_id\":\"s1\",\"window_id\":\"w-old\",\"project\":\"amfaro\",\"name\":\"old-work\",\"profile\":\"work\",\"harness\":\"pi\",\"agent_session\":\"sess-work\",\"created_at\":5,\"ended_at\":20,\"ended_reason\":\"archived\"}}\
            ]",
            protocol::DATA
        ));

        // ctrl-q from Inbox opens Search with the query bar focused.
        app.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        assert!(app.view == View::Search && app.search.typing);

        // Plain `j` and `k` type into the query box instead of stepping.
        for c in "jk".chars() {
            app.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(app.search.query, "jk");

        // Load simulated hits from both stores and leave typing mode.
        app.search.typing = false;
        app.search.has_searched = true;
        app.search.last_query = "fed.rs".into();
        let hit = |store, sid: &str, title: &str| SearchHit {
            store,
            harness: "claude".into(),
            session_id: sid.into(),
            atuin_id: "a1".into(),
            cwd: "/Users/john/dev/switchyard".into(),
            git_branch: "main".into(),
            model: "claude-opus-5-5".into(),
            started_at: 10,
            updated_at: 20,
            message_count: 5,
            title: title.into(),
            title_matches: Vec::new(),
            snippet: "touched fed.rs".into(),
            snippet_matches: Vec::new(),
            first_prompt: "check fed.rs".into(),
            last_reply: "done".into(),
            message_index: Some(2),
            score: 5.0,
        };
        app.search.apply_result(SearchResult {
            hits: vec![
                hit(Store::Personal, "sess-live", "Live task"),
                hit(Store::Work, "sess-work", "Work archived"),
            ],
            errors: Vec::new(),
        });

        // Enter on open personal hit opens Inbox on that task.
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.view == View::Inbox);
        assert_eq!(app.selected_key(), Some(("s1".into(), "w-live".into())));

        // Return to Search via `view` paste (cmd+5); previous hits remain.
        app.paste(&format!("{}view\nsearch", protocol::DATA));
        assert!(app.view == View::Search);
        assert_eq!(app.search.hits.len(), 2);

        // Even with Archive hiding archived tasks and profile=personal, Enter on
        // the work archived hit clears blocking filters and highlights it.
        app.profile = Profile::Personal;
        app.kept = true;
        app.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.view == View::Archive);
        assert!(app.profile == Profile::All && !app.kept);
        assert_eq!(app.selected_key(), Some(("s1".into(), "w-old".into())));

        // ctrl-q from Archive toggles into Search, and ctrl-q again returns to Archive.
        app.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        assert!(app.view == View::Search);
        app.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        assert!(app.view == View::Archive);
    }

    #[test]
    fn search_supports_task_action_floats_and_archive_carries_query_to_search() {
        use switchyard_core::atuin::{SearchHit, SearchResult, Store};

        let mut app = inbox();
        app.paste(&format!(
            "{}rows\ns1\tswitchyard\t-\tmac\n\tw-live\tlive-task\t0\tdone\t~/dev/switchyard\n",
            protocol::DATA
        ));
        app.paste(&format!(
            "{}tasks\n[\
            {{\"host\":\"mac\",\"session_id\":\"s1\",\"window_id\":\"w-live\",\"project\":\"switchyard\",\"name\":\"live-task\",\"profile\":\"personal\",\"harness\":\"claude\",\"agent_session\":\"sess-live\",\"created_at\":10,\"ended_at\":null,\"links\":[{{\"kind\":\"card\",\"system\":\"fizzy\",\"ref\":\"1606\",\"title\":\"Reduce friction\",\"url\":\"https://app.fizzy.do/6284043/cards/1606\",\"state\":\"open\"}}]}},\
            {{\"host\":\"mac\",\"session_id\":\"s1\",\"window_id\":\"w-old\",\"project\":\"amfaro\",\"name\":\"old-work\",\"profile\":\"work\",\"harness\":\"pi\",\"agent_session\":\"sess-work\",\"created_at\":5,\"ended_at\":20,\"ended_reason\":\"archived\"}}\
            ]",
            protocol::DATA
        ));

        // Empty Archive filter shows the transcript-search hint and ctrl-q carries the query.
        app.set_view(View::Archive);
        app.query = "needle".into();
        app.refilter();
        assert_eq!(app.rows, [] as [Item; 0]);
        let mut terminal = Terminal::new(TestBackend::new(110, 24)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let screen: String = (0..24)
            .map(|y| (0..110).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            screen.contains("⌃Q") && screen.contains("searches inside transcripts"),
            "{screen}"
        );

        app.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        assert!(app.view == View::Search);
        assert_eq!(app.search.query, "needle");

        // Load simulated hits: mapped live personal task, mapped ended work task, untracked thread.
        app.search.typing = false;
        app.search.has_searched = true;
        app.search.last_query = "needle".into();
        let hit = |store, sid: &str, title: &str| SearchHit {
            store,
            harness: "claude".into(),
            session_id: sid.into(),
            atuin_id: "a1".into(),
            cwd: "/Users/john/dev/switchyard".into(),
            git_branch: "main".into(),
            model: "claude-opus-5-5".into(),
            started_at: 10,
            updated_at: 20,
            message_count: 5,
            title: title.into(),
            title_matches: Vec::new(),
            snippet: "found needle".into(),
            snippet_matches: Vec::new(),
            first_prompt: "find needle".into(),
            last_reply: "done".into(),
            message_index: Some(1),
            score: 5.0,
        };
        app.search.apply_result(SearchResult {
            hits: vec![
                hit(Store::Personal, "sess-live", "Live task"),
                hit(Store::Work, "sess-work", "Work archived"),
                hit(Store::Personal, "sess-none", "Untracked"),
            ],
            errors: Vec::new(),
        });

        // pick() resolves the mapped live task in Search.
        assert_eq!(app.pick(), format!("task:{}/s1/w-live", hex("mac")));

        // ctrl-b opens the work-items float directly on the mapped task in Search.
        app.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert!(app.items.is_some());
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.items.is_none());

        // ctrl-e opens the switch-harness float directly on the mapped task in Search.
        app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
        assert!(app.harness.is_some());
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.harness.is_none());

        // Move to ended work task: pick() is `resume:...`, ctrl-e opens, ctrl-h explains work refusal.
        app.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.pick(), format!("resume:{}/s1/w-old", hex("mac")));
        app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
        assert!(app.harness.is_some());
        app.key(KeyEvent::from(KeyCode::Esc));
        app.key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL));
        assert!(app.move_host.is_none());
        assert!(
            app.note
                .as_ref()
                .is_some_and(|n| n.is_error() && n.text.contains("atuin-work"))
        );

        // Move to untracked thread: pick() is empty and ctrl-b toasts an error.
        app.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.pick(), "");
        app.note = None;
        app.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert!(app.items.is_none());
        assert!(app.note.as_ref().is_some_and(Toast::is_error));
    }

    #[test]
    fn toast_floats_without_blocking_footer_hints_and_dismisses_on_esc() {
        let mut app = inbox();
        app.note = Some(Toast::info(
            "archived marvin/18-48-58-png-what-does-this-gap-indicate (merged)",
        ));
        let mut terminal = Terminal::new(TestBackend::new(110, 24)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let row = |y: u16| -> String { (0..110).map(|x| buf[(x, y)].symbol()).collect() };
        let screen: String = (0..24).map(row).collect::<Vec<_>>().join("\n");
        let footer = row(23);

        // Footer keybind hints stay visible while the toast floats in the top-right.
        assert!(
            footer.contains("⌘1-5 views") && footer.contains("? keys"),
            "{footer}"
        );
        assert!(!footer.contains("archived marvin"), "{footer}");
        assert!(screen.contains("✓ Notice"), "{screen}");
        assert!(screen.contains("esc dismiss"), "{screen}");
        assert!(
            screen.contains("archived")
                && screen.contains("marvin/18-48-58-png-what-does-this-gap-indicate"),
            "{screen}"
        );

        // Plain Escape dismisses an info/error toast.
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.note.is_none());

        // Progress toasts stay visible through Escape and don't show a dismiss hint.
        app.note = Some(Toast::progress("Archiving demo on mac…"));
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let screen: String = (0..24)
            .map(|y| (0..110).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen.contains("Working"), "{screen}");
        assert!(!screen.contains("esc dismiss"), "{screen}");
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.note.is_some());

        // Expired toasts drop on `expire_note`.
        app.note = Some(Toast::new(
            "old notice",
            toast::Kind::Info,
            Instant::now().checked_sub(toast::INFO_TTL).unwrap(),
        ));
        app.expire_note();
        assert!(app.note.is_none());
    }

    #[test]
    fn alert_pastes_show_error_toast_once_per_id_and_skip_quick_mode() {
        let mut app = inbox();
        app.paste(&format!(
            "{}alert\n1\tclaude autoname failed (used pi): 503",
            protocol::DATA
        ));
        let note = app.note.as_ref().expect("alert sets error toast");
        assert!(note.is_error());
        assert_eq!(note.text, "claude autoname failed (used pi): 503");

        // Dismissing and receiving the same snapshot again doesn't re-pop it.
        app.note = None;
        app.paste(&format!(
            "{}alert\n1\tclaude autoname failed (used pi): 503",
            protocol::DATA
        ));
        assert!(app.note.is_none());

        // A newer alert id shows again.
        app.paste(&format!("{}alert\n2\tsecond failure", protocol::DATA));
        assert_eq!(app.note.as_ref().unwrap().text, "second failure");

        // Quick jump float ignores server alerts.
        let mut quick = inbox();
        quick.quick = true;
        quick.paste(&format!("{}alert\n3\tignored", protocol::DATA));
        assert!(quick.note.is_none());
    }

    #[test]
    fn active_deployment_layer_escalates_archive_and_warns_prominently() {
        let mut app = inbox();
        app.paste(&format!(
            r#"{}tasks
[{{"host":"omarchy","session_id":"","window_id":"orphan:omarchy:/r/.worktrees/ha",
   "project":"system-config","name":"home-assistant-skill","branch":"feature/home-assistant-skill",
   "worktree":"/r/.worktrees/ha","repo":"/r","ended_at":10,"ended_reason":"orphaned",
   "worktree_left":true,"dirty_count":0,"branch_merged":"merged",
   "active_layer":"feature/home-assistant-skill"}}]"#,
            protocol::DATA
        ));
        assert!(!app.tasks[0].safe(), "active layer task is never safe");
        // Highlight the orphan row directly (ctrl-j wrapping skips the Orphans bottom group).
        app.selected = app.rows.iter().position(|&i| i == Item::Task(0));
        assert!(
            app.selected_task().is_some(),
            "orphan row should be listed in Inbox: {:?}",
            app.rows
        );
        // Verify the row renders the prominent active-layer badge.
        let mut terminal = Terminal::new(TestBackend::new(120, 20)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let screen: String = (0..20)
            .map(|y| (0..120).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen.contains("⚠ layer"), "{screen}");

        // First ctrl-x arms Archive, which asks instead of archiving directly.
        app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        assert!(app.armed == Armed::Archive);
        assert!(app.pick().starts_with("ask:"), "{}", app.pick());
        let first_footer: String = app
            .armed_task_spans(&app.tasks[0])
            .into_iter()
            .map(|s| s.content.into_owned())
            .collect();
        assert!(
            first_footer.contains("LIVE LAYER on omarchy: feature/home-assistant-skill"),
            "{first_footer}"
        );

        // Second ctrl-x escalates to Armed::Force with prominent warning.
        app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        assert!(app.armed == Armed::Force);
        assert!(app.pick().starts_with("force-archive:"), "{}", app.pick());
        let force_footer: String = app
            .armed_task_spans(&app.tasks[0])
            .into_iter()
            .map(|s| s.content.into_owned())
            .collect();
        assert!(
            force_footer.contains("Are you sure?")
                && force_footer.contains("LIVE layer feature/home-assistant-skill on omarchy"),
            "{force_footer}"
        );

        // With both dirty files and an active layer, force warning names both.
        app.tasks[0].dirty = 1;
        app.tasks[0].dirty_files = vec!["flake.nix".into()];
        let both_footer: String = app
            .armed_task_spans(&app.tasks[0])
            .into_iter()
            .map(|s| s.content.into_owned())
            .collect();
        assert!(
            both_footer.contains("flake.nix")
                && both_footer.contains("LIVE layer feature/home-assistant-skill on omarchy"),
            "{both_footer}"
        );
    }

    #[test]
    fn open_linked_cards_require_archive_confirmation_and_list_cards() {
        let mut app = inbox();
        app.paste(&format!(
            r#"{}tasks
[{{"host":"omarchy","session_id":"s1","window_id":"w-open",
   "project":"switchyard","name":"card-open","branch":"feature/card-open",
   "worktree":"/r/.worktrees/card-open","repo":"/r",
   "dirty_count":0,"branch_merged":"merged",
   "links":[{{"kind":"card","system":"fizzy","ref":"1414","url":"https://app.fizzy.do/6284043/cards/1414","title":"stop_task: refuse or warn","state":"open"}}]}},
 {{"host":"omarchy","session_id":"s1","window_id":"w-closed",
   "project":"switchyard","name":"card-closed","branch":"feature/card-closed",
   "worktree":"/r/.worktrees/card-closed","repo":"/r",
   "dirty_count":0,"branch_merged":"merged",
   "links":[{{"kind":"card","system":"fizzy","ref":"1684","url":"https://app.fizzy.do/6284043/cards/1684","title":"Done card","state":"closed"}}]}},
 {{"host":"omarchy","session_id":"s1","window_id":"w-unknown",
   "project":"switchyard","name":"card-unknown","branch":"feature/card-unknown",
   "worktree":"/r/.worktrees/card-unknown","repo":"/r",
   "dirty_count":0,"branch_merged":"merged",
   "links":[{{"kind":"card","system":"fizzy","ref":"1683","url":"https://app.fizzy.do/6284043/cards/1683","title":"Unverified card"}}]}}]"#,
            protocol::DATA
        ));

        // Merged branch with an open card is NOT safe and requires confirmation.
        assert!(!app.tasks[0].safe(), "open linked card makes task unsafe");
        assert!(app.tasks[0].archive_warning());
        assert!(!app.tasks[0].archive_needs_force());
        // Closed card needs no extra confirmation and counts as safe.
        assert!(app.tasks[1].safe());
        assert!(!app.tasks[1].archive_warning());
        // Unverified card also requires confirmation.
        assert!(!app.tasks[2].safe());
        assert!(app.tasks[2].archive_warning());

        let ctrl_x = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL);

        // Select the open-card task: first ctrl-x asks and lists the open card.
        app.selected = app.rows.iter().position(|&i| i == Item::Task(0));
        app.key(ctrl_x);
        assert!(app.armed == Armed::Archive);
        assert!(app.pick().starts_with("ask:"), "{}", app.pick());
        let first: String = app
            .armed_task_spans(&app.tasks[0])
            .into_iter()
            .map(|s| s.content.into_owned())
            .collect();
        assert!(
            first.contains("open card: #1414 \"stop_task: refuse or warn\""),
            "{first}"
        );

        // Second ctrl-x escalates to Armed::Force and dispatches archive-open-cards
        // (not force-archive, so uncommitted changes are still protected).
        app.key(ctrl_x);
        assert!(app.armed == Armed::Force);
        assert!(
            app.pick().starts_with("archive-open-cards:"),
            "{}",
            app.pick()
        );
        let second: String = app
            .armed_task_spans(&app.tasks[0])
            .into_iter()
            .map(|s| s.content.into_owned())
            .collect();
        assert!(
            second.contains("Are you sure?")
                && second.contains("leaves open card #1414 \"stop_task: refuse or warn\""),
            "{second}"
        );

        // When also dirty, confirmation names both and dispatches force-archive.
        app.tasks[0].dirty = 1;
        app.tasks[0].dirty_files = vec!["src/lib.rs".into()];
        assert!(app.pick().starts_with("force-archive:"), "{}", app.pick());
        let dirty_both: String = app
            .armed_task_spans(&app.tasks[0])
            .into_iter()
            .map(|s| s.content.into_owned())
            .collect();
        assert!(
            dirty_both.contains("throws away src/lib.rs")
                && dirty_both.contains("leaves open card #1414"),
            "{dirty_both}"
        );

        // Closed-card task archives in one confirmation without asking twice.
        app.armed = Armed::No;
        app.selected = app.rows.iter().position(|&i| i == Item::Task(1));
        app.key(ctrl_x);
        assert!(app.armed == Armed::Archive);
        assert!(app.pick().starts_with("archive:"), "{}", app.pick());

        // Unverified card labels itself as unverified and escalates to archive-open-cards.
        app.armed = Armed::No;
        app.selected = app.rows.iter().position(|&i| i == Item::Task(2));
        app.key(ctrl_x);
        let unverified: String = app
            .armed_task_spans(&app.tasks[2])
            .into_iter()
            .map(|s| s.content.into_owned())
            .collect();
        assert!(
            unverified.contains("unverified card: #1683 \"Unverified card\""),
            "{unverified}"
        );
        app.key(ctrl_x);
        assert!(
            app.pick().starts_with("archive-open-cards:"),
            "{}",
            app.pick()
        );
    }

    #[test]
    fn preview_header_shows_confident_triage_badge_and_archive_stays_full_list() {
        use ratatui::{Terminal, backend::TestBackend};

        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.now = 1_700_000_600;
        app.paste(&format!(
            "{}rows\nS\t-\tomarchy\ts1\tswitchyard\nT\tw1\tdone\tactive-tab\t~/repo\n",
            protocol::DATA
        ));
        app.paste(&format!(
            r#"{}tasks
[{{"host":"omarchy","session_id":"s1","window_id":"w1",
   "project":"switchyard","name":"active-tab","branch":"feature/active",
   "worktree":"/r","repo":"/r","status":"done","ended_at":null,
   "triage":{{"label":"ready_to_wrap","top_prob":0.94,"confidence":0.8,
              "probabilities":{{"ready_to_wrap":0.94}},"threshold":0.75,
              "confident":true,"model":"@cf/cloudflare/clef-flash","generated_at":1700000550}}}},
 {{"host":"omarchy","session_id":"s2","window_id":"w-newest",
   "project":"notes","name":"newest-ended","branch":"feature/newest",
   "worktree":"/r1","repo":"/r","ended_at":1700000540,"ended_reason":"archived"}},
 {{"host":"omarchy","session_id":"s3","window_id":"w-older",
   "project":"switchyard","name":"older-ended","branch":"feature/older",
   "worktree":"/r2","repo":"/r","ended_at":1700000100,"ended_reason":"archived"}}]"#,
            protocol::DATA
        ));
        app.paste(&format!(
            r#"{}preview
-/s1/w1
{{"harness":"claude","entries":[{{"kind":"assistant","text":"All checks pass."}}]}}"#,
            protocol::DATA
        ));

        let render = |app: &mut App| {
            let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
            terminal.draw(|f| app.draw(f)).unwrap();
            let buf = terminal.backend().buffer();
            (0..30)
                .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };

        // 1. Inbox preview header surfaces confident Clef-flash triage badge on the rule.
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        let inbox_screen = render(&mut app);
        assert!(inbox_screen.contains("ready-to-wrap 94%"), "{inbox_screen}");

        // 2. Collapsing Inbox sidebar with ctrl-s does not hide Archive list or hijack keys.
        app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(app.expanded);
        app.set_view(View::Archive);

        let screen = render(&mut app);
        assert!(
            screen.contains("project")
                && screen.contains("newest-ended")
                && screen.contains("older-ended"),
            "Archive list should remain visible when Inbox is expanded:\n{screen}"
        );

        // Arrow keys still navigate the Archive list (not hijacked by Inbox's expanded flag).
        assert_eq!(app.selected_item(), Some(Item::Task(1)));
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.selected_item(), Some(Item::Task(2)));
        assert!(app.scrollback.is_none());

        // Switching back to Inbox preserves Inbox's expanded state.
        app.set_view(View::Inbox);
        assert!(app.expanded);
    }

    #[test]
    fn suspended_section_ctrl_f_arming_and_watchdog_indicators_render() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.now = 1_700_000_200;
        app.paste(&format!(
            "{}rows\nS\t-\tomarchy\ts1\tswitchyard\nT\tw-open\tworking\tactive\t~/dev/switchyard\n",
            protocol::DATA
        ));
        let tasks = serde_json::json!([
            {
                "host": "omarchy",
                "session_id": "s1",
                "window_id": "w-open",
                "project": "switchyard",
                "name": "active",
                "status": "working",
                "status_msg": "running tests",
                "ended_at": null,
                "watchdog": {
                    "retries": 1,
                    "max_retries": 3,
                    "last_at": 1_700_000_000,
                    "reason": "transient rate-limit/network error",
                    "exhausted": false
                }
            },
            {
                "host": "omarchy",
                "session_id": "s1",
                "window_id": "w-susp",
                "project": "switchyard",
                "name": "parked",
                "worktree": "/repo/.worktrees/parked",
                "ended_at": 1_700_000_100,
                "ended_reason": "suspended",
                "worktree_left": true,
                "suspended_note": "waiting on vendor API"
            }
        ])
        .to_string();
        app.paste(&format!("{}tasks\n{tasks}", protocol::DATA));

        // Inbox shows both the active task and the Suspended section.
        assert!(app.rows.contains(&Item::Status("suspended")));
        let open_pos = app.rows.iter().position(|&i| i == Item::Tab(0)).unwrap();
        let susp_pos = app.rows.iter().position(|&i| i == Item::Task(1)).unwrap();
        assert!(open_pos < susp_pos);

        // ctrl-f arms suspend on the open task and picks "suspend:...".
        app.selected = Some(open_pos);
        app.key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        assert!(app.armed == Armed::Suspend);
        assert!(app.pick().starts_with("suspend:"));

        // Render with armed suspend footer + watchdog indicator in detail header.
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 24)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(screen.contains("suspend switchyard/active"), "{screen}");
        assert!(screen.contains("↻1/3"), "{screen}");
        assert!(screen.contains("watchdog auto-resumed (1/3)"), "{screen}");
        assert!(screen.contains("Suspended"), "{screen}");

        // Second ctrl-f disarms suspend.
        app.key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        assert!(app.armed == Armed::No);

        // Highlighting the suspended task surfaces its note and resume hint,
        // and ctrl-f refuses to suspend it again.
        app.selected = Some(susp_pos);
        terminal.draw(|f| app.draw(f)).unwrap();
        let susp_screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            susp_screen.contains("waiting on vendor API"),
            "{susp_screen}"
        );
        assert!(
            susp_screen.contains("Suspended — press ⌘⏎ to resume"),
            "{susp_screen}"
        );
        app.key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        assert!(app.armed == Armed::No);
        assert!(
            app.note
                .as_ref()
                .is_some_and(|n| n.text.contains("already suspended"))
        );
    }

    #[test]
    fn toggling_sidebar_preserves_scrollback_position_in_transcript() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tagent\tdone\tclaude\t~/r\n");
        app.paste("rex-data:tasks\n[]");
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        // Wrapping entries that take 2 lines with the sidebar open (~75 cols)
        // and 1 line with the sidebar collapsed (~112 cols), so narrow_cursor
        // exceeds wide_len.
        let entries: Vec<_> = (0..30)
            .map(|i| {
                serde_json::json!({
                    "kind": "assistant",
                    "text": format!(
                        "ENTRY_{i:02} carries enough prose to wrap across two lines beside the sidebar yet fit on one wide line."
                    )
                })
            })
            .collect();
        app.paste(&format!(
            "rex-data:preview\n-/s/agent\n{}",
            serde_json::json!({"entries": entries})
        ));
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        let mut render = |app: &mut App| {
            terminal.draw(|f| app.draw(f)).unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
        };
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let plain = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);

        // Initial draw with sidebar open.
        let text = render(&mut app);
        assert!(app.sidebar && !app.expanded && text.contains("ENTRY_29"));

        // Enter scrollback and jump back to ENTRY_20 (well below narrow len,
        // yet its line index in narrow layout is GREATER than wide total len).
        app.key(ctrl('v'));
        for c in "?ENTRY_20\n".chars() {
            app.key(if c == '\n' {
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            } else {
                plain(c)
            });
        }
        let before = render(&mut app);
        assert!(
            before.contains("ENTRY_20") && !before.contains("ENTRY_29"),
            "{before}"
        );
        let (narrow_cursor, narrow_top, narrow_len) = {
            let sb = app.scrollback.as_ref().unwrap();
            assert!(!sb.at_bottom());
            (sb.cursor, sb.top, sb.len())
        };

        // Collapse the sidebar (ctrl-s) -> preview widens and total lines shrink.
        app.key(ctrl('s'));
        assert!(app.expanded && app.scrollback.is_some());
        let after_hide = render(&mut app);
        let (wide_cursor, wide_len) = {
            let sb = app.scrollback.as_ref().unwrap();
            (sb.cursor, sb.len())
        };
        assert!(
            narrow_cursor >= wide_len,
            "test should exercise old cursor ({narrow_cursor}) >= wide len ({wide_len}); narrow len was {narrow_len}"
        );
        assert!(
            !app.scrollback.as_ref().unwrap().at_bottom(),
            "collapsing sidebar must not jump scrollback to the bottom"
        );
        assert!(
            after_hide.contains("ENTRY_20") && !after_hide.contains("ENTRY_29"),
            "view should stay anchored on ENTRY_20 after hiding sidebar:\n{after_hide}"
        );
        let wide_lines = app.transcript_text().unwrap().0;
        assert!(
            wide_lines[wide_cursor].contains("ENTRY_20"),
            "cursor line should stay on ENTRY_20, got: {:?}",
            wide_lines[wide_cursor]
        );

        // Expand the sidebar back (ctrl-s) -> returns to the same line & viewport.
        app.key(ctrl('s'));
        assert!(!app.expanded && app.scrollback.is_some());
        let after_show = render(&mut app);
        assert!(
            after_show.contains("ENTRY_20") && !after_show.contains("ENTRY_29"),
            "{after_show}"
        );
        let sb = app.scrollback.as_ref().unwrap();
        assert_eq!(sb.cursor, narrow_cursor);
        assert_eq!(sb.top, narrow_top);
    }

    #[test]
    fn toggling_sidebar_keeps_bottom_scrollback_at_bottom_and_preserves_selection() {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tagent\tdone\tclaude\t~/r\n");
        app.paste("rex-data:tasks\n[]");
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        let entries: Vec<_> = (0..25)
            .map(|i| {
                serde_json::json!({
                    "kind": "assistant",
                    "text": format!(
                        "ITEM_{i:02} has long wrapped content so collapsing the sidebar significantly reduces total line count."
                    )
                })
            })
            .collect();
        app.paste(&format!(
            "rex-data:preview\n-/s/agent\n{}",
            serde_json::json!({"entries": entries})
        ));
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let plain = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);

        terminal.draw(|f| app.draw(f)).unwrap();
        // Bottom-following scrollback stays at the bottom across ctrl-s.
        app.key(ctrl('v'));
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(app.scrollback.as_ref().unwrap().at_bottom());
        app.key(ctrl('s'));
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(app.scrollback.as_ref().unwrap().at_bottom());
        app.key(ctrl('s'));
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(app.scrollback.as_ref().unwrap().at_bottom());

        // Linewise visual selection stays anchored on the selected entries across ctrl-s.
        for c in "?ITEM_10\n".chars() {
            app.key(if c == '\n' {
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            } else {
                plain(c)
            });
        }
        app.key(plain('V'));
        for c in "/ITEM_11\n".chars() {
            app.key(if c == '\n' {
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            } else {
                plain(c)
            });
        }
        terminal.draw(|f| app.draw(f)).unwrap();
        app.key(ctrl('s'));
        terminal.draw(|f| app.draw(f)).unwrap();
        app.key(plain('y'));
        let copied = app.copied.as_deref().unwrap_or("");
        assert!(
            copied.contains("ITEM_10") && copied.contains("ITEM_11") && !copied.contains("ITEM_12"),
            "{copied}"
        );
    }

    fn inbox_with_diff() -> App {
        let mut app = App::new((String::new(), String::new()), View::Inbox);
        app.follow = false;
        app.paste("rex-data:rows\nS\t-\tlocal\ts\tdemo\nT\tagent\tdone\tclaude\t~/r\n");
        let tasks = serde_json::json!([{
            "name": "claude",
            "host": "local",
            "session_id": "s",
            "window_id": "agent",
            "project": "demo",
            "status": "done",
            "ended_at": null
        }])
        .to_string();
        app.paste(&format!("rex-data:tasks\n{tasks}"));
        app.selected = app.rows.iter().position(|&i| i == Item::Tab(0));
        let entries: Vec<_> = (0..25)
            .map(|i| {
                serde_json::json!({
                    "kind": "assistant",
                    "text": format!(
                        "REPLY_{i:02} wraps across multiple lines in the narrow sidebar layout for reply-box scroll tests."
                    )
                })
            })
            .collect();
        app.paste(&format!(
            "rex-data:preview\n-/s/agent\n{}",
            serde_json::json!({"entries": entries})
        ));
        let mut patch = String::from(
            "diff --git a/src/lib.rs b/src/lib.rs\nindex 1..2 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,30 +1,30 @@\n",
        );
        for i in 0..30 {
            use std::fmt::Write as _;
            let _ = writeln!(
                patch,
                "+let diff_marker_{i:02} = \"a_very_long_diff_line_that_wraps_when_the_inbox_sidebar_is_open_on_the_left\";"
            );
        }
        let changes = serde_json::json!({
            "base": "main",
            "branch": "feature/x",
            "dirty": 0,
            "commits": [],
            "files": [{"path": "src/lib.rs", "added": 30, "removed": 0, "binary": false, "untracked": false}],
            "patch": patch,
            "truncated": false
        });
        app.paste(&format!("rex-data:changes\n-/s/agent\n{changes}"));
        app
    }

    #[test]
    fn toggling_sidebar_preserves_scrollback_in_diff_and_reply_scroll() {
        let mut app = inbox_with_diff();
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        let mut render = |app: &mut App| {
            terminal.draw(|f| app.draw(f)).unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
        };
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let plain = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);

        // 1. Reply-box non-scrollback scroll (PageUp) preserves content across ctrl-s.
        render(&mut app);
        app.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        for _ in 0..4 {
            app.key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE));
        }
        let before_reply = render(&mut app);
        assert!(app.scroll.0 > 0 && !before_reply.contains("REPLY_24"));
        app.key(ctrl('s'));
        let after_reply = render(&mut app);
        assert!(
            app.scroll.0 > 0 && !after_reply.contains("REPLY_24"),
            "reply scroll should not jump to bottom on ctrl-s:\n{after_reply}"
        );
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.key(ctrl('s'));
        render(&mut app);

        // 2. Diff lens scrollback preserves content across ctrl-s.
        app.key(ctrl('l'));
        assert_eq!(app.lens, changes::Lens::Diff);
        render(&mut app);
        app.key(ctrl('v'));
        for c in "?diff_marker_18\n".chars() {
            app.key(if c == '\n' {
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            } else {
                plain(c)
            });
        }
        render(&mut app);
        let diff_narrow_cursor = app.scrollback.as_ref().unwrap().cursor;
        app.key(ctrl('s'));
        let diff_after = render(&mut app);
        let diff_sb = app.scrollback.as_ref().unwrap();
        assert!(
            !diff_sb.at_bottom() && diff_after.contains("diff_marker_18"),
            "diff scrollback jumped (old cursor {diff_narrow_cursor}, new cursor {}/{})\n{diff_after}",
            diff_sb.cursor,
            diff_sb.len()
        );
    }

    #[test]
    fn archive_nests_and_folds_spawned_children_with_compact_badge() {
        let mut app = App::new((String::new(), String::new()), View::Archive);
        app.follow = false;
        app.now = 1_000;
        app.deliver(|app| {
            app.tasks = parse_tasks(
                &serde_json::json!([
                    {"session_id":"s", "window_id":"w-prim", "project":"marvin", "name":"primary-session",
                     "host":"omarchy", "ended_at":500, "ended_reason":"merged", "status":"done"},
                    {"session_id":"s", "window_id":"w-kid1", "project":"marvin", "name":"same-proj-kid",
                     "parent_window":"w-prim", "host":"omarchy", "ended_at":480, "ended_reason":"archived", "status":"blocked"},
                    {"session_id":"s", "window_id":"w-kid2", "project":"system-config", "name":"cross-proj-kid",
                     "parent_window":"w-prim", "host":"omarchy", "ended_at":490, "ended_reason":"merged", "status":"error"},
                    {"session_id":"s", "window_id":"w-grand", "project":"system-config", "name":"grandkid",
                     "parent_window":"w-kid2", "host":"omarchy", "ended_at":485, "ended_reason":"archived"},
                    {"session_id":"s", "window_id":"w-solo", "project":"switchyard", "name":"solo-session",
                     "host":"m4-mbp", "ended_at":400, "ended_reason":"archived"}
                ])
                .to_string(),
            )
            .unwrap();
            app.tasks_load = Tasks::Ready;
        });

        // Default Archive view hides spawned children (primary sessions only).
        assert!(app.primary_only);
        assert_eq!(app.rows, vec![Item::Task(0), Item::Task(4)]);
        assert!(app.folds.is_empty());

        // Toggling ctrl-s reveals spawned children, folded under their ended parent.
        app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(!app.primary_only);
        assert_eq!(app.rows, vec![Item::Task(0), Item::Task(4)]);
        assert_eq!(app.folds.get(&Item::Task(0)), Some(&Fold::count(false, 3)));

        let render = |app: &mut App| {
            let mut terminal = Terminal::new(TestBackend::new(110, 10)).unwrap();
            terminal.draw(|f| app.draw_list(f, f.area())).unwrap();
            let buf = terminal.backend().buffer();
            (0..buf.area.height)
                .map(|y| {
                    (0..buf.area.width)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        // Compact ended count (▸3), not live blocked/error urgency icons.
        let folded = render(&mut app);
        assert!(folded.contains("primary-session ▸3"), "{folded}");
        assert!(
            !folded.contains("● 1") && !folded.contains("✗ 1"),
            "Archive fold badge should not show live urgency breakdown:\n{folded}"
        );

        // Right unfolds direct children (newest first), keeping grandchildren folded.
        app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(
            app.rows,
            vec![Item::Task(0), Item::Task(2), Item::Task(1), Item::Task(4)]
        );
        let unfolded = render(&mut app);
        assert!(unfolded.contains("primary-session ▾3"), "{unfolded}");
        assert!(unfolded.contains("├╴cross-proj-kid ▸1"), "{unfolded}");
        assert!(unfolded.contains("╰╴same-proj-kid"), "{unfolded}");

        // Right on an unfolded parent moves onto its first child; Left folds back onto parent.
        app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.selected_item(), Some(Item::Task(2)));
        app.key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.rows, vec![Item::Task(0), Item::Task(4)]);
        assert_eq!(app.selected_item(), Some(Item::Task(0)));

        // Searching finds a folded child directly and shows its unnested origin hint.
        app.query = "same-proj-kid".into();
        app.refilter();
        assert_eq!(app.rows, vec![Item::Task(1)]);
        let searched = render(&mut app);
        assert!(
            searched.contains("↳ same-proj-kid") && searched.contains("← primary-session"),
            "{searched}"
        );
    }

    #[test]
    fn archive_unnested_spawned_rows_show_origin_and_ctrl_s_filters_primary_only() {
        let mut app = App::new((String::new(), String::new()), View::Archive);
        app.follow = false;
        app.now = 1_000;
        app.deliver(|app| {
            app.tasks = parse_tasks(
                &serde_json::json!([
                    {"session_id":"s", "window_id":"w-open", "project":"marvin", "name":"live-parent",
                     "host":"omarchy", "status":"working"},
                    {"session_id":"s", "window_id":"w-ended-p", "project":"marvin", "name":"ended-parent",
                     "host":"omarchy", "ended_at":600, "ended_reason":"merged"},
                    {"session_id":"s", "window_id":"w-from-open", "project":"marvin", "name":"child-of-open",
                     "parent_window":"w-open", "host":"omarchy", "ended_at":550, "ended_reason":"archived"},
                    {"session_id":"s", "window_id":"w-cross", "project":"system-config", "name":"relock-child",
                     "parent_window":"w-ended-p", "host":"omarchy", "ended_at":540, "ended_reason":"merged"},
                    {"session_id":"s", "window_id":"w-cb", "project":"system-config", "name":"callback-child",
                     "parent_url":"http://127.0.0.1/cb", "parent_label":"Marvin #42", "host":"omarchy",
                     "ended_at":530, "ended_reason":"archived"},
                    {"session_id":"s", "window_id":"w-untracked", "project":"system-config", "name":"orphan-parent-child",
                     "parent_window":"w-gone", "host":"omarchy", "ended_at":520, "ended_reason":"archived"},
                    {"session_id":"s", "window_id":"w-sc-prim", "project":"system-config", "name":"sc-primary",
                     "host":"omarchy", "ended_at":510, "ended_reason":"merged"}
                ])
                .to_string(),
            )
            .unwrap();
            app.tasks_load = Tasks::Ready;
        });

        let render_full = |app: &mut App| {
            let mut terminal = Terminal::new(TestBackend::new(120, 14)).unwrap();
            terminal.draw(|f| app.draw(f)).unwrap();
            let buf = terminal.backend().buffer().clone();
            let text = (0..buf.area.height)
                .map(|y| {
                    (0..buf.area.width)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            (buf, text)
        };

        // Archive defaults to primary sessions only: spawned rows are hidden, no
        // non-default filter chip is shown, and the footer offers `⌃S all`.
        assert!(app.primary_only && !app.expanded);
        assert_eq!(app.rows, vec![Item::Task(1), Item::Task(6)]);
        let (_, default_screen) = render_full(&mut app);
        assert!(
            !default_screen.contains("child-of-open"),
            "{default_screen}"
        );
        assert!(!default_screen.contains("with spawned"), "{default_screen}");
        assert!(default_screen.contains("⌃S all"), "{default_screen}");

        // ctrl-s reveals spawned tasks without toggling Inbox's expanded, shows
        // the `with spawned` chip, and flips the footer hint to `⌃S primary`.
        app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(!app.primary_only && !app.expanded);

        // Filter to system-config: relock-child's parent is in marvin, so all three
        // spawned tasks are unnested and carry `↳ ` + their respective origin hints.
        app.project = Some("system-config".into());
        app.refilter();
        // Highlight sc-primary so unselected spawned rows can be checked for muted fg.
        app.selected = app.rows.iter().position(|&i| i == Item::Task(6));
        let (buf, screen) = render_full(&mut app);
        assert!(
            screen.contains("↳ relock-child") && screen.contains("← marvin/ended-parent"),
            "{screen}"
        );
        assert!(
            screen.contains("↳ callback-child") && screen.contains("← Marvin #42"),
            "{screen}"
        );
        assert!(
            screen.contains("↳ orphan-parent-child") && screen.contains("spawned"),
            "{screen}"
        );
        // Unselected spawned name uses p.subtle while unselected primary uses p.text.
        let fg_of = |buf: &ratatui::buffer::Buffer, needle: &str| {
            for y in 0..buf.area.height {
                let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
                if let Some(byte) = row.find(needle) {
                    let x = u16::try_from(row[..byte].chars().count()).unwrap();
                    return buf[(x, y)].fg;
                }
            }
            panic!("missing {needle}");
        };
        assert_eq!(fg_of(&buf, "relock-child"), app.p.subtle);
        app.selected = Some(0);
        let (buf2, _) = render_full(&mut app);
        assert_eq!(fg_of(&buf2, "sc-primary"), app.p.text);

        // Unfiltered view also shows child whose parent is still open in Inbox.
        app.project = None;
        app.refilter();
        let (_, all_screen) = render_full(&mut app);
        assert!(
            all_screen.contains("↳ child-of-open") && all_screen.contains("← live-parent"),
            "{all_screen}"
        );
        assert!(all_screen.contains("with spawned"), "{all_screen}");
        assert!(all_screen.contains("⌃S primary"), "{all_screen}");

        // ctrl-s again returns to primary sessions only.
        app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(app.primary_only && !app.expanded);
        assert_eq!(app.rows, vec![Item::Task(1), Item::Task(6)]);

        // Jumping from Search to a spawned child clears primary_only and unfolds its parent.
        app.focus_task_from_search(3);
        assert!(!app.primary_only);
        assert_eq!(app.selected_item(), Some(Item::Task(3)));
        assert!(app.tree.contains_key(&Item::Task(3)));
    }

    #[test]
    fn archive_empty_state_mentions_spawned_toggle_only_when_spawned_tasks_exist() {
        let render = |app: &mut App| {
            let mut terminal = Terminal::new(TestBackend::new(90, 12)).unwrap();
            terminal.draw(|f| app.draw(f)).unwrap();
            let buf = terminal.backend().buffer();
            (0..buf.area.height)
                .map(|y| {
                    (0..buf.area.width)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let mut empty = App::new((String::new(), String::new()), View::Archive);
        empty.tasks_load = Tasks::Ready;
        empty.refilter();
        let screen = render(&mut empty);
        assert!(screen.contains("No ended tasks"), "{screen}");
        assert!(!screen.contains("No ended primary sessions"), "{screen}");

        let mut spawned_only = App::new((String::new(), String::new()), View::Archive);
        spawned_only.deliver(|app| {
            app.tasks = parse_tasks(
                &serde_json::json!([
                    {"session_id":"s", "window_id":"w-kid", "project":"marvin", "name":"kid",
                     "parent_window":"w-open", "host":"omarchy", "ended_at":500, "ended_reason":"archived"}
                ])
                .to_string(),
            )
            .unwrap();
            app.tasks_load = Tasks::Ready;
        });
        let screen = render(&mut spawned_only);
        assert!(screen.contains("No ended primary sessions"), "{screen}");
        assert!(screen.contains("⌃S shows spawned tasks"), "{screen}");
    }
}
