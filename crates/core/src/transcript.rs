//! What an agent has been saying: the end of its session log, for the
//! tab picker's preview.
//!
//! `fetch` runs on the config host for a tab (host, session, window). It
//! takes what the task registry says of the tab's task (profile, harness,
//! worktree, agent session) and asks the tab's Rex server for its agent
//! pane (`PANE_SCRIPT`: the reporting program, its process ID and the pane's
//! directory), then reads the log on the agent's host: here, or there with
//! `switchyard transcript --local` over SSH. Either is enough: a tab with no
//! task goes by its pane, and a task whose agent has exited by the registry.
//!
//! `local` finds the log the way each harness keeps it:
//!
//! - Claude writes `CONFIG/sessions/PID.json` for each running agent, naming
//!   its current session (which changes on /clear); failing that, the
//!   task's agent session, then the newest session for the directory.
//! - Pi: the newest session for the directory, which follows /new.
//! - Antigravity (`agy`): on Linux, the conversation open in the running
//!   agent's `/proc/<pid>/fd` (`presence/<id>.lock` primary,
//!   `conversations/<id>.db` secondary); when `/proc/<pid>/fd` is unavailable
//!   (non-Linux or exited process), `agent_session` then the conversation it
//!   last used in the directory. Its log is
//!   `brain/ID/.system_generated/logs/transcript_full.jsonl`.
//!
//! It reads only the end of the log and returns its last messages, tool
//! calls and questions as `{harness, entries: [{kind, text}], tokens, model}`,
//! where kind is `user`, `notice`, `assistant`, `tool` or `ask` and tokens is the
//! context the agent's last turn used and model the model it ran on (each
//! absent when the log doesn't say), `log`, the log's path on the agent's
//! host, and `wake: {at, reason}` when a Claude
//! agent is waiting on a timer or background job to resume it, `at` 0 when
//! its time isn't known (see `wake`), and `title` when a Claude session
//! has one of its own (see `title`); or `{error}`. `fetch` adds
//! `agent: {host, profile, harness, dir}` once it knows them, and
//! `suggestion` when an idle Claude agent's screen shows the prompt it
//! suggests next (see `suggestion`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// One verification command observed in an agent's session log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRun {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed: Option<bool>,
}

/// One question from an interactive agent prompt (`agy`'s `ask_question`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptQuestion {
    pub question: String,
    pub options: Vec<String>,
    #[serde(default)]
    pub multi_select: bool,
}

use crate::rex::{host_bash, local_label, rex_json, sh_quote};
use crate::sessions::{agy_conversation_for_pid, newest_session_here, session_dir};
use crate::tasks::{in_window, load_tasks, rfc3339_secs};

/// How much of the end of a log to read.
const TAIL: u64 = 2 * 1024 * 1024;
/// How many entries to return, and the longest text of one (in characters).
const ENTRIES: usize = 150;
const TEXT: usize = 64 * 1024;
/// The most text a transcript carries all told.
const BYTES: usize = 256 * 1024;

/// A tab's agent pane, run as `rex [-S HOST] do -e SCRIPT --json --args
/// '{"session":ID,"window":ID}'`: the tiled pane with the most urgent
/// program status, as `host_rows.lua` picks a tab's, with its block, status,
/// status kind, program, that program's process ID and the foreground
/// process's directory; `{}` when no pane reports one. With `"screen":true` in
/// the args, an idle or done pane also gives the end of its screen as escape
/// sequences (`screen`), for `suggestion`, and a blocked pane (unless it is
/// waiting on a credential) gives the end of its plain screen (`screen`), for
/// answering `agy`'s `ask_question` prompt or the menu of another agent's
/// prompt (see `screen_menu`). `window` may be a task's own pane (see
/// `panes`), which is then the only one looked at.
const PANE_SCRIPT: &str = r#"
local T = "com.superlogical.terminal"
local urgency = { idle = 1, done = 2, working = 3, error = 4, blocked = 5 }
local sid, wid = rex.args.session, rex.args.window
local SCREEN_TAIL = 16384
local _, err = rex.session.attach{ session_id = sid }
if err ~= nil then error(tostring(err), 0) end
local view = rex.session.view{ session_id = sid }
local pane = wid:match("^block:") ~= nil
local function holds(w)
  for _, l in ipairs(pane and w.layers or {}) do
    for _, b in ipairs(l.blocks or {}) do
      if b.block_id == wid then return true end
    end
  end
end
for _, w in ipairs((view and view.windows) or {}) do
  if w.window_id == wid or holds(w) then
    local best, rank
    for _, l in ipairs(w.layers or {}) do
      if pane or l.kind == "tiled" then
        for _, b in ipairs(l.blocks or {}) do
          local st = (not pane or b.block_id == wid) and rex.block.call(T, "program_status", { session_id = sid, block_id = b.block_id })
          for _, raw in ipairs((st and st.records) or {}) do
            local r = normalize_status(raw)
            local u = urgency[r.state] or 0.5
            if rank == nil or u > rank then best, rank = { block = b.block_id, record = r }, u end
          end
        end
      end
    end
    if best == nil then return {} end
    local proc = rex.block.call(T, "process", { session_id = sid, block_id = best.block }) or {}
    local fg = proc.foreground or proc.child or {}
    local r = best.record
    local screen
    local fmt = nil
    if rex.args.screen then
      if r.state == "idle" or r.state == "done" then
        fmt = "vt"
      elseif r.state == "blocked" and r.kind ~= "auth" then
        fmt = "text"
      end
    end
    if fmt ~= nil then
      -- The end of the screen: the total length first, then only its last bytes.
      local head = rex.block.call(T, "format", { session_id = sid, block_id = best.block,
        format = fmt, unwrap = true, max_bytes = 1 })
      if head and head.id and head.total then
        local tail = rex.block.call(T, "blob_read", { session_id = sid, block_id = best.block,
          id = head.id, offset = math.max(0, head.total - SCREEN_TAIL) })
        screen = tail and tail.data
      elseif head then
        screen = head.content
      end
    end
    return { block = best.block, state = r.state or "", kind = r.kind or "",
      msg = r.msg or "", app = r.effective_app or r.app or "",
      pid = (r.owner and r.owner.pid) or fg.pid or 0, cwd = fg.cwd or "", screen = screen }
  end
end
error("tab not found", 0)
"#;

/// The agent pane of a tab on `host` (see `PANE_SCRIPT`).
///
/// # Errors
///
/// Fails when Rex can't run the lookup or the tab isn't found.
pub fn agent_pane(host: &str, session: &str, window: &str) -> Result<Value, String> {
    pane_lookup(host, session, window, false)
}

/// The agent pane of a tab on `host`, including the tail of its screen when
/// idle/done (`vt`) or blocked on a prompt other than a credential (`text`).
///
/// # Errors
///
/// Fails when Rex can't run the lookup or the tab isn't found.
pub fn pane_with_screen(host: &str, session: &str, window: &str) -> Result<Value, String> {
    pane_lookup(host, session, window, true)
}

fn pane_lookup(host: &str, session: &str, window: &str, screen: bool) -> Result<Value, String> {
    let args = json!({ "session": session, "window": window, "screen": screen }).to_string();
    let script = format!("{}{PANE_SCRIPT}", crate::rex::NORMALIZE_STATUS_LUA);
    rex_json(host, &["do", "-e", &script, "--json", "--args", &args])
}

/// The menu of a prompt an agent is blocked on, read from the end of its
/// plain screen, as Claude Code draws a permission or trust prompt: the
/// options sit together below the last full-width `─` rule, the highlighted
/// one marked `❯`, each optionally numbered (`1. Yes`), with wrapped or
/// described options indented further. The text between the rule and the
/// options (the tool, its command, the question) becomes the question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenMenu {
    pub question: String,
    pub options: Vec<String>,
    /// The highlighted option.
    pub cursor: usize,
}

/// The cursor marker Claude Code draws on a menu's highlighted option.
const MENU_CURSOR: char = '\u{276f}';

/// How many lines of context above a menu its question keeps.
const MENU_CONTEXT: usize = 12;

/// The menu at the end of a blocked agent's plain `screen` (see
/// `ScreenMenu`); `None` when it shows no menu of two or more options.
#[must_use]
pub fn screen_menu(screen: &str) -> Option<ScreenMenu> {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let is_rule = |l: &str| l.chars().count() >= 10 && l.chars().all(|c| c == '\u{2500}');
    let top = lines.iter().rposition(|l| is_rule(l)).map_or(0, |i| i + 1);
    let region = &lines[top..];
    let indent = |l: &str| l.chars().take_while(|c| *c == ' ').count();
    // The highlighted option, and the column its text starts in.
    let (at, col) = region.iter().enumerate().rev().find_map(|(i, l)| {
        let rest = l.trim_start().strip_prefix(MENU_CURSOR)?;
        let gap = rest.chars().take_while(|c| *c == ' ').count();
        (gap > 0 && !rest.trim().is_empty()).then(|| (i, indent(l) + 1 + gap))
    })?;
    let fits = |l: &str| !l.trim().is_empty() && indent(l) >= col;
    let mut start = at;
    while start > 0 && fits(region[start - 1]) {
        start -= 1;
    }
    let mut end = at + 1;
    while end < region.len() && fits(region[end]) {
        end += 1;
    }
    let mut options: Vec<String> = Vec::new();
    let mut cursor = None;
    for (i, l) in region.iter().enumerate().take(end).skip(start) {
        let (text, here) = if i == at {
            let rest = l.trim_start().strip_prefix(MENU_CURSOR).unwrap_or(l);
            (rest.trim(), true)
        } else {
            (l.trim(), false)
        };
        if i == at || indent(l) == col {
            if here {
                cursor = Some(options.len());
            }
            options.push(text.to_string());
        } else if let Some(last) = options.last_mut() {
            last.push(' ');
            last.push_str(text);
        }
    }
    if options.len() < 2 {
        return None;
    }
    // Numbered options (`1. Yes`) lose their numbers: the card numbers them.
    let numbered: Option<Vec<String>> = options
        .iter()
        .enumerate()
        .map(|(n, o)| {
            o.strip_prefix(&format!("{}. ", n + 1))
                .map(|t| t.trim().to_string())
        })
        .collect();
    let options = numbered.unwrap_or(options);
    // Claude's tips (`Tip: …`, wrapped onto lines starting lower case) and
    // its dashed rules around a command aren't part of the question.
    let mut context: Vec<&str> = Vec::new();
    let mut tip = false;
    for l in region[..start].iter().map(|l| l.trim()) {
        tip = l.starts_with("Tip:") || (tip && l.starts_with(char::is_lowercase));
        if !tip && !l.is_empty() && !l.chars().all(|c| "\u{254c}\u{2500}".contains(c)) {
            context.push(l);
        }
    }
    let question = context[context.len().saturating_sub(MENU_CONTEXT)..].join("\n");
    Some(ScreenMenu {
        question,
        options,
        cursor: cursor?,
    })
}

/// The question card's view of `menu` on `pane`: its question falls back to
/// the status message the agent gave for blocking (such as `trust this
/// folder`) when the screen shows no text above the options.
fn menu_question(menu: &ScreenMenu, pane: &Value) -> PromptQuestion {
    let question = if menu.question.is_empty() {
        pane["msg"].as_str().unwrap_or("").to_string()
    } else {
        menu.question.clone()
    };
    PromptQuestion {
        question,
        options: menu.options.clone(),
        multi_select: false,
    }
}

/// The prompt Claude Code suggests next, from the end of an idle agent's
/// screen as escape sequences: the text after the input box's `❯` when all
/// of it is dim (Claude's ghost text). Claude keeps the suggestion out of
/// its log, so the screen is the only place to read it. Text typed in the
/// box isn't dim, so there is no suggestion then.
#[must_use]
pub fn suggestion(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().collect();
    let line = lines
        .iter()
        .rev()
        .take(15)
        .find_map(|l| l.split_once("\u{276f}\u{a0}").map(|(_, rest)| rest))?;
    let mut text = String::new();
    let mut dim = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    let mut params = String::new();
                    let fin = loop {
                        match chars.next() {
                            Some(c) if c.is_ascii_digit() || c == ';' || c == ':' || c == '?' => {
                                params.push(c);
                            }
                            other => break other,
                        }
                    };
                    match fin {
                        Some('m') => dim = sgr_dim(&params, dim),
                        Some('C') => {
                            let n = params.parse::<usize>().unwrap_or(1).max(1);
                            text.extend(std::iter::repeat_n(' ', n));
                        }
                        _ => {}
                    }
                }
                // OSC (titles, links): up to BEL or ST.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {}
            c if c.is_whitespace() => text.push(' '),
            _ if !dim => return None,
            c => text.push(c),
        }
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

/// Whether text is dim after the SGR sequence `params` (`ESC [ params m`),
/// from `dim` before it.
fn sgr_dim(params: &str, mut dim: bool) -> bool {
    let mut it = params.split(';');
    while let Some(p) = it.next() {
        match p {
            "" | "0" | "22" => dim = false,
            "2" => dim = true,
            // A colour's own numbers (`38;5;N`, `38;2;R;G;B`) aren't styles.
            "38" | "48" | "58" => match it.next() {
                Some("5") => {
                    it.next();
                }
                Some("2") => {
                    it.nth(2);
                }
                _ => {}
            },
            _ => {}
        }
    }
    dim
}

/// The transcript of the agent in a tab, as JSON (see the module docs).
/// `target` names the tab's host as the picker's title does: `-` for this
/// one, else the hex-encoded label.
#[must_use]
pub fn fetch(target: &str, session: &str, window: &str) -> Value {
    let host = if target == "-" {
        local_label()
    } else {
        unhex(target)
    };
    fetch_on(&host, session, window)
}

/// `fetch` for a tab on the host with Rex label `host`.
#[must_use]
pub fn fetch_on(host: &str, session: &str, window: &str) -> Value {
    if crate::server::remote_url().is_some() {
        return crate::server::remote_transcript(host, session, window)
            .unwrap_or_else(|e| json!({ "error": e }));
    }
    fetch_inner(host, session, window).unwrap_or_else(|e| json!({ "error": e }))
}

pub(crate) fn unhex(s: &str) -> String {
    let bytes: Vec<u8> = (0..s.len() / 2)
        .filter_map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn fetch_inner(host: &str, session: &str, window: &str) -> Result<Value, String> {
    let task = load_tasks().ok().and_then(|tasks| {
        tasks
            .into_iter()
            .find(|t| t["ended_at"].is_null() && in_window(t, window))
    });
    let f = |k: &str| {
        task.as_ref()
            .and_then(|t| t[k].as_str())
            .unwrap_or("")
            .to_string()
    };
    let pane = match (pane_lookup(host, session, window, true), &task) {
        (Ok(p), _) => p,
        (Err(_), Some(_)) => json!({}),
        (Err(e), None) => return Err(e),
    };
    let app = pane["app"].as_str().unwrap_or("");
    let harness = match (f("harness").as_str(), app) {
        ("", "claude-code" | "claude") => "claude".to_string(),
        ("", "pi") => "pi".to_string(),
        // Rex names Antigravity's CLI `antigravity`; tasks record `agy`.
        ("", "antigravity" | "agy") => "agy".to_string(),
        ("", "") if task.is_some() => "claude".to_string(),
        ("", "") => return Err("no agent in this tab".into()),
        ("", other) => return Err(format!("no transcript for {other}")),
        (h, _) => h.to_string(),
    };
    let dir = match f("worktree") {
        w if !w.is_empty() => w,
        _ => pane["cwd"].as_str().unwrap_or("").to_string(),
    };
    let profile = match f("profile") {
        p if !p.is_empty() => p,
        _ if dir.contains("/dev/src/amfaro") => "work".to_string(),
        _ => "personal".to_string(),
    };
    let pid = pane["pid"].as_u64().unwrap_or(0);
    let agent_session = f("agent_session");
    // Where the agent runs, for the reply box's slash commands.
    let agent = json!({ "host": host, "profile": profile, "harness": harness, "dir": dir });
    let mut v = if host == local_label() {
        local(&profile, &harness, &dir, &agent_session, pid)
    } else {
        remote(host, &profile, &harness, &dir, &agent_session, pid)
            .unwrap_or_else(|e| json!({ "error": e }))
    };
    if let Some(o) = v.as_object_mut() {
        o.insert("agent".into(), agent);
        let last_question = o.remove("last_question");
        if harness == "claude"
            && let Some(s) = pane["screen"].as_str().and_then(suggestion)
        {
            o.insert("suggestion".into(), s.into());
        }
        if harness == "agy"
            && pane["state"].as_str() == Some("blocked")
            && pane["kind"].as_str() == Some("question")
            && let Some(q) = last_question
        {
            o.insert("question".into(), q);
        }
        if harness != "agy"
            && pane["state"].as_str() == Some("blocked")
            && let Some(menu) = pane["screen"].as_str().and_then(screen_menu)
        {
            o.insert("question".into(), json!([menu_question(&menu, &pane)]));
        }
    }
    Ok(v)
}

/// `local` on `host`, over SSH.
fn remote(
    host: &str,
    profile: &str,
    harness: &str,
    dir: &str,
    agent_session: &str,
    pid: u64,
) -> Result<Value, String> {
    let script = format!(
        "switchyard transcript --local {} {} {} {} {pid}",
        sh_quote(profile),
        sh_quote(harness),
        sh_quote(dir),
        sh_quote(agent_session),
    );
    let out = host_bash(host, &script).ok_or_else(|| format!("can't reach {host}"))?;
    if !out.status.success() {
        return Err(format!(
            "no transcript reader on {host} (install matching Switchyard there)"
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|_| format!("unreadable transcript from {host}"))
}

/// The transcript of an agent on this host (see the module docs); `pid` is
/// 0 and `agent_session` empty when unknown.
#[must_use]
pub fn local(profile: &str, harness: &str, dir: &str, agent_session: &str, pid: u64) -> Value {
    let Some(path) = find(profile, harness, dir, agent_session, pid) else {
        return json!({ "error": format!("no {harness} session log for {dir}") });
    };
    match read(&path, harness, started(profile, harness, dir, pid)) {
        Ok(tail) => {
            let mut v = json!({
                "harness": harness,
                "log": path.display().to_string(),
                "entries": tail.entries.into_iter().map(|(kind, text)| json!({ "kind": kind, "text": text })).collect::<Vec<_>>(),
            });
            if let Some(t) = tail.tokens {
                v["tokens"] = json!(t);
            }
            if let Some(m) = tail.model {
                v["model"] = json!(m);
            }
            if let Some((at, reason)) = tail.wake {
                v["wake"] = json!({ "at": at, "reason": reason });
            }
            if let Some(t) = tail.title {
                v["title"] = json!(t);
            }
            if let Some(q) = tail.question {
                v["last_question"] = json!(q);
            }
            if !tail.checks.is_empty() {
                v["checks"] = json!(tail.checks);
            }
            v
        }
        Err(e) => json!({
            "error": format!("{}: {e}", path.display()),
            "log": path.display().to_string(),
        }),
    }
}

/// When the running Claude agent `pid` started (Unix seconds), from its
/// `CONFIG/sessions/PID.json`; 0 when unknown.
fn started(profile: &str, harness: &str, dir: &str, pid: u64) -> u64 {
    if harness != "claude" || pid == 0 {
        return 0;
    }
    let sessions = session_dir(profile, harness, dir);
    let Some(config) = sessions.parent().and_then(Path::parent) else {
        return 0;
    };
    std::fs::read_to_string(config.join("sessions").join(format!("{pid}.json")))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v["startedAt"].as_u64())
        .map_or(0, |ms| ms / 1000)
}

fn find(profile: &str, harness: &str, dir: &str, agent_session: &str, pid: u64) -> Option<PathBuf> {
    if harness == "agy" {
        return agy_log(profile, dir, agent_session, pid);
    }
    let sessions = session_dir(profile, harness, dir);
    let newest = || newest_log(&sessions);
    if harness == "pi" {
        return newest();
    }
    // CONFIG/projects/FLAT: the running agent's own record, under CONFIG.
    let config = sessions.parent()?.parent()?;
    let running = (pid > 0)
        .then(|| std::fs::read_to_string(config.join("sessions").join(format!("{pid}.json"))).ok())
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v["sessionId"].as_str().map(String::from));
    let named = |id: &str| -> Option<PathBuf> {
        if id.is_empty() {
            return None;
        }
        let here = sessions.join(format!("{id}.jsonl"));
        if here.is_file() {
            return Some(here);
        }
        // The agent may have started elsewhere than the directory.
        std::fs::read_dir(config.join("projects"))
            .ok()?
            .filter_map(Result::ok)
            .map(|e| e.path().join(format!("{id}.jsonl")))
            .find(|p| p.is_file())
    };
    running
        .as_deref()
        .and_then(named)
        .or_else(|| named(agent_session))
        .or_else(newest)
}

/// Antigravity's log for a tab: on Linux, from the live process's
/// `/proc/<pid>/fd` (`presence/<id>.lock` primary, `conversations/<id>.db`
/// secondary) so concurrent `agy` tabs in the same directory never collide and
/// a newly started or `/clear`ing process doesn't flash stale history from
/// `last_conversations.json`. Falls back to `agent_session` then
/// `agy_last_conversation(dir)` only when `/proc/<pid>/fd` is unavailable.
fn agy_log(profile: &str, dir: &str, agent_session: &str, pid: u64) -> Option<PathBuf> {
    let root = crate::rex::home().join(".gemini/antigravity-cli");
    agy_log_with(
        &root,
        agy_conversation_for_pid(pid),
        || newest_session_here(profile, "agy", dir),
        agent_session,
    )
}

fn agy_log_with(
    agy_root: &Path,
    fd_lookup: std::io::Result<Option<String>>,
    last_conv: impl FnOnce() -> Option<String>,
    agent_session: &str,
) -> Option<PathBuf> {
    let log_for = |id: &str| -> Option<PathBuf> {
        if id.is_empty() || id.contains('/') {
            return None;
        }
        let logs = agy_root
            .join("brain")
            .join(id)
            .join(".system_generated/logs");
        if !logs.is_dir() {
            return None;
        }
        ["transcript_full.jsonl", "transcript.jsonl"]
            .into_iter()
            .map(|name| logs.join(name))
            .find(|p| p.is_file())
    };
    match fd_lookup {
        // Live process with an open presence lock or conversation db: read ONLY
        // that conversation's log.
        Ok(Some(id)) => log_for(&id),
        // Live process readable via /proc/<pid>/fd, but no lock/db opened yet
        // (just started or mid-/clear): do NOT fall back to stale history.
        Ok(None) => None,
        // /proc/<pid>/fd unavailable (non-Linux, pid == 0, or exited process):
        // fall back to the recorded agent_session, then last_conversations.json.
        Err(_) => (!agent_session.is_empty())
            .then(|| agent_session.to_string())
            .into_iter()
            .chain(last_conv())
            .find_map(|id| log_for(&id)),
    }
}

fn newest_log(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p)
}

/// The last entries of a log, oldest first, the context its last turn used,
/// the model it ran on, what it waits on to resume (see `wake`), the
/// session's title (see `title`), and any unanswered `agy` `ask_question`.
struct Tail {
    entries: Vec<(&'static str, String)>,
    tokens: Option<u64>,
    model: Option<String>,
    wake: Option<(u64, String)>,
    title: Option<String>,
    question: Option<Vec<PromptQuestion>>,
    checks: Vec<CheckRun>,
}

fn read(path: &Path, harness: &str, since: u64) -> std::io::Result<Tail> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(TAIL);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    // A cut mid-line: start at the next whole one.
    let text = if start > 0 {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        &text
    };
    Ok(Tail {
        entries: entries(text, harness),
        tokens: tokens(text, harness),
        model: model(text, harness),
        wake: wake(text, harness, since),
        title: title(text, harness),
        question: (harness == "agy")
            .then(|| last_agy_question(text))
            .flatten(),
        checks: checks(text, harness),
    })
}

/// The most recent unanswered `ask_question` call in an Antigravity log, if
/// the agent's latest planner response asked one and no later user turn or
/// planner response has followed it.
#[must_use]
pub fn last_agy_question(log: &str) -> Option<Vec<PromptQuestion>> {
    let mut pending: Option<Vec<PromptQuestion>> = None;
    for line in log.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("USER_INPUT") => pending = None,
            Some("PLANNER_RESPONSE") => {
                let asked = v["tool_calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .rev()
                    .find(|c| c["name"] == "ask_question")
                    .and_then(|c| parse_agy_questions(&c["args"]));
                pending = asked;
            }
            _ => {}
        }
    }
    pending
}

fn parse_agy_questions(args: &Value) -> Option<Vec<PromptQuestion>> {
    let items = args["questions"].as_array()?;
    let qs: Vec<PromptQuestion> = items
        .iter()
        .filter_map(|q| {
            let question = q["question"].as_str()?.trim().to_string();
            if question.is_empty() {
                return None;
            }
            let options: Vec<String> = q["options"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if options.is_empty() {
                return None;
            }
            let multi_select = q["is_multi_select"].as_bool().unwrap_or(false);
            Some(PromptQuestion {
                question,
                options,
                multi_select,
            })
        })
        .collect();
    (!qs.is_empty()).then_some(qs)
}

/// A Claude session's title: the last one given with `/rename`, else the
/// last Claude made up for it. None for Pi and Antigravity, whose logs
/// have none, or before Claude has titled the session.
#[must_use]
pub fn title(log: &str, harness: &str) -> Option<String> {
    if harness != "claude" {
        return None;
    }
    let mut made_up = None;
    for line in log.lines().rev() {
        // Titles are short lines; skip parsing the rest.
        if !line.contains("-title\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let text = |k: &str| {
            v[k].as_str()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(String::from)
        };
        match v["type"].as_str() {
            Some("custom-title") => {
                if let Some(t) = text("customTitle") {
                    return Some(t);
                }
            }
            Some("ai-title") if made_up.is_none() => made_up = text("aiTitle"),
            _ => {}
        }
    }
    made_up
}

/// The model the agent's last turn ran on, or Pi's last switch to one since.
/// None when the log doesn't say.
#[must_use]
pub fn model(log: &str, harness: &str) -> Option<String> {
    log.lines().rev().find_map(|line| {
        let v = serde_json::from_str::<Value>(line).ok()?;
        let m = if harness == "agy" {
            if v["type"] != "PLANNER_RESPONSE" {
                return None;
            }
            &v["model"]
        } else if harness == "pi" {
            match v["type"].as_str()? {
                "model_change" => &v["modelId"],
                "message" if v["message"]["role"] == "assistant" => &v["message"]["model"],
                _ => return None,
            }
        } else {
            // Sidechains are subagents, which may run on other models.
            if v["type"] != "assistant" || v["isSidechain"] == true {
                return None;
            }
            &v["message"]["model"]
        };
        // Claude marks the turns it writes itself, such as API errors.
        m.as_str()
            .filter(|m| !m.is_empty() && *m != "<synthetic>")
            .map(String::from)
    })
}

/// The context the last turn in a log used: its input, cached and written
/// cache tokens and its output, as the agent's own context meter counts.
/// None when no turn in the log reports usage.
#[must_use]
pub fn tokens(log: &str, harness: &str) -> Option<u64> {
    log.lines().rev().find_map(|line| {
        let v = serde_json::from_str::<Value>(line).ok()?;
        let n = |u: &Value, k: &str| u[k].as_u64().unwrap_or(0);
        if harness == "agy" {
            // Each response counts its own input apart from cached input.
            if v["type"] != "PLANNER_RESPONSE" {
                return None;
            }
            let sum = n(&v, "input_tokens") + n(&v, "cache_read_tokens") + n(&v, "output_tokens");
            (sum > 0).then_some(sum)
        } else if harness == "pi" {
            let m = &v["message"];
            if v["type"] != "message" || m["role"] != "assistant" {
                return None;
            }
            let u = m["usage"].as_object().map(|_| &m["usage"])?;
            let sum = n(u, "input") + n(u, "output") + n(u, "cacheRead") + n(u, "cacheWrite");
            (sum > 0).then_some(sum)
        } else {
            // Sidechains are subagents, with contexts of their own.
            if v["type"] != "assistant" || v["isSidechain"] == true {
                return None;
            }
            let u = v["message"]["usage"]
                .as_object()
                .map(|_| &v["message"]["usage"])?;
            let sum = n(u, "input_tokens")
                + n(u, "output_tokens")
                + n(u, "cache_read_input_tokens")
                + n(u, "cache_creation_input_tokens");
            (sum > 0).then_some(sum)
        }
    })
}

/// The tool a Claude agent calls to resume itself later (`/loop`).
const WAKEUP_TOOL: &str = "ScheduleWakeup";

/// What a Claude agent that has ended its turn is waiting on to resume it:
/// when that happens if known (Unix seconds, 0 when not) and why.
///
/// - A timer: its last `ScheduleWakeup` call, when nothing has prompted it
///   since. The call's result says when Claude actually scheduled it
///   ("Next wakeup scheduled for 14:15:00 (in 68s)"), which may be later
///   than asked; failing that, the call's time plus its delay. A prompt
///   (John's, or the timer's own when it fires) means it has gone off.
/// - A background job (a Bash command or an agent run with
///   `run_in_background`) with no `<task-notification>` for it yet: Claude
///   resumes the agent when one arrives. Its time is known when the command
///   is a `sleep`, the usual way to wait a while. Many at once give the one
///   due first, else the first started.
///
/// Calls before `since` (the agent process's start; 0 when unknown) are
/// ignored: a resumed session's old timers and jobs died with its process.
/// None for Pi and Antigravity, whose logs say neither.
pub fn wake(log: &str, harness: &str, since: u64) -> Option<(u64, String)> {
    if harness != "claude" {
        return None;
    }
    let mut pending = Pending::default();
    for line in log.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["isSidechain"] == true || v["isMeta"] == true {
            continue;
        }
        let at = v["timestamp"].as_str().and_then(rfc3339_secs).unwrap_or(0);
        let content = &v["message"]["content"];
        match v["type"].as_str() {
            // A notification is queued as soon as its job ends.
            Some("queue-operation") => pending.notified(v["content"].as_str().unwrap_or("")),
            Some("assistant") if at >= since => {
                for call in content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|p| p["type"] == "tool_use")
                {
                    pending.call(call, at);
                }
            }
            Some("user") => match content {
                Value::String(s) => pending.text(s),
                Value::Array(parts) => parts.iter().for_each(|part| pending.part(part, at)),
                _ => {}
            },
            _ => {}
        }
    }
    pending.next()
}

/// What `wake` has seen pending so far, reading a log forward.
#[derive(Default)]
struct Pending {
    /// The timer's call id, time, input and scheduled time (from its result).
    timer: Option<(String, u64, Value, Option<u64>)>,
    /// Background jobs' call ids, when they're due (0 when unknown) and why.
    jobs: Vec<(String, u64, String)>,
}

impl Pending {
    /// A tool call at `at`: a timer, a background job, or neither.
    fn call(&mut self, call: &Value, at: u64) {
        let id = call["id"].as_str().unwrap_or("").to_string();
        let input = &call["input"];
        if call["name"] == WAKEUP_TOOL {
            self.timer = Some((id, at, input.clone(), None));
        } else if input["run_in_background"] == true {
            let command = input["command"].as_str().unwrap_or("");
            let when = sleep_secs(command).map_or(0, |s| at + s);
            let reason = input["description"]
                .as_str()
                .or_else(|| command.lines().next())
                .unwrap_or("");
            self.jobs.push((id, when, reason.to_string()));
        }
    }

    /// A part of a user message at `at`: a tool's result, else text.
    fn part(&mut self, part: &Value, at: u64) {
        if part["type"] != "tool_result" {
            return self.text(part["text"].as_str().unwrap_or(""));
        }
        let id = part["tool_use_id"].as_str().unwrap_or("");
        if part["is_error"] == true {
            self.jobs.retain(|(j, _, _)| j != id);
            self.timer.take_if(|t| t.0 == id);
            return;
        }
        if let Some(t) = self.timer.as_mut().filter(|t| t.0 == id) {
            let text: String = match &part["content"] {
                Value::String(s) => s.clone(),
                Value::Array(a) => a.iter().filter_map(|p| p["text"].as_str()).collect(),
                _ => String::new(),
            };
            t.3 = seconds_in(&text).map(|s| at + s);
        }
    }

    /// User text: a job's notification, else a prompt, which sets off the
    /// timer (John's, or the timer's own).
    fn text(&mut self, text: &str) {
        if text.contains("<task-notification>") {
            self.notified(text);
        } else {
            self.timer = None;
        }
    }

    /// The jobs a notification names have ended.
    fn notified(&mut self, text: &str) {
        for id in text
            .split("<tool-use-id>")
            .skip(1)
            .filter_map(|s| s.split_once("</tool-use-id>"))
        {
            self.jobs.retain(|(j, _, _)| j != id.0);
        }
    }

    /// The timer if one is pending, else the job due first, else the first.
    fn next(self) -> Option<(u64, String)> {
        if let Some((_, at, input, scheduled)) = self.timer {
            let asked = input["delaySeconds"]
                .as_u64()
                .filter(|_| at > 0)
                .map(|d| at + d);
            if let Some(when) = scheduled.or(asked) {
                return Some((when, input["reason"].as_str().unwrap_or("").to_string()));
            }
        }
        let jobs = &self.jobs;
        let first = jobs
            .iter()
            .filter(|j| j.1 > 0)
            .min_by_key(|j| j.1)
            .or(jobs.first())?;
        let reason = match jobs.len() {
            1 => first.2.clone(),
            n => format!("{} (+{} more)", first.2, n - 1),
        };
        Some((first.1, reason))
    }
}

/// N from the "(in Ns)" of a `ScheduleWakeup` result.
fn seconds_in(text: &str) -> Option<u64> {
    let rest = &text[text.find("(in ")? + 4..];
    let digits = &rest[..rest.find(|c: char| !c.is_ascii_digit())?];
    rest[digits.len()..]
        .starts_with("s)")
        .then(|| digits.parse().ok())
        .flatten()
}

/// The seconds a command that waits with `sleep N` (N in seconds, or with
/// an s, m or h suffix) sleeps first; None for any other command.
fn sleep_secs(command: &str) -> Option<u64> {
    let mut words = command.split(|c: char| c.is_whitespace() || c == ';' || c == '&' || c == '|');
    words.find(|w| *w == "sleep")?;
    let n = words.find(|w| !w.is_empty())?;
    let (digits, unit) = n.split_at(n.find(|c: char| !c.is_ascii_digit()).unwrap_or(n.len()));
    let n: u64 = digits.parse().ok()?;
    match unit {
        "" | "s" => Some(n),
        "m" => Some(n * 60),
        "h" => Some(n * 3600),
        _ => None,
    }
}

/// A log's entries (JSON lines), oldest first, the last ENTRIES of them.
#[must_use]
pub fn entries(log: &str, harness: &str) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for line in log.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if harness == "agy" {
            agy_entry(&v, &mut out);
        } else if harness == "pi" {
            pi_entry(&v, &mut out);
        } else {
            claude_entry(&v, &mut out);
        }
    }
    // The last ENTRIES, and no more text than BYTES all told.
    let mut bytes = 0;
    let keep = out.iter().rev().take(ENTRIES).take_while(|(_, t)| {
        bytes += t.len();
        bytes <= BYTES
    });
    let skip = out.len() - keep.count().max(1).min(out.len());
    out.drain(..skip);
    out
}

fn claude_entry(v: &Value, out: &mut Vec<(&'static str, String)>) {
    let kind = match v["type"].as_str() {
        Some("user") if v["isMeta"] != true => "user",
        Some("assistant") => "assistant",
        _ => return,
    };
    let content = &v["message"]["content"];
    if let Some(text) = content.as_str() {
        push_text(out, kind, text);
        return;
    }
    for part in content.as_array().into_iter().flatten() {
        match part["type"].as_str() {
            Some("text") => push_text(out, kind, part["text"].as_str().unwrap_or("")),
            Some("tool_use") => {
                push_tool(out, part["name"].as_str().unwrap_or("tool"), &part["input"]);
            }
            _ => {}
        }
    }
}

fn pi_entry(v: &Value, out: &mut Vec<(&'static str, String)>) {
    if v["type"] != "message" {
        return;
    }
    let m = &v["message"];
    let kind = match m["role"].as_str() {
        Some("user") => "user",
        Some("assistant") => "assistant",
        _ => return,
    };
    let content = &m["content"];
    if let Some(text) = content.as_str() {
        push_text(out, kind, text);
        return;
    }
    for part in content.as_array().into_iter().flatten() {
        match part["type"].as_str() {
            Some("text") => push_text(out, kind, part["text"].as_str().unwrap_or("")),
            Some("toolCall") => push_tool(
                out,
                part["name"].as_str().unwrap_or("tool"),
                &part["arguments"],
            ),
            _ => {}
        }
    }
}

/// An Antigravity step: John's request (without the metadata Antigravity
/// wraps it in), or a response's text and tool calls. Tool results and
/// errors are left out, as for the other harnesses.
fn agy_entry(v: &Value, out: &mut Vec<(&'static str, String)>) {
    let content = v["content"].as_str().unwrap_or("");
    match v["type"].as_str() {
        Some("USER_INPUT") => {
            let request = content
                .split_once("<USER_REQUEST>")
                .and_then(|(_, rest)| rest.split_once("</USER_REQUEST>"))
                .map_or(content, |(request, _)| request);
            push_text(out, "user", request);
        }
        Some("PLANNER_RESPONSE") => {
            push_text(out, "assistant", content);
            for call in v["tool_calls"].as_array().into_iter().flatten() {
                push_tool(
                    out,
                    call["name"].as_str().unwrap_or("tool"),
                    &agy_input(&call["args"]),
                );
            }
        }
        _ => {}
    }
}

/// An Antigravity tool call's arguments under the names `push_tool` looks
/// for: its own summary as the description, `CommandLine` as the command,
/// and the rest (`Path`, `Query`, `Url`, ...) lowercased.
fn agy_input(args: &Value) -> Value {
    let Some(args) = args.as_object() else {
        return Value::Null;
    };
    let renamed = args.iter().map(|(k, v)| {
        let key = match k.as_str() {
            "toolSummary" => "description".to_string(),
            "CommandLine" => "command".to_string(),
            k => k.to_lowercase(),
        };
        (key, v.clone())
    });
    Value::Object(renamed.collect())
}

/// Whether a logged user message was injected by Switchyard itself
/// (child-task messages/notices or watchdog nudges) rather than typed by the
/// user.
#[must_use]
pub fn is_notice(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("[switchyard] ") || trimmed.starts_with("[switchyard watchdog] ")
}

/// Whether a transcript entry kind starts a new agent turn (user input or a
/// Switchyard-injected notice).
#[must_use]
pub fn is_turn_start(kind: &str) -> bool {
    matches!(kind, "user" | "notice")
}

/// Text John or the agent wrote; not the harness's own markup (command
/// echoes, reminders), which comes as user text in tags. Switchyard-injected
/// child notices and watchdog nudges are reclassified from `user` to `notice`.
fn push_text(out: &mut Vec<(&'static str, String)>, kind: &'static str, text: &str) {
    let text = text.trim();
    if text.is_empty() || (kind == "user" && text.starts_with('<')) {
        return;
    }
    let kind = if kind == "user" && is_notice(text) {
        "notice"
    } else {
        kind
    };
    out.push((kind, clip(text, TEXT)));
}

/// A tool call in a line, or a question for John in full.
fn push_tool(out: &mut Vec<(&'static str, String)>, name: &str, input: &Value) {
    if name == "AskUserQuestion" || name == "ask_question" {
        let mut text = String::new();
        for q in input["questions"].as_array().into_iter().flatten() {
            text.push_str(q["question"].as_str().unwrap_or(""));
            for o in q["options"].as_array().into_iter().flatten() {
                if let Some(opt) = o.as_str() {
                    let _ = write!(text, "\n  - {opt}");
                } else {
                    let _ = write!(text, "\n  - {}", o["label"].as_str().unwrap_or(""));
                    if let Some(d) = o["description"].as_str().filter(|d| !d.is_empty()) {
                        let _ = write!(text, ": {d}");
                    }
                }
            }
            text.push('\n');
        }
        out.push(("ask", clip(text.trim(), TEXT)));
        return;
    }
    let detail = [
        "description",
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "prompt",
        "skill",
    ]
    .iter()
    .find_map(|k| input[*k].as_str().filter(|s| !s.is_empty()))
    .unwrap_or("");
    let detail = detail.lines().next().unwrap_or("");
    let text = if detail.is_empty() {
        name.to_string()
    } else {
        format!("{name}: {}", clip(detail, 200))
    };
    out.push(("tool", text));
}

fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// Maximum number of deduplicated checks retained per transcript.
const MAX_CHECKS: usize = 12;

/// Verification commands observed in a session log, unwrapped, superseded by
/// later equal-or-broader passing runs, and deduplicated keeping the latest
/// outcome per normalized command.
#[must_use]
pub fn checks(log: &str, harness: &str) -> Vec<CheckRun> {
    let raw = match harness {
        "agy" => agy_checks(log),
        "pi" => pi_checks(log),
        _ => claude_checks(log),
    };
    normalize_checks(raw)
}

/// Whether `command` runs a test, lint, format, typecheck, or build check.
#[must_use]
pub fn is_verification_command(command: &str) -> bool {
    !extract_verification_checks(command).is_empty()
}

/// Normalize a shell command for display and deduplication in check lists.
#[must_use]
pub fn clean_check_command(command: &str) -> String {
    let extracted = extract_verification_checks(command);
    if !extracted.is_empty() {
        return join_checks(extracted.iter().map(|c| c.command.as_str()));
    }
    clip(
        &collapse_ws(strip_trailing_redirections_and_pipes(command)),
        120,
    )
}

fn join_checks<'a>(commands: impl IntoIterator<Item = &'a str>) -> String {
    let joined = commands.into_iter().collect::<Vec<_>>().join(" && ");
    clip(&joined, 120)
}

/// Slice of transcript entries in the active turn phase: after the last `user`
/// or `notice` entry, and after any answered `ask` entry (an `ask` followed by
/// a later non-`ask` entry such as a tool call or assistant response).
#[must_use]
pub(crate) fn current_turn_entries(transcript: &Value) -> &[Value] {
    let entries = transcript["entries"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let mut turn_start = 0;
    for (i, e) in entries.iter().enumerate() {
        if e["kind"].as_str().is_some_and(is_turn_start) {
            turn_start = i + 1;
        }
    }
    let turn = &entries[turn_start..];
    // Answering an interactive `ask_question` / `AskUserQuestion` tool call
    // records a tool result rather than a `user` entry, so `turn` still spans
    // both sides of the answer. Advance past any `ask` that has a subsequent
    // non-`ask` entry (meaning the agent received the answer and continued).
    if let Some(last_non_ask) = turn.iter().rposition(|e| e["kind"] != "ask")
        && let Some(answered_ask) = turn[..last_non_ask]
            .iter()
            .rposition(|e| e["kind"] == "ask")
    {
        return &turn[answered_ask + 1..];
    }
    turn
}

/// Unwrap shell wrappers, expand passing compound commands, supersede earlier
/// runs covered by a later equal-or-broader pass (pruning covered sub-checks
/// from surviving failed compound commands), and deduplicate checks.
#[must_use]
pub fn normalize_checks(runs: Vec<CheckRun>) -> Vec<CheckRun> {
    let mut entries: Vec<CheckEntry> = Vec::new();
    for run in runs {
        let trimmed = run.command.trim();
        if trimmed.is_empty() {
            continue;
        }
        let extracted = extract_verification_checks(trimmed);
        if extracted.is_empty() {
            push_check_entry(
                &mut entries,
                clip(&collapse_ws(trimmed), 120),
                run.passed,
                Vec::new(),
            );
        } else if run.passed == Some(true) {
            for item in extracted {
                let cmd = clip(&item.command, 120);
                push_check_entry(
                    &mut entries,
                    cmd,
                    item.checked.then_some(true),
                    vec![(item.command, item.spec)],
                );
            }
        } else {
            let cmd = join_checks(extracted.iter().map(|c| c.command.as_str()));
            let specs = extracted.into_iter().map(|c| (c.command, c.spec)).collect();
            push_check_entry(&mut entries, cmd, run.passed, specs);
        }
    }
    if entries.len() > MAX_CHECKS {
        entries.drain(..entries.len() - MAX_CHECKS);
    }
    entries
        .into_iter()
        .map(|e| CheckRun {
            command: e.command,
            passed: e.passed,
        })
        .collect()
}

struct CheckEntry {
    command: String,
    passed: Option<bool>,
    specs: Vec<(String, CheckSpec)>,
}

fn push_check_entry(
    out: &mut Vec<CheckEntry>,
    command: String,
    passed: Option<bool>,
    specs: Vec<(String, CheckSpec)>,
) {
    if passed == Some(true) {
        let mut pruned = false;
        out.retain_mut(|prev| {
            if prev.specs.is_empty() {
                return true;
            }
            let before = prev.specs.len();
            prev.specs
                .retain(|(_, spec)| !specs.iter().any(|(_, next)| next.covers(spec)));
            if prev.specs.is_empty() {
                return false;
            }
            if prev.specs.len() != before {
                prev.command = join_checks(prev.specs.iter().map(|(c, _)| c.as_str()));
                pruned = true;
            }
            true
        });
        if pruned {
            // Keep only the latest entry if pruning makes an earlier entry collide.
            let mut i = 0;
            while i < out.len() {
                if out[i + 1..]
                    .iter()
                    .any(|later| later.command == out[i].command)
                {
                    out.remove(i);
                } else {
                    i += 1;
                }
            }
        }
    }
    if let Some(pos) = out.iter().position(|r| r.command == command) {
        out.remove(pos);
    }
    out.push(CheckEntry {
        command,
        passed,
        specs,
    });
}

struct ExtractedCheck {
    command: String,
    spec: CheckSpec,
    checked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CargoSpec {
    subcmd: &'static str,
    workspace: bool,
    all_targets: bool,
    /// `--check` for `cargo fmt`, `-D warnings` for `cargo clippy`.
    strict: bool,
    packages: Vec<String>,
    filter: Option<String>,
}

impl CargoSpec {
    fn covers(&self, earlier: &Self) -> bool {
        if self.subcmd != earlier.subcmd
            || (earlier.all_targets && !self.all_targets)
            || (earlier.strict && !self.strict)
        {
            return false;
        }
        if let Some(filter) = &self.filter {
            return earlier.filter.as_deref() == Some(filter.as_str());
        }
        if self.workspace {
            true
        } else if self.packages.is_empty() {
            !earlier.workspace && earlier.packages.is_empty()
        } else {
            !earlier.workspace
                && !earlier.packages.is_empty()
                && earlier.packages.iter().all(|p| self.packages.contains(p))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CheckSpec {
    Cargo(CargoSpec),
    NixFlakeCheck { no_build: bool },
    Exact(String),
}

impl CheckSpec {
    fn covers(&self, earlier: &Self) -> bool {
        match (self, earlier) {
            (Self::Cargo(a), Self::Cargo(b)) => a.covers(b),
            (Self::NixFlakeCheck { no_build: a }, Self::NixFlakeCheck { no_build: b }) => !*a || *b,
            (Self::Exact(a), Self::Exact(b)) => a == b,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShellOp {
    And,
    Or,
    Semi,
    End,
}

#[derive(Default)]
struct ShellQuotes {
    single: bool,
    double: bool,
    escaped: bool,
    parens: usize,
}

impl ShellQuotes {
    fn step(&mut self, b: u8) -> bool {
        if self.escaped {
            self.escaped = false;
            return false;
        }
        if self.single {
            self.single = b != b'\'';
            return false;
        }
        if self.double {
            self.escaped = b == b'\\';
            self.double = b != b'"';
            return false;
        }
        match b {
            b'\\' => self.escaped = true,
            b'\'' => self.single = true,
            b'"' => self.double = true,
            b'(' => self.parens += 1,
            b')' => self.parens = self.parens.saturating_sub(1),
            _ => return self.parens == 0,
        }
        false
    }
}

struct ShellWord {
    start: usize,
    text: String,
    quoted: bool,
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn split_shell_sequence(script: &str) -> Vec<(&str, ShellOp)> {
    let bytes = script.as_bytes();
    let (mut parts, mut q, mut start, mut i) = (Vec::new(), ShellQuotes::default(), 0, 0);
    while i < bytes.len() {
        if q.step(bytes[i]) {
            let op = match bytes[i] {
                b'&' if bytes.get(i + 1) == Some(&b'&') => Some((ShellOp::And, 2)),
                b'|' if bytes.get(i + 1) == Some(&b'|') => Some((ShellOp::Or, 2)),
                b';' | b'\n' => Some((ShellOp::Semi, 1)),
                _ => None,
            };
            if let Some((op, len)) = op {
                parts.push((script[start..i].trim(), op));
                i += len;
                start = i;
                continue;
            }
        }
        i += 1;
    }
    let tail = script[start..].trim();
    if !tail.is_empty() {
        parts.push((tail, ShellOp::End));
    } else if let Some(last) = parts.last_mut() {
        last.1 = ShellOp::End;
    }
    parts
}

fn strip_trailing_redirections_and_pipes(segment: &str) -> &str {
    let mut s = segment.trim();
    loop {
        let prev = s;
        let (bytes, mut q, mut last_pipe, mut i) = (s.as_bytes(), ShellQuotes::default(), None, 0);
        while i < bytes.len() {
            if q.step(bytes[i]) && bytes[i] == b'|' {
                if bytes.get(i + 1) == Some(&b'|') {
                    i += 2;
                    continue;
                }
                last_pipe = Some(i);
            }
            i += 1;
        }
        if let Some(idx) = last_pipe {
            let (lhs, rhs) = (s[..idx].trim_end(), s[idx + 1..].trim_start());
            if !lhs.is_empty()
                && matches!(
                    rhs.split_whitespace().next(),
                    Some("tail" | "head" | "tee" | "cat")
                )
            {
                s = lhs;
            }
        }
        for suffix in [" 2>&1", "\t2>&1", " >&2", "\t>&2"] {
            if let Some(stripped) = s.strip_suffix(suffix) {
                s = stripped.trim_end();
            }
        }
        if s == prev {
            return s;
        }
    }
}

fn shell_words(segment: &str) -> Vec<ShellWord> {
    let mut words = Vec::new();
    let mut chars = segment.char_indices().peekable();
    while let Some(&(start, ch)) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        let (mut text, mut quoted) = (String::new(), false);
        while let Some(&(_, c)) = chars.peek() {
            if c.is_whitespace() {
                break;
            }
            chars.next();
            match c {
                '\'' => {
                    quoted = true;
                    text.extend(chars.by_ref().map(|(_, c)| c).take_while(|&c| c != '\''));
                }
                '"' => {
                    quoted = true;
                    while let Some((_, dc)) = chars.next() {
                        if dc == '"' {
                            break;
                        }
                        if dc == '\\'
                            && let Some(&(_, nc)) = chars.peek()
                            && matches!(nc, '"' | '\\' | '$' | '`')
                        {
                            chars.next();
                            text.push(nc);
                        } else {
                            text.push(dc);
                        }
                    }
                }
                '\\' => text.extend(chars.next().map(|(_, c)| c)),
                other => text.push(other),
            }
        }
        words.push(ShellWord {
            start,
            text,
            quoted,
        });
    }
    words
}

fn is_env_assignment(word: &ShellWord) -> bool {
    !word.quoted
        && !word.text.starts_with('-')
        && word.text.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

fn head_basename(word: &str) -> &str {
    Path::new(word)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(word)
}

fn skip_flag_args(
    words: &[ShellWord],
    mut i: usize,
    two_arg: &[&str],
    three_arg: &[&str],
) -> Option<usize> {
    while i < words.len() {
        let w = words[i].text.as_str();
        if !w.starts_with('-') {
            return Some(i);
        }
        i += if w.contains('=') {
            1
        } else if three_arg.contains(&w) {
            3
        } else if two_arg.contains(&w) {
            2
        } else {
            1
        };
    }
    None
}

const NIX_TWO_ARG: &[&str] = &[
    "--extra-experimental-features",
    "--experimental-features",
    "--store",
    "--eval-store",
    "--inputs-from",
    "--file",
    "-f",
    "-I",
    "--max-jobs",
    "-j",
    "--cores",
    "--log-format",
];
const NIX_THREE_ARG: &[&str] = &["--option", "--override-input", "--arg", "--argstr"];
const MISE_TWO_ARG: &[&str] = &["-C", "--cd", "-E", "--env", "-j", "--jobs", "--profile"];

fn extract_verification_checks(command: &str) -> Vec<ExtractedCheck> {
    extract_checks_with_tail(command).0
}

fn extract_checks_with_tail(command: &str) -> (Vec<ExtractedCheck>, bool) {
    let mut out = Vec::new();
    let mut trailing_non_check = false;
    extract_checks_inner(command, true, 0, &mut out, &mut trailing_non_check);
    (out, trailing_non_check)
}

fn extract_checks_inner(
    script: &str,
    outer_checked: bool,
    depth: usize,
    out: &mut Vec<ExtractedCheck>,
    trailing_non_check: &mut bool,
) {
    if depth >= 8 {
        return;
    }
    let parts = split_shell_sequence(script);
    // Only the trailing `&&` chain reaching the end is guaranteed to have passed
    // when the outer command exits 0; earlier `;` or `||` segments are not.
    let first_checked = if outer_checked {
        parts
            .iter()
            .rposition(|(_, op)| matches!(op, ShellOp::Semi | ShellOp::Or))
            .map_or(0, |i| i + 1)
    } else {
        parts.len()
    };
    for (idx, (raw_seg, _)) in parts.into_iter().enumerate() {
        let checked = idx >= first_checked;
        let seg = strip_trailing_redirections_and_pipes(raw_seg);
        let words = shell_words(seg);
        let Some(head) = skip_env_prefix(&words) else {
            continue;
        };
        if words[head].text.starts_with('#') {
            continue;
        }
        let bin = head_basename(&words[head].text);
        if let Some(inner) = unwrap_wrapper(bin, seg, &words, head) {
            let before = out.len();
            let mut inner_trailing = false;
            extract_checks_inner(inner, checked, depth + 1, out, &mut inner_trailing);
            if out.len() > before {
                *trailing_non_check = inner_trailing;
            } else if !out.is_empty() {
                *trailing_non_check = true;
            }
        } else if let Some((command, spec)) = parse_verification(bin, seg, &words, head) {
            out.push(ExtractedCheck {
                command,
                spec,
                checked,
            });
            *trailing_non_check = false;
        } else if !out.is_empty() {
            *trailing_non_check = true;
        }
    }
}

fn skip_env_prefix(words: &[ShellWord]) -> Option<usize> {
    let mut i = 0;
    while i < words.len() {
        if is_env_assignment(&words[i]) {
            i += 1;
        } else if head_basename(&words[i].text) == "env" {
            i += 1;
            while i < words.len()
                && (words[i].text.starts_with('-') || is_env_assignment(&words[i]))
            {
                i += usize::from(matches!(words[i].text.as_str(), "-u" | "-C" | "-S")) + 1;
            }
        } else {
            return Some(i);
        }
    }
    None
}

fn unwrap_wrapper<'a>(
    bin: &str,
    seg: &'a str,
    words: &'a [ShellWord],
    head: usize,
) -> Option<&'a str> {
    match bin {
        "bash" | "sh" | "zsh" => {
            let mut i = head + 1;
            while let Some(w) = words.get(i).map(|w| w.text.as_str()) {
                if w == "-o" {
                    i += 2;
                } else if let Some(f) = w.strip_prefix('-')
                    && !f.is_empty()
                    && f.bytes().all(|b| b.is_ascii_alphabetic())
                {
                    if f.contains('c') {
                        return words.get(i + 1).map(|s| s.text.as_str());
                    }
                    i += 1;
                } else {
                    break;
                }
            }
            None
        }
        "nix" => {
            let sub = skip_flag_args(words, head + 1, NIX_TWO_ARG, NIX_THREE_ARG)?;
            matches!(words[sub].text.as_str(), "develop" | "shell").then_some(())?;
            let pos = words[sub + 1..]
                .iter()
                .position(|w| matches!(w.text.as_str(), "--command" | "-c"))?;
            words.get(sub + 2 + pos).map(|cmd| &seg[cmd.start..])
        }
        "mise" => {
            let sub = skip_flag_args(words, head + 1, MISE_TWO_ARG, &[])?;
            matches!(words[sub].text.as_str(), "exec" | "x").then_some(())?;
            let sep = words[sub + 1..].iter().position(|w| w.text == "--")?;
            words.get(sub + 2 + sep).map(|cmd| &seg[cmd.start..])
        }
        _ => None,
    }
}

fn parse_verification(
    bin: &str,
    seg: &str,
    words: &[ShellWord],
    head: usize,
) -> Option<(String, CheckSpec)> {
    let tail = &words[head..];
    let sub = tail.get(1).map_or("", |w| w.text.as_str());
    let sub2 = tail.get(2).map_or("", |w| w.text.as_str());
    let raw = &seg[words[head].start..];
    let exact = |cmd: String| Some((cmd.clone(), CheckSpec::Exact(cmd)));
    match bin {
        "nix" => {
            let s = skip_flag_args(words, head + 1, NIX_TWO_ARG, NIX_THREE_ARG)?;
            let cmd = format!("nix {}", collapse_ws(&seg[words[s].start..]));
            match words[s].text.as_str() {
                "flake" => {
                    let act = skip_flag_args(words, s + 1, NIX_TWO_ARG, NIX_THREE_ARG)?;
                    (words[act].text == "check").then(|| {
                        let no_build = words[act + 1..].iter().any(|w| w.text == "--no-build");
                        (cmd, CheckSpec::NixFlakeCheck { no_build })
                    })
                }
                "build" => exact(cmd),
                _ => None,
            }
        }
        "mise" => {
            let s = skip_flag_args(words, head + 1, MISE_TWO_ARG, &[])?;
            (words[s].text == "run"
                && words[s + 1..]
                    .iter()
                    .find(|w| !w.text.starts_with('-'))
                    .is_some_and(|w| is_check_target(&w.text)))
            .then(|| exact(collapse_ws(raw)))
            .flatten()
        }
        "cargo" => {
            let (raw_sub, rest) = if sub.starts_with('+') {
                (sub2, 3)
            } else {
                (sub, 2)
            };
            let subcmd = ["test", "nextest", "clippy", "check", "fmt", "build"]
                .into_iter()
                .find(|&s| s == raw_sub)?;
            let cmd = collapse_ws(raw);
            let spec = parse_cargo_spec(subcmd, tail.get(rest..).unwrap_or(&[]), &cmd);
            Some((cmd, spec))
        }
        _ if bin == "pytest"
            || (bin == "go" && sub == "test")
            || (matches!(bin, "make" | "just") && is_check_target(sub))
            || (matches!(bin, "npm" | "pnpm" | "yarn" | "bun")
                && (is_check_target(sub) || (sub == "run" && is_check_target(sub2)))) =>
        {
            exact(collapse_ws(raw))
        }
        _ => None,
    }
}

fn parse_cargo_spec(subcmd: &'static str, args: &[ShellWord], cmd: &str) -> CheckSpec {
    let mut spec = CargoSpec {
        subcmd,
        workspace: false,
        all_targets: false,
        strict: false,
        packages: Vec::new(),
        filter: None,
    };
    let start = usize::from(subcmd == "nextest" && args.first().is_some_and(|w| w.text == "run"));
    let args = &args[start..];
    let (before, after) = match args.iter().position(|w| w.text == "--") {
        Some(p) => (&args[..p], &args[p + 1..]),
        None => (args, &[][..]),
    };

    let mut i = 0;
    while i < before.len() {
        let w = before[i].text.as_str();
        let flag = w.split_once('=').map_or(w, |(k, _)| k);
        match w {
            "--workspace" | "--all" => spec.workspace = true,
            "--all-targets" => spec.all_targets = true,
            "--check" if subcmd == "fmt" => spec.strict = true,
            "-p" | "--package" => {
                if let Some(pkg) = before.get(i + 1) {
                    spec.packages.push(pkg.text.clone());
                    i += 1;
                }
            }
            _ if w.starts_with("--package=") || (w.starts_with("-p") && w.len() > 2) => {
                let pkg = w.strip_prefix("--package=").unwrap_or(&w[2..]);
                spec.packages.push(pkg.to_string());
            }
            _ if matches!(
                flag,
                "--release"
                    | "--profile"
                    | "--features"
                    | "-F"
                    | "--no-default-features"
                    | "--all-features"
                    | "--target"
                    | "--exclude"
                    | "--manifest-path"
            ) || (w.starts_with("-F") && w.len() > 2) =>
            {
                return CheckSpec::Exact(cmd.to_string());
            }
            _ if matches!(
                flag,
                "--locked" | "--offline" | "--frozen" | "--quiet" | "-q"
            ) => {}
            _ => spec.filter = Some(cmd.to_string()),
        }
        i += 1;
    }

    match subcmd {
        "fmt" => {
            for w in after.iter().map(|w| w.text.as_str()) {
                if w == "--check" {
                    spec.strict = true;
                } else if !w.starts_with('-') {
                    spec.filter = Some(cmd.to_string());
                }
            }
        }
        "clippy" => {
            spec.strict = after.iter().enumerate().any(|(j, w)| {
                w.text == "-Dwarnings"
                    || (matches!(w.text.as_str(), "-D" | "--deny")
                        && after.get(j + 1).is_some_and(|n| n.text == "warnings"))
            });
        }
        _ if after.iter().any(|w| {
            !matches!(
                w.text.as_str(),
                "--nocapture" | "--show-output" | "--quiet" | "-q"
            )
        }) =>
        {
            spec.filter = Some(cmd.to_string());
        }
        _ => {}
    }

    spec.packages.sort();
    spec.packages.dedup();
    CheckSpec::Cargo(spec)
}

fn is_check_target(name: &str) -> bool {
    matches!(
        name,
        "test" | "tests" | "check" | "checks" | "lint" | "typecheck" | "fmt" | "build" | "ci"
    )
}

fn claude_checks(log: &str) -> Vec<CheckRun> {
    let mut runs: Vec<(String, CheckRun)> = Vec::new();
    for line in log.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["isSidechain"] == true || v["isMeta"] == true {
            continue;
        }
        let content = &v["message"]["content"];
        match v["type"].as_str() {
            Some("assistant") => {
                for part in content.as_array().into_iter().flatten() {
                    if part["type"] != "tool_use" || part["name"] != "Bash" {
                        continue;
                    }
                    let cmd = part["input"]["command"].as_str().unwrap_or("");
                    if !is_verification_command(cmd) {
                        continue;
                    }
                    let id = if part["input"]["run_in_background"] == true {
                        String::new()
                    } else {
                        part["id"].as_str().unwrap_or("").to_string()
                    };
                    runs.push((
                        id,
                        CheckRun {
                            command: cmd.to_string(),
                            passed: None,
                        },
                    ));
                }
            }
            Some("user") => {
                for part in content.as_array().into_iter().flatten() {
                    if part["type"] != "tool_result" {
                        continue;
                    }
                    let id = part["tool_use_id"].as_str().unwrap_or("");
                    if !id.is_empty()
                        && let Some(pos) = runs.iter().rposition(|(rid, _)| rid == id)
                    {
                        let text = tool_result_text(&part["content"]);
                        if part["is_error"] == true {
                            if !apply_failed_check(&mut runs[pos].1, &text) {
                                runs.remove(pos);
                            }
                        } else if !text.contains("running in background") {
                            runs[pos].1.passed = Some(true);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    runs.into_iter().map(|(_, r)| r).collect()
}

fn pi_checks(log: &str) -> Vec<CheckRun> {
    let mut runs: Vec<(String, CheckRun)> = Vec::new();
    for line in log.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["type"] != "message" {
            continue;
        }
        let m = &v["message"];
        match m["role"].as_str() {
            Some("assistant") => {
                for part in m["content"].as_array().into_iter().flatten() {
                    if part["type"] != "toolCall"
                        || !part["name"]
                            .as_str()
                            .is_some_and(|n| n.eq_ignore_ascii_case("bash"))
                    {
                        continue;
                    }
                    let cmd = part["arguments"]["command"].as_str().unwrap_or("");
                    if is_verification_command(cmd) {
                        runs.push((
                            part["id"].as_str().unwrap_or("").to_string(),
                            CheckRun {
                                command: cmd.to_string(),
                                passed: None,
                            },
                        ));
                    }
                }
            }
            Some("toolResult") => {
                let id = m["toolCallId"].as_str().unwrap_or("");
                if !id.is_empty()
                    && let Some(pos) = runs.iter().rposition(|(rid, _)| rid == id)
                {
                    if m["isError"] == true {
                        let text = tool_result_text(&m["content"]);
                        if !apply_failed_check(&mut runs[pos].1, &text) {
                            runs.remove(pos);
                        }
                    } else {
                        runs[pos].1.passed = Some(true);
                    }
                }
            }
            _ => {}
        }
    }
    runs.into_iter().map(|(_, r)| r).collect()
}

fn agy_checks(log: &str) -> Vec<CheckRun> {
    let mut runs: Vec<CheckRun> = Vec::new();
    let mut ignored: HashSet<usize> = HashSet::new();
    let mut pending: VecDeque<(String, Option<usize>)> = VecDeque::new();
    let mut bg_tasks: HashMap<String, usize> = HashMap::new();
    for line in log.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("USER_INPUT") => pending.clear(),
            Some("PLANNER_RESPONSE") => {
                pending.clear();
                for call in v["tool_calls"].as_array().into_iter().flatten() {
                    if call["name"] != "run_command" {
                        continue;
                    }
                    let cmd = call["args"]["CommandLine"].as_str().unwrap_or("");
                    let run_idx = is_verification_command(cmd).then(|| {
                        runs.push(CheckRun {
                            command: cmd.to_string(),
                            passed: None,
                        });
                        runs.len() - 1
                    });
                    pending.push_back((cmd.to_string(), run_idx));
                }
            }
            Some("GENERIC") => {
                let outcome = agy_command_outcome(v["content"].as_str().unwrap_or(""));
                match outcome {
                    AgyOutcome::NotCommand => {}
                    AgyOutcome::Background {
                        task_id,
                        description,
                    } => {
                        let run_idx = if let Some(desc) = description.as_deref() {
                            if let Some(pos) = pending.iter().position(|(c, _)| c.trim() == desc) {
                                pending.remove(pos).and_then(|(_, idx)| idx)
                            } else {
                                (0..runs.len()).rev().find(|&i| {
                                    !ignored.contains(&i)
                                        && runs[i].passed.is_none()
                                        && !bg_tasks.values().any(|&v| v == i)
                                        && runs[i].command.trim() == desc
                                })
                            }
                        } else {
                            pending.pop_front().and_then(|(_, idx)| idx)
                        };
                        if let (Some(id), Some(idx)) = (task_id, run_idx) {
                            bg_tasks.insert(id, idx);
                        }
                    }
                    AgyOutcome::Unknown => {
                        let _ = pending.pop_front();
                    }
                    AgyOutcome::Passed | AgyOutcome::Failed(_) => {
                        if let Some((_, Some(idx))) = pending.pop_front() {
                            apply_agy_outcome(&mut runs, &mut ignored, idx, &outcome);
                        }
                    }
                }
            }
            Some("SYSTEM_MESSAGE") => {
                for (task_id, outcome) in
                    agy_system_task_outcomes(v["content"].as_str().unwrap_or(""))
                {
                    if let Some(&idx) = bg_tasks.get(&task_id) {
                        apply_agy_outcome(&mut runs, &mut ignored, idx, &outcome);
                    }
                }
            }
            _ => {}
        }
    }
    runs.into_iter()
        .enumerate()
        .filter(|(i, _)| !ignored.contains(i))
        .map(|(_, r)| r)
        .collect()
}

fn agy_system_task_outcomes(text: &str) -> Vec<(String, AgyOutcome<'_>)> {
    const MARKER: &str = "Task id \"";
    const FINISHED: &str = "\" finished with result:";
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find(MARKER) {
        let after = &rest[pos + MARKER.len()..];
        let Some(end_id) = after.find(FINISHED) else {
            rest = after;
            continue;
        };
        let task_id = &after[..end_id];
        let body = after[end_id + FINISHED.len()..]
            .split_once('\n')
            .map_or("", |(_, b)| b);
        let body_end = body
            .find("\n[Message] ")
            .into_iter()
            .chain(body.find("\n</SYSTEM_MESSAGE>"))
            .min()
            .unwrap_or(body.len());
        if !task_id.is_empty() {
            let outcome = agy_command_outcome(&body[..body_end]);
            if matches!(outcome, AgyOutcome::Passed | AgyOutcome::Failed(_)) {
                out.push((task_id.to_string(), outcome));
            }
        }
        rest = &body[body_end..];
    }
    out
}

enum AgyOutcome<'a> {
    NotCommand,
    Background {
        task_id: Option<String>,
        description: Option<String>,
    },
    Unknown,
    Passed,
    Failed(&'a str),
}

enum FailedCheckDisposition {
    Failed,
    Passed,
    Unknown,
    Ignored,
}

fn apply_agy_outcome(
    runs: &mut [CheckRun],
    ignored: &mut HashSet<usize>,
    idx: usize,
    outcome: &AgyOutcome<'_>,
) {
    match outcome {
        AgyOutcome::Passed => runs[idx].passed = Some(true),
        AgyOutcome::Failed(output) => match classify_failed_check(&runs[idx].command, output) {
            FailedCheckDisposition::Failed => runs[idx].passed = Some(false),
            FailedCheckDisposition::Passed => runs[idx].passed = Some(true),
            FailedCheckDisposition::Unknown => runs[idx].passed = None,
            FailedCheckDisposition::Ignored => {
                ignored.insert(idx);
            }
        },
        AgyOutcome::NotCommand | AgyOutcome::Background { .. } | AgyOutcome::Unknown => {}
    }
}

fn apply_failed_check(run: &mut CheckRun, output: &str) -> bool {
    match classify_failed_check(&run.command, output) {
        FailedCheckDisposition::Failed => {
            run.passed = Some(false);
            true
        }
        FailedCheckDisposition::Passed => {
            run.passed = Some(true);
            true
        }
        FailedCheckDisposition::Unknown => {
            run.passed = None;
            true
        }
        FailedCheckDisposition::Ignored => false,
    }
}

/// Classify a non-zero exit for a command containing verification checks.
///
/// Setup failures are ignored. When a verification check is followed by
/// trailing non-verification commands (e.g. `cargo build --bin app && bash -c
/// '... node ...'`), a non-zero exit alone does not prove the check failed:
/// attribute failure only when the output shows a real check failure, promote a
/// single `cargo build`/`check`/`clippy` check to passed when Cargo printed its
/// `Finished ... target(s) in ...` line, and otherwise leave the outcome
/// unknown.
fn classify_failed_check(command: &str, output: &str) -> FailedCheckDisposition {
    if is_setup_failure(output) {
        return FailedCheckDisposition::Ignored;
    }
    let (extracted, trailing_non_check) = extract_checks_with_tail(command);
    if !trailing_non_check {
        return FailedCheckDisposition::Failed;
    }
    if output
        .lines()
        .any(|line| has_real_check_failure_line(line.trim()))
    {
        return FailedCheckDisposition::Failed;
    }
    if let [single] = extracted.as_slice()
        && matches!(
            single.spec,
            CheckSpec::Cargo(CargoSpec {
                subcmd: "build" | "check" | "clippy",
                ..
            })
        )
        && output
            .lines()
            .any(|line| is_cargo_finished_line(line.trim()))
    {
        return FailedCheckDisposition::Passed;
    }
    FailedCheckDisposition::Unknown
}

fn agy_exit_outcome(code: i32, output: &str) -> AgyOutcome<'_> {
    if code == 0 {
        AgyOutcome::Passed
    } else {
        AgyOutcome::Failed(output)
    }
}

fn is_cargo_finished_line(line: &str) -> bool {
    line.starts_with("Finished ") && line.contains(" target(s) in ")
}

/// Whether command failure output shows only a tool/wrapper/invocation setup
/// error before any real check ran (unset mise shim, disabled Nix experimental
/// feature, or unknown Cargo package ID), without evidence of a real check
/// failure.
fn is_setup_failure(output: &str) -> bool {
    let mut matched = false;
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if has_real_check_failure_line(line) {
            return false;
        }
        if is_setup_failure_line(line) {
            matched = true;
        }
    }
    matched
}

fn is_setup_failure_line(line: &str) -> bool {
    if line.starts_with("mise ERROR No version is set for shim:") {
        return true;
    }
    let body = line.strip_prefix("error: ").unwrap_or(line);
    (body.starts_with("experimental Nix feature ") && body.contains(" is disabled"))
        || (body.starts_with("package ID specification ")
            && body.contains(" did not match any packages"))
}

fn has_real_check_failure_line(line: &str) -> bool {
    line.starts_with("test result: FAILED")
        || line.starts_with("error[E")
        || line.starts_with("error: could not compile ")
        || line.starts_with("error: aborting due to ")
        || line.starts_with("error: test failed")
        || line.starts_with("error: doctest failed")
        || line.starts_with("error: linking with ")
        || line.starts_with("error: builder for ")
        || line.starts_with("error: build of ")
        || line.starts_with("Diff in ")
        || line.starts_with("--- FAIL:")
        || line.starts_with("FAIL\t")
        || line.starts_with("FAILED ")
        || line.starts_with("FAIL ")
        || line.starts_with("✖ ")
        || line.ends_with("ERROR task failed")
        || line.contains(" error TS")
        || line.starts_with("error TS")
        || line
            .strip_prefix("ℹ fail ")
            .is_some_and(|n| n.trim().parse::<u64>().is_ok_and(|c| c > 0))
}

fn strip_agy_headers(text: &str) -> &str {
    let mut rest = text;
    loop {
        let trimmed = rest.trim_start_matches(['\r', '\n']);
        let line = trimmed.lines().next().unwrap_or("");
        if line.starts_with("Created At:") || line.starts_with("Completed At:") {
            rest = &trimmed[line.len()..];
        } else {
            return trimmed;
        }
    }
}

fn leading_exit_code(text: &str) -> Option<i32> {
    let rest = text.strip_prefix("Command exited with code ")?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn extract_agy_task_description(body: &str) -> Option<String> {
    let rest = body.split_once("\nTask Description:").map(|(_, r)| r)?;
    let end = rest
        .find("\nTask logs are available at:")
        .into_iter()
        .chain(rest.find("\nLog output:"))
        .min()
        .unwrap_or(rest.len());
    let desc = rest[..end].trim();
    (!desc.is_empty()).then(|| desc.to_string())
}

fn agy_command_outcome(text: &str) -> AgyOutcome<'_> {
    let body = strip_agy_headers(text);
    if let Some(code) = leading_exit_code(body) {
        return agy_exit_outcome(code, body);
    }
    if let Some(after_bg) = body.strip_prefix("Tool is running as a background task") {
        let task_id = after_bg
            .lines()
            .next()
            .and_then(|l| l.split_once("with task id:"))
            .map(|(_, id)| id.trim().to_string())
            .filter(|s| !s.is_empty());
        return AgyOutcome::Background {
            task_id,
            description: extract_agy_task_description(body),
        };
    }
    if body.starts_with("The tool's output was truncated") {
        if let Some((_, preview)) = body.split_once("Here is a preview")
            && let Some((_, after_header)) = preview.split_once('\n')
        {
            let preview_body = strip_agy_headers(after_header);
            if let Some(code) = leading_exit_code(preview_body) {
                return agy_exit_outcome(code, preview_body);
            }
        }
        return AgyOutcome::Unknown;
    }
    if body.starts_with("Command timed out") || body.starts_with("Command failed") {
        return AgyOutcome::Failed(body);
    }
    AgyOutcome::NotCommand
}

fn tool_result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The end of a Claude Code screen blocked on a Bash permission prompt,
    /// as Rex's plain format gives it, with one option wrapped.
    const BASH_PROMPT: &[&str] = &[
        "\u{276f} Run the probe",
        "",
        "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}",
        " Bash command",
        " Tip: auto mode handles these prompts for you \u{2014} choose it",
        " below",
        " Create and remove probe file",
        "\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}",
        " touch a.txt && rm a.txt",
        "\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}",
        " Do you want to proceed?",
        " \u{276f} 1. Yes",
        "   2. Yes, and don't ask again for touch and rm",
        "      commands in /tmp/sy-probe",
        "   3. No",
        "",
        " Esc to cancel \u{b7} Tab to amend",
    ];

    #[test]
    fn screen_menu_reads_a_numbered_permission_prompt() {
        let menu = screen_menu(&BASH_PROMPT.join("\n")).expect("menu");
        assert_eq!(
            menu.options,
            [
                "Yes",
                "Yes, and don't ask again for touch and rm commands in /tmp/sy-probe",
                "No",
            ]
        );
        assert_eq!(menu.cursor, 0);
        assert_eq!(
            menu.question,
            "Bash command\nCreate and remove probe file\ntouch a.txt && rm a.txt\nDo you want to proceed?"
        );
    }

    #[test]
    fn screen_menu_reads_an_unnumbered_menu_and_its_cursor() {
        let screen = [
            "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}",
            " Accessing workspace:",
            "",
            " /tmp/sy-probe",
            "",
            " Security guide",
            "",
            "   No, exit",
            " \u{276f} Yes, I trust this folder",
            "",
            " Enter to confirm \u{b7} Esc to cancel",
        ]
        .join("\n");
        let menu = screen_menu(&screen).expect("menu");
        assert_eq!(menu.options, ["No, exit", "Yes, I trust this folder"]);
        assert_eq!(menu.cursor, 1);
        assert_eq!(
            menu.question,
            "Accessing workspace:\n/tmp/sy-probe\nSecurity guide"
        );
    }

    #[test]
    fn screen_menu_ignores_an_idle_input_box() {
        let screen = [
            "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}",
            "\u{276f}\u{a0}",
            "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}",
            "  ctx 18k/1.0M 2%",
        ]
        .join("\n");
        assert_eq!(screen_menu(&screen), None);
    }

    /// The end of an idle Claude Code screen with `input` in its box.
    fn claude_screen(input: &str) -> String {
        [
            "\x1b[0m\x1b[38;2;153;153;153m\u{273b}\x1b[0m Brewed for 2m\r",
            "\r",
            "\x1b[0m\x1b[38;2;136;136;136m\u{2500}\u{2500}\u{2500}\r",
            &format!("\u{276f}\u{a0}{input}\r"),
            "\x1b[0m\x1b[38;2;136;136;136m\u{2500}\u{2500}\u{2500}\r",
            "  \x1b[0m\x1b[38;2;153;153;153mctx 58k/1.0M 6% \x1b[0m\x1b[2m\x1b[38;2;153;153;153m|\x1b[0m\r",
        ]
        .join("\n")
    }

    #[test]
    fn dim_text_in_claudes_input_box_is_its_suggestion() {
        let screen = claude_screen("\x1b[0m\x1b[2mpoint rex at\x1b[1Cthe worktree\x1b[0m");
        assert_eq!(
            suggestion(&screen).as_deref(),
            Some("point rex at the worktree")
        );
    }

    #[test]
    fn typed_or_empty_input_is_no_suggestion() {
        assert_eq!(suggestion(&claude_screen("\x1b[0mfix the bug")), None);
        assert_eq!(suggestion(&claude_screen("\x1b[0m")), None);
        assert_eq!(suggestion("no prompt here"), None);
        // A 2 inside a colour isn't dim.
        assert_eq!(suggestion(&claude_screen("\x1b[38;2;2;2;2mtyped")), None);
    }

    /// Steps of a real Antigravity `transcript_full.jsonl`.
    const AGY_LOG: &str = concat!(
        r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-11-21T14:39:11Z","content":"<USER_REQUEST>\nRun 'ls' with the shell tool, then reply with one word.\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-11-21T09:39:11-05:00.\n</ADDITIONAL_METADATA>"}"#,
        "\n",
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-21T14:39:11Z","model":"gemini-3.8-flash-low","input_tokens":8761,"cache_read_tokens":0,"output_tokens":34,"tool_calls":[{"name":"run_command","args":{"CommandLine":"ls","WaitMsBeforeAsync":5000,"toolSummary":"Run ls"}},{"name":"read_file","args":{"Path":"/r/a.txt"}}]}"#,
        "\n",
        r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-11-21T14:39:13Z","content":"Command exited with code 0.\n\nCommand output:\na.txt\r\n"}"#,
        "\n",
        r#"{"step_index":3,"source":"SYSTEM","type":"ERROR_MESSAGE","status":"DONE","created_at":"2026-11-21T14:39:13Z","error":"UNAVAILABLE"}"#,
        "\n",
        r#"{"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-21T14:39:13Z","model":"claude-sonnet-4-6","input_tokens":2164,"cache_read_tokens":6720,"output_tokens":1,"content":"Done"}"#,
        "\n",
    );

    #[test]
    fn agy_logs_give_requests_responses_and_tool_calls() {
        assert_eq!(
            entries(AGY_LOG, "agy"),
            vec![
                (
                    "user",
                    "Run 'ls' with the shell tool, then reply with one word.".to_string()
                ),
                ("tool", "run_command: Run ls".to_string()),
                ("tool", "read_file: /r/a.txt".to_string()),
                ("assistant", "Done".to_string()),
            ]
        );
        assert_eq!(tokens(AGY_LOG, "agy"), Some(2164 + 6720 + 1));
        assert_eq!(model(AGY_LOG, "agy").as_deref(), Some("claude-sonnet-4-6"));
        assert_eq!(title(AGY_LOG, "agy"), None);
        assert_eq!(wake(AGY_LOG, "agy", 0), None);
    }

    #[test]
    fn long_agy_responses_are_not_truncated_at_old_limit() {
        let reply = "a".repeat(10_000);
        let log = json!({
            "step_index": 0,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "content": reply,
        })
        .to_string();
        let got = entries(&log, "agy");
        assert_eq!(got, vec![("assistant", reply)]);

        let huge = "b".repeat(TEXT + 50);
        let huge_log = json!({
            "step_index": 1,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "content": huge,
        })
        .to_string();
        let got_huge = entries(&huge_log, "agy");
        assert_eq!(got_huge.len(), 1);
        assert_eq!(got_huge[0].0, "assistant");
        assert!(got_huge[0].1.ends_with('…'));
        assert_eq!(got_huge[0].1.chars().count(), TEXT + 1);
    }

    #[test]
    fn claude_logs_give_messages_tool_calls_and_questions() {
        let log = [
            json!({"type":"user","message":{"role":"user","content":"Fix the bug"}}),
            json!({"type":"user","isMeta":true,"message":{"role":"user","content":"hidden"}}),
            json!({"type":"user","message":{"role":"user","content":"<command-name>/clear</command-name>"}}),
            json!({"type":"assistant","message":{"content":[
                {"type":"thinking","thinking":"hmm"},
                {"type":"text","text":"Looking."},
                {"type":"tool_use","name":"Bash","input":{"command":"cargo test\nmore","description":"Run tests"}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}),
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"AskUserQuestion","input":{
                "questions":[{"question":"Which?","options":[{"label":"A","description":"first"},{"label":"B"}]}]}}]}}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        assert_eq!(
            entries(&log, "claude"),
            [
                ("user", "Fix the bug".to_string()),
                ("assistant", "Looking.".to_string()),
                ("tool", "Bash: Run tests".to_string()),
                ("ask", "Which?\n  - A: first\n  - B".to_string()),
            ]
        );
    }

    #[test]
    fn the_last_turn_gives_the_context_used() {
        let claude = [
            json!({"type":"assistant","message":{"usage":{"input_tokens":1,"output_tokens":1}}}),
            json!({"type":"assistant","message":{"usage":{
                "input_tokens":10,"output_tokens":5,"cache_read_input_tokens":1000,"cache_creation_input_tokens":200}}}),
            json!({"type":"assistant","isSidechain":true,"message":{"usage":{"input_tokens":99}}}),
            json!({"type":"user","message":{"content":"next"}}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        assert_eq!(tokens(&claude, "claude"), Some(1215));
        let pi = json!({"type":"message","message":{"role":"assistant","usage":{
            "input":3,"output":4,"cacheRead":50,"cacheWrite":6,"totalTokens":63}}})
        .to_string();
        assert_eq!(tokens(&pi, "pi"), Some(63));
        assert_eq!(tokens("{\"type\":\"user\"}", "claude"), None);
    }

    #[test]
    fn a_rename_wins_over_claudes_own_title() {
        let ai = |t: &str| format!(r#"{{"type":"ai-title","aiTitle":"{t}","sessionId":"s"}}"#);
        let log = [
            ai("Old"),
            ai("Slack thread issue"),
            r#"{"type":"user"}"#.to_string(),
        ]
        .join("\n");
        assert_eq!(title(&log, "claude").as_deref(), Some("Slack thread issue"));
        let renamed = format!(
            "{log}\n{}\n{}",
            r#"{"type":"custom-title","customTitle":"My name","sessionId":"s"}"#,
            ai("Later")
        );
        assert_eq!(title(&renamed, "claude").as_deref(), Some("My name"));
        assert_eq!(title(&log, "pi"), None);
        assert_eq!(title(r#"{"type":"user"}"#, "claude"), None);
    }

    #[test]
    fn the_last_turn_gives_the_model() {
        let claude = [
            json!({"type":"assistant","message":{"model":"claude-sonnet-5-5"}}),
            json!({"type":"assistant","message":{"model":"claude-opus-5-5"}}),
            json!({"type":"assistant","isSidechain":true,"message":{"model":"claude-haiku-5-5"}}),
            json!({"type":"assistant","message":{"model":"<synthetic>"}}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        assert_eq!(model(&claude, "claude").as_deref(), Some("claude-opus-5-5"));
        let pi = [
            json!({"type":"message","message":{"role":"assistant","model":"gpt-6.1-sol"}}),
            json!({"type":"model_change","modelId":"claude-opus-5-5"}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        assert_eq!(model(&pi, "pi").as_deref(), Some("claude-opus-5-5"));
        assert_eq!(model("{\"type\":\"user\"}", "claude"), None);
    }

    #[test]
    fn a_wakeup_with_no_prompt_since_is_pending() {
        let call = |id: &str, ts: &str| {
            json!({"type":"assistant","timestamp":ts,"message":{"content":[{"type":"tool_use","id":id,
                "name":"ScheduleWakeup","input":{"delaySeconds":60,"reason":"CI is running"}}]}})
        };
        let result = |id: &str, ts: &str, text: &str| {
            json!({"type":"user","timestamp":ts,"message":{"content":[
                {"type":"tool_result","tool_use_id":id,"content":text}]}})
        };
        let text = json!({"type":"assistant","timestamp":"2026-11-14T20:00:05Z","message":{"content":[
            {"type":"text","text":"I'll check back."}]}});
        let log = |lines: &[Value]| {
            lines
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let at = rfc3339_secs("2026-11-14T20:00:00Z").unwrap();
        // The result's time wins over the delay asked for.
        let scheduled = log(&[
            call("a", "2026-11-14T20:00:00Z"),
            result(
                "a",
                "2026-11-14T20:00:01Z",
                "Next wakeup scheduled for 20:01:09 (in 68s). Nothing more to do",
            ),
            text.clone(),
        ]);
        assert_eq!(
            wake(&scheduled, "claude", 0),
            Some((at + 1 + 68, "CI is running".into()))
        );
        // No result yet: the delay asked for.
        assert_eq!(
            wake(&log(&[call("a", "2026-11-14T20:00:00Z")]), "claude", 0),
            Some((at + 60, "CI is running".into()))
        );
        // A prompt since (the timer's own, say) leaves nothing pending.
        let prompted = log(&[
            call("a", "2026-11-14T20:00:00Z"),
            result("a", "2026-11-14T20:00:01Z", "(in 68s)"),
            json!({"type":"user","timestamp":"2026-11-14T20:01:09Z","message":{"content":"check CI"}}),
            text.clone(),
        ]);
        assert_eq!(wake(&prompted, "claude", 0), None);
        // A failed call set nothing.
        let failed = log(&[
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a",
            "is_error":true,"content":"no"}]}}),
        ]);
        assert_eq!(
            wake(
                &(log(&[call("a", "2026-11-14T20:00:00Z")]) + "\n" + &failed),
                "claude",
                0
            ),
            None
        );
        assert_eq!(wake(&log(std::slice::from_ref(&text)), "claude", 0), None);
        assert_eq!(wake(&scheduled, "pi", 0), None);
        // A timer set before this agent process started died with the last.
        assert_eq!(wake(&scheduled, "claude", at + 1), None);
    }

    #[test]
    fn a_background_job_with_no_notification_yet_is_pending() {
        let job = |id: &str, ts: &str, command: &str, description: &str| {
            json!({"type":"assistant","timestamp":ts,"message":{"content":[{"type":"tool_use","id":id,"name":"Bash",
                "input":{"command":command,"description":description,"run_in_background":true}}]}})
        };
        let notified = |id: &str| {
            json!({"type":"user","message":{"content":format!(
                "<task-notification>\n<task-id>x</task-id>\n<tool-use-id>{id}</tool-use-id>\n<status>completed</status>")}})
        };
        let log = |lines: &[Value]| {
            lines
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let at = rfc3339_secs("2026-11-14T20:00:00Z").unwrap();
        let wait = job(
            "a",
            "2026-11-14T20:00:00Z",
            "sleep 300 && gh pr checks",
            "Wait five minutes",
        );
        let build = job("b", "2026-11-14T20:00:10Z", "cargo build", "Build");
        // A sleep says when; the one due first wins.
        assert_eq!(
            wake(&log(&[build.clone(), wait.clone()]), "claude", 0),
            Some((at + 300, "Wait five minutes (+1 more)".into()))
        );
        // Any other job has no time.
        assert_eq!(
            wake(
                &log(&[wait.clone(), build.clone(), notified("a")]),
                "claude",
                0
            ),
            Some((0, "Build".into()))
        );
        // A notification, queued or delivered, ends it; a prompt from John doesn't.
        let queued = json!({"type":"queue-operation","operation":"enqueue","content":"<tool-use-id>b</tool-use-id>"});
        let prompt = json!({"type":"user","message":{"content":"how's it going?"}});
        assert_eq!(
            wake(
                &log(&[wait.clone(), build.clone(), queued, prompt, notified("a")]),
                "claude",
                0
            ),
            None
        );
        assert_eq!(
            wake(&log(std::slice::from_ref(&build)), "claude", at + 60),
            None
        );
        assert_eq!(sleep_secs("sleep 5m"), Some(300));
        assert_eq!(sleep_secs("cd x; sleep 2h"), Some(7200));
        assert_eq!(sleep_secs("echo sleepy 3"), None);
    }

    #[test]
    fn pi_logs_give_messages_and_tool_calls() {
        let log = [
            json!({"type":"session","cwd":"/x"}),
            json!({"type":"message","message":{"role":"user","content":[{"type":"text","text":"Hi"}]}}),
            json!({"type":"message","message":{"role":"assistant","content":[
                {"type":"text","text":"Reading."},{"type":"toolCall","name":"read","arguments":{"path":"/a/b"}}]}}),
            json!({"type":"message","message":{"role":"toolResult","content":[{"type":"text","text":"data"}]}}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        assert_eq!(
            entries(&log, "pi"),
            [
                ("user", "Hi".to_string()),
                ("assistant", "Reading.".to_string()),
                ("tool", "read: /a/b".to_string())
            ]
        );
    }

    #[test]
    fn a_running_claude_agent_is_found_by_its_process() {
        let root =
            std::env::temp_dir().join(format!("switchyard-transcript-{}", std::process::id()));
        let projects = root.join("projects");
        std::fs::create_dir_all(projects.join("elsewhere")).unwrap();
        std::fs::create_dir_all(root.join("sessions")).unwrap();
        std::fs::write(root.join("sessions/42.json"), r#"{"sessionId":"live"}"#).unwrap();
        std::fs::write(projects.join("elsewhere/live.jsonl"), "").unwrap();
        // session_dir reads CLAUDE_CONFIG_DIR for the personal profile.
        let sessions = root.join("projects/-w");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join("old.jsonl"), "").unwrap();
        let found = with_claude_config(&root, || find("personal", "claude", "/w", "old", 42));
        assert_eq!(found, Some(projects.join("elsewhere/live.jsonl")));
        let found = with_claude_config(&root, || find("personal", "claude", "/w", "old", 7));
        assert_eq!(found, Some(sessions.join("old.jsonl")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn agy_log_isolates_concurrent_live_processes_and_falls_back_when_unavailable() {
        use std::os::unix::fs::symlink;

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "switchyard-agy-log-{}-{unique}",
            std::process::id()
        ));
        let make_log = |id: &str| {
            let dir = root.join("brain").join(id).join(".system_generated/logs");
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("transcript_full.jsonl");
            std::fs::write(&path, "").unwrap();
            path
        };
        let log_a = make_log("conv-a");
        let log_b = make_log("conv-b");
        let log_stale = make_log("conv-stale");

        let fd_a = root.join("fd-a");
        let fd_empty = root.join("fd-empty");
        std::fs::create_dir_all(&fd_a).unwrap();
        std::fs::create_dir_all(&fd_empty).unwrap();
        symlink(root.join("presence/conv-a.lock"), fd_a.join("15")).unwrap();

        // Live process with open presence lock resolves its exact log even when
        // last_conversations.json and agent_session point elsewhere.
        let found = agy_log_with(
            &root,
            crate::sessions::agy_conversation_from_fd_dir(&fd_a),
            || Some("conv-stale".into()),
            "conv-b",
        );
        assert_eq!(found, Some(log_a));

        // Live readable /proc/<pid>/fd with no lock/db yet (starting or /clear)
        // must NOT fall back to stale last_conversations.json or agent_session.
        let found = agy_log_with(
            &root,
            crate::sessions::agy_conversation_from_fd_dir(&fd_empty),
            || Some("conv-stale".into()),
            "conv-b",
        );
        assert_eq!(found, None);

        // Unavailable /proc/<pid>/fd (exited process / non-Linux) falls back to
        // agent_session first, then last_conversations.json.
        let missing = root.join("no-such-fd");
        let found = agy_log_with(
            &root,
            crate::sessions::agy_conversation_from_fd_dir(&missing),
            || Some("conv-stale".into()),
            "conv-b",
        );
        assert_eq!(found, Some(log_b));

        let found = agy_log_with(
            &root,
            crate::sessions::agy_conversation_from_fd_dir(&missing),
            || Some("conv-stale".into()),
            "",
        );
        assert_eq!(found, Some(log_stale));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn agy_ask_question_renders_as_ask_and_tracks_pending_question() {
        let ask_step = json!({
            "step_index": 1,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "content": "Two design questions:",
            "tool_calls": [{
                "name": "ask_question",
                "args": {
                    "questions": [
                        {
                            "question": "Pick one",
                            "options": ["(Recommended) Alpha", "Beta"],
                            "is_multi_select": false
                        },
                        {
                            "question": "Pick many",
                            "options": ["One", "Two"],
                            "is_multi_select": true
                        }
                    ]
                }
            }]
        })
        .to_string();

        assert_eq!(
            entries(&ask_step, "agy"),
            vec![
                ("assistant", "Two design questions:".to_string()),
                (
                    "ask",
                    "Pick one\n  - (Recommended) Alpha\n  - Beta\nPick many\n  - One\n  - Two"
                        .to_string()
                ),
            ]
        );
        assert_eq!(
            last_agy_question(&ask_step),
            Some(vec![
                PromptQuestion {
                    question: "Pick one".into(),
                    options: vec!["(Recommended) Alpha".into(), "Beta".into()],
                    multi_select: false,
                },
                PromptQuestion {
                    question: "Pick many".into(),
                    options: vec!["One".into(), "Two".into()],
                    multi_select: true,
                },
            ])
        );

        // Once the planner responds again (or a user message follows), the
        // earlier ask_question is no longer pending.
        let answered = format!(
            "{ask_step}\n{}\n{}",
            json!({"step_index": 2, "source": "MODEL", "type": "GENERIC", "status": "DONE", "content": "A1: Alpha"}),
            json!({"step_index": 3, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "content": "Got it."}),
        );
        assert_eq!(last_agy_question(&answered), None);
    }

    #[test]
    fn claude_checks_extract_outcomes_and_dedup_to_latest() {
        let log = [
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"git status"}},
                {"type":"tool_use","id":"t2","name":"Bash","input":{"command":"cd /repo && cargo test --workspace 2>&1 | tail -n 20"}}
            ]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"t1","content":"clean"},
                {"type":"tool_result","tool_use_id":"t2","is_error":true,"content":"1 failed"}
            ]}}),
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"t3","name":"Bash","input":{"command":"cargo clippy --workspace --all-targets -- -D warnings"}},
                {"type":"tool_use","id":"t4","name":"Bash","input":{"command":"cargo test --workspace"}}
            ]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"t3","is_error":false,"content":"ok"},
                {"type":"tool_result","tool_use_id":"t4","content":"ok"}
            ]}}),
            // Sidechain calls are ignored.
            json!({"type":"assistant","isSidechain":true,"message":{"content":[
                {"type":"tool_use","id":"t5","name":"Bash","input":{"command":"pytest"}}
            ]}}),
        ]
        .map(|v| v.to_string())
        .join("\n");

        assert_eq!(
            checks(&log, "claude"),
            vec![
                CheckRun {
                    command: "cargo clippy --workspace --all-targets -- -D warnings".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "cargo test --workspace".into(),
                    passed: Some(true),
                },
            ]
        );
    }

    #[test]
    fn pi_checks_extract_tool_call_and_result() {
        let log = [
            json!({"type":"message","message":{"role":"assistant","content":[
                {"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"ls -la"}},
                {"type":"toolCall","id":"c2","name":"bash","arguments":{"command":"nix flake check"}},
                {"type":"toolCall","id":"c3","name":"bash","arguments":{"command":"cargo fmt --all -- --check"}}
            ]}}),
            json!({"type":"message","message":{"role":"toolResult","toolCallId":"c1","isError":false,"content":[{"type":"text","text":"files"}]}}),
            json!({"type":"message","message":{"role":"toolResult","toolCallId":"c2","isError":true,"content":[{"type":"text","text":"failed"}]}}),
            json!({"type":"message","message":{"role":"toolResult","toolCallId":"c3","isError":false,"content":[{"type":"text","text":"ok"}]}}),
        ]
        .map(|v| v.to_string())
        .join("\n");

        assert_eq!(
            checks(&log, "pi"),
            vec![
                CheckRun {
                    command: "nix flake check".into(),
                    passed: Some(false),
                },
                CheckRun {
                    command: "cargo fmt --all -- --check".into(),
                    passed: Some(true),
                },
            ]
        );
    }

    #[test]
    fn agy_checks_handle_headers_background_truncated_and_file_reads() {
        let log = [
            json!({"step_index":1,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"git status"}},
                {"name":"read_file","args":{"Path":"/repo/src/lib.rs"}},
                {"name":"run_command","args":{"CommandLine":"cargo clippy --workspace"}},
                {"name":"run_command","args":{"CommandLine":"cargo build --workspace"}},
                {"name":"run_command","args":{"CommandLine":"cargo test --workspace"}}
            ]}),
            json!({"step_index":2,"type":"GENERIC","content":"Created At: 2026-12-02T12:00:00-05:00\nCompleted At: 2026-12-02T12:00:01-05:00\nCommand exited with code 0.\n\nCommand output:\nclean"}),
            // File body contains "Command exited with code 0." — must NOT match or pop.
            json!({"step_index":3,"type":"GENERIC","content":"Created At: 2026-12-02T12:00:01-05:00\nCompleted At: 2026-12-02T12:00:01-05:00\nShowing lines 1-10 of 10\n// Command exited with code 0."}),
            // Background task pops clippy with passed: None.
            json!({"step_index":4,"type":"GENERIC","content":"Created At: 2026-12-02T12:00:01-05:00\nCompleted At: 2026-12-02T12:00:02-05:00\nTool is running as a background task with task id: bg-1"}),
            // Truncated output without exit code pops build with passed: None.
            json!({"step_index":5,"type":"GENERIC","content":"The tool's output was truncated due to being too long."}),
            // Exit code 101 lands accurately on cargo test, not an earlier command.
            json!({"step_index":6,"type":"GENERIC","content":"Created At: 2026-12-02T12:00:02-05:00\nCompleted At: 2026-12-02T12:00:05-05:00\nCommand exited with code 101.\n\nCommand output:\ntest failed"}),
            json!({"step_index":7,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"cargo test --workspace"}}
            ]}),
            json!({"step_index":8,"type":"GENERIC","content":"Created At: 2026-12-02T12:01:00-05:00\nCompleted At: 2026-12-02T12:01:05-05:00\nCommand exited with code 0.\n\nCommand output:\nok"}),
        ]
        .map(|v| v.to_string())
        .join("\n");

        assert_eq!(
            checks(&log, "agy"),
            vec![
                CheckRun {
                    command: "cargo clippy --workspace".into(),
                    passed: None,
                },
                CheckRun {
                    command: "cargo build --workspace".into(),
                    passed: None,
                },
                CheckRun {
                    command: "cargo test --workspace".into(),
                    passed: Some(true),
                },
            ]
        );
    }

    #[test]
    fn agy_checks_resolve_background_completions_and_interleaved_starts() {
        let log = [
            // Interleaved PLANNER_RESPONSE arrives before the first background GENERIC.
            json!({"step_index":1,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"nix --extra-experimental-features 'nix-command flakes' develop --command bash -c 'cargo fmt --all --check && cargo test --workspace'"}}
            ]}),
            json!({"step_index":2,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"nix --extra-experimental-features 'nix-command flakes' flake check"}}
            ]}),
            json!({"step_index":3,"type":"GENERIC","content":"Tool is running as a background task with task id: conv/task-1\nTask Description: nix --extra-experimental-features 'nix-command flakes' develop --command bash -c 'cargo fmt --all --check && cargo test --workspace'\nTask logs are available at: /tmp/1.log"}),
            json!({"step_index":4,"type":"GENERIC","content":"Tool is running as a background task with task id: conv/task-2\nTask Description: nix --extra-experimental-features 'nix-command flakes' flake check\nTask logs are available at: /tmp/2.log"}),
            // Plain completion for task-1 and truncated-preview completion for task-2.
            json!({"step_index":5,"type":"SYSTEM_MESSAGE","content":"<SYSTEM_MESSAGE>\n[Message] content=Task id \"conv/task-1\" finished with result:\nCreated At: 2026-12-02T12:00:00-05:00\nCompleted At: 2026-12-02T12:00:10-05:00\nCommand exited with code 0.\n\nCommand output:\nok\n</SYSTEM_MESSAGE>"}),
            json!({"step_index":6,"type":"SYSTEM_MESSAGE","content":"<SYSTEM_MESSAGE>\n[Message] content=Task id \"conv/task-2\" finished with result:\nThe tool's output was truncated due to being too long.\n\nHere is a preview with the middle of the output truncated:\nCommand exited with code 0.\n\nCommand output:\nok\n</SYSTEM_MESSAGE>"}),
        ]
        .map(|v| v.to_string())
        .join("\n");

        assert_eq!(
            checks(&log, "agy"),
            vec![
                CheckRun {
                    command: "cargo fmt --all --check".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "cargo test --workspace".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "nix flake check".into(),
                    passed: Some(true),
                },
            ]
        );
    }

    #[test]
    fn unwrap_wrappers_supersede_covered_failures_and_keep_real_ones() {
        let runs = vec![
            // Earlier failures covered by later equal-or-broader passes.
            CheckRun {
                command: "mise -C /repo exec -- cargo fmt --all && cargo test --workspace".into(),
                passed: Some(false),
            },
            CheckRun {
                command: "nix flake check".into(),
                passed: Some(false),
            },
            // Uncovered real failures that must remain.
            CheckRun {
                command: "cargo test --workspace --release".into(),
                passed: Some(false),
            },
            CheckRun {
                command: "cargo test --workspace --features extra".into(),
                passed: Some(false),
            },
            CheckRun {
                command: "cargo clippy --workspace --all-targets -- -D warnings".into(),
                passed: Some(false),
            },
            // Later passes.
            CheckRun {
                command: "git status --short && nix --extra-experimental-features 'nix-command flakes' develop --command bash -c 'cargo fmt --all --check && cargo test --workspace'".into(),
                passed: Some(true),
            },
            CheckRun {
                command: "nix --extra-experimental-features 'nix-command flakes' flake check".into(),
                passed: Some(true),
            },
            // Narrower clippy pass must NOT supersede `--all-targets -- -D warnings`.
            CheckRun {
                command: "cargo clippy --workspace".into(),
                passed: Some(true),
            },
        ];

        assert_eq!(
            normalize_checks(runs),
            vec![
                CheckRun {
                    command: "cargo test --workspace --release".into(),
                    passed: Some(false),
                },
                CheckRun {
                    command: "cargo test --workspace --features extra".into(),
                    passed: Some(false),
                },
                CheckRun {
                    command: "cargo clippy --workspace --all-targets -- -D warnings".into(),
                    passed: Some(false),
                },
                CheckRun {
                    command: "cargo fmt --all --check".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "cargo test --workspace".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "nix flake check".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "cargo clippy --workspace".into(),
                    passed: Some(true),
                },
            ]
        );
    }

    #[test]
    fn cargo_fmt_and_narrow_scope_superseding_rules() {
        // Passing `cargo fmt --all` must NOT supersede a failing `cargo fmt --all --check`.
        let fmt_not_covered = normalize_checks(vec![
            CheckRun {
                command: "cargo fmt --all --check".into(),
                passed: Some(false),
            },
            CheckRun {
                command: "cargo fmt --all".into(),
                passed: Some(true),
            },
        ]);
        assert_eq!(
            fmt_not_covered,
            vec![
                CheckRun {
                    command: "cargo fmt --all --check".into(),
                    passed: Some(false),
                },
                CheckRun {
                    command: "cargo fmt --all".into(),
                    passed: Some(true),
                },
            ]
        );

        // Passing `cargo fmt --all --check` DOES supersede a failing `cargo fmt --all`.
        let fmt_covered = normalize_checks(vec![
            CheckRun {
                command: "cargo fmt --all".into(),
                passed: Some(false),
            },
            CheckRun {
                command: "cargo fmt --all --check".into(),
                passed: Some(true),
            },
        ]);
        assert_eq!(
            fmt_covered,
            vec![CheckRun {
                command: "cargo fmt --all --check".into(),
                passed: Some(true),
            }]
        );

        // Narrower `-p` pass must NOT supersede failing `--workspace`, while a partially
        // covered failed compound prunes the covered sub-check and keeps only the uncovered one.
        let narrow = normalize_checks(vec![
            CheckRun {
                command: "cargo test --workspace".into(),
                passed: Some(false),
            },
            CheckRun {
                command: "cargo fmt --all && cargo check --workspace".into(),
                passed: Some(false),
            },
            CheckRun {
                command: "cargo test -p switchyard-core".into(),
                passed: Some(true),
            },
            CheckRun {
                command: "cargo fmt --all --check".into(),
                passed: Some(true),
            },
        ]);
        assert_eq!(
            narrow,
            vec![
                CheckRun {
                    command: "cargo test --workspace".into(),
                    passed: Some(false),
                },
                CheckRun {
                    command: "cargo check --workspace".into(),
                    passed: Some(false),
                },
                CheckRun {
                    command: "cargo test -p switchyard-core".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "cargo fmt --all --check".into(),
                    passed: Some(true),
                },
            ]
        );
    }

    #[test]
    fn failed_compound_prunes_covered_subchecks_and_drops_when_empty() {
        // Regression for switchyard-tab-picker typo vs switchyard-tabs pass:
        // covered `cargo fmt --all` and `cargo clippy ...` are pruned so only
        // the uncovered sub-check remains failed.
        let partial = normalize_checks(vec![
            CheckRun {
                command: "cargo fmt --all && cargo test -p switchyard-tab-picker && cargo clippy --workspace --all-targets -- -D warnings".into(),
                passed: Some(false),
            },
            CheckRun {
                command: "cargo fmt --all --check && cargo test -p switchyard-tabs && cargo clippy --workspace --all-targets -- -D warnings".into(),
                passed: Some(true),
            },
        ]);
        assert_eq!(
            partial,
            vec![
                CheckRun {
                    command: "cargo test -p switchyard-tab-picker".into(),
                    passed: Some(false),
                },
                CheckRun {
                    command: "cargo fmt --all --check".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "cargo test -p switchyard-tabs".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "cargo clippy --workspace --all-targets -- -D warnings".into(),
                    passed: Some(true),
                },
            ]
        );

        // Once the remaining uncovered sub-check is covered by a broader pass,
        // the surviving failed entry is dropped completely.
        let mut completed = partial;
        completed.push(CheckRun {
            command: "cargo test --workspace".into(),
            passed: Some(true),
        });
        assert_eq!(
            normalize_checks(completed),
            vec![
                CheckRun {
                    command: "cargo fmt --all --check".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "cargo clippy --workspace --all-targets -- -D warnings".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "cargo test --workspace".into(),
                    passed: Some(true),
                },
            ]
        );
    }

    #[test]
    fn setup_failures_are_ignored_across_harnesses_while_real_failures_remain() {
        // Agy: direct GENERIC + background SYSTEM_MESSAGE truncated preview + real failure.
        let agy_log = [
            json!({"step_index":1,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"cargo test --workspace"}},
                {"name":"run_command","args":{"CommandLine":"cargo test -p switchyard-tab-picker"}},
                {"name":"run_command","args":{"CommandLine":"cargo clippy --workspace --all-targets -- -D warnings"}}
            ]}),
            json!({"step_index":2,"type":"GENERIC","content":"Command exited with code 1.\n\nCommand output:\nmise ERROR No version is set for shim: cargo\n"}),
            json!({"step_index":3,"type":"GENERIC","content":"Tool is running as a background task with task id: conv/pkg-1\nTask Description: cargo test -p switchyard-tab-picker\nTask logs are available at: /tmp/pkg.log"}),
            json!({"step_index":4,"type":"GENERIC","content":"Command exited with code 101.\n\nCommand output:\nerror: could not compile `switchyard-core` (lib) due to 1 previous error\n"}),
            json!({"step_index":5,"type":"SYSTEM_MESSAGE","content":"<SYSTEM_MESSAGE>\n[Message] content=Task id \"conv/pkg-1\" finished with result:\nThe tool's output was truncated due to being too long.\n\nHere is a preview with the middle of the output truncated:\nCommand exited with code 101.\n\nCommand output:\nerror: package ID specification `switchyard-tab-picker` did not match any packages\n</SYSTEM_MESSAGE>"}),
        ]
        .map(|v| v.to_string())
        .join("\n");

        assert_eq!(
            checks(&agy_log, "agy"),
            vec![CheckRun {
                command: "cargo clippy --workspace --all-targets -- -D warnings".into(),
                passed: Some(false),
            }]
        );

        // Claude: disabled Nix feature dropped; real test failure containing a mise line kept.
        let claude_log = [
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"c1","name":"Bash","input":{"command":"nix flake check"}},
                {"type":"tool_use","id":"c2","name":"Bash","input":{"command":"cargo test -p switchyard-core"}}
            ]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"c1","is_error":true,"content":"Exit code 1\nerror: experimental Nix feature 'flakes' is disabled; add '--extra-experimental-features flakes'"},
                {"type":"tool_result","tool_use_id":"c2","is_error":true,"content":"test result: FAILED. 0 passed; 1 failed;\nmise ERROR No version is set for shim: cargo"}
            ]}}),
        ]
        .map(|v| v.to_string())
        .join("\n");

        assert_eq!(
            checks(&claude_log, "claude"),
            vec![CheckRun {
                command: "cargo test -p switchyard-core".into(),
                passed: Some(false),
            }]
        );

        // Pi: unknown Cargo package ID dropped; real failure kept.
        let pi_log = [
            json!({"type":"message","message":{"role":"assistant","content":[
                {"type":"toolCall","id":"p1","name":"bash","arguments":{"command":"cargo test -p nonexistent"}},
                {"type":"toolCall","id":"p2","name":"bash","arguments":{"command":"cargo test --workspace"}}
            ]}}),
            json!({"type":"message","message":{"role":"toolResult","toolCallId":"p1","isError":true,"content":[{"type":"text","text":"error: package ID specification `nonexistent` did not match any packages"}]}}),
            json!({"type":"message","message":{"role":"toolResult","toolCallId":"p2","isError":true,"content":[{"type":"text","text":"test result: FAILED. 1 failed"}]}}),
        ]
        .map(|v| v.to_string())
        .join("\n");

        assert_eq!(
            checks(&pi_log, "pi"),
            vec![CheckRun {
                command: "cargo test --workspace".into(),
                passed: Some(false),
            }]
        );
    }

    #[test]
    fn non_and_shell_separators_do_not_falsely_mark_preceding_checks_passed() {
        let runs = normalize_checks(vec![
            CheckRun {
                command: "cargo test --workspace || true".into(),
                passed: Some(true),
            },
            CheckRun {
                command: "cargo fmt --all; cargo clippy --workspace".into(),
                passed: Some(true),
            },
        ]);
        assert_eq!(
            runs,
            vec![
                CheckRun {
                    command: "cargo test --workspace".into(),
                    passed: None,
                },
                CheckRun {
                    command: "cargo fmt --all".into(),
                    passed: None,
                },
                CheckRun {
                    command: "cargo clippy --workspace".into(),
                    passed: Some(true),
                },
            ]
        );
    }

    #[test]
    fn trailing_non_check_failure_does_not_mark_passing_check_failed() {
        // Agy: `cargo build --bin marvin` finishes cleanly, then the trailing
        // Playwright bash script fails with ERR_MODULE_NOT_FOUND; a real failure
        // before `git status -sb` still fails, and an inconclusive trailing script
        // failure (no Cargo Finished line, no check failure) stays unknown.
        let agy_log = [
            json!({"step_index":1,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"cargo build --bin marvin && mkdir -p /tmp/scratch && bash -c '\n  set -euo pipefail\n  node -e \"import(\\\"playwright\\\")\"\n'"}},
                {"name":"run_command","args":{"CommandLine":"npm run build && ./scripts/smoke.sh"}},
                {"name":"run_command","args":{"CommandLine":"mise run lint && mise run test && git status -sb"}},
                {"name":"run_command","args":{"CommandLine":"bash -c 'cargo build --bin tool && ./target/debug/tool --check'"}}
            ]}),
            json!({"step_index":2,"type":"GENERIC","content":"Created At: 2026-12-07T11:53:10-05:00\nCompleted At: 2026-12-07T11:53:14-05:00\nCommand exited with code 1.\n\nCommand output:\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.11s\nnode:internal/modules/package_json_reader:331\nError [ERR_MODULE_NOT_FOUND]: Cannot find package 'playwright'"}),
            json!({"step_index":3,"type":"GENERIC","content":"Command exited with code 7.\n\nCommand output:\n✓ built in 1.2s\ncurl: (7) Failed to connect to 127.0.0.1 port 4491"}),
            json!({"step_index":4,"type":"GENERIC","content":"Command exited with code 1.\n\nCommand output:\n[test] $ cargo test\ntest result: FAILED. 10 passed; 1 failed; 0 ignored\n[test] ERROR task failed"}),
            json!({"step_index":5,"type":"GENERIC","content":"Tool is running as a background task with task id: conv/bg-build\nTask Description: bash -c 'cargo build --bin tool && ./target/debug/tool --check'\nTask logs are available at: /tmp/bg.log"}),
            json!({"step_index":6,"type":"SYSTEM_MESSAGE","content":"<SYSTEM_MESSAGE>\n[Message] content=Task id \"conv/bg-build\" finished with result:\nCommand exited with code 1.\n\nCommand output:\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.25s\nerror: unknown flag --check\n</SYSTEM_MESSAGE>"}),
        ]
        .map(|v| v.to_string())
        .join("\n");

        assert_eq!(
            checks(&agy_log, "agy"),
            vec![
                CheckRun {
                    command: "cargo build --bin marvin".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "npm run build".into(),
                    passed: None,
                },
                CheckRun {
                    command: "mise run lint && mise run test".into(),
                    passed: Some(false),
                },
                CheckRun {
                    command: "cargo build --bin tool".into(),
                    passed: Some(true),
                },
            ]
        );

        // Claude: `cargo build` succeeds before trailing script fails, while a
        // real compile error before the trailing script remains failed.
        let claude_log = [
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"c1","name":"Bash","input":{"command":"cargo build --bin ok && ./smoke.sh"}},
                {"type":"tool_use","id":"c2","name":"Bash","input":{"command":"cargo build --bin bad && ./smoke.sh"}}
            ]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"c1","is_error":true,"content":"    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.20s\nError: Cannot find module 'playwright'"},
                {"type":"tool_result","tool_use_id":"c2","is_error":true,"content":"error[E0308]: mismatched types\nerror: could not compile `bad` (bin \"bad\") due to 1 previous error"}
            ]}}),
        ]
        .map(|v| v.to_string())
        .join("\n");

        assert_eq!(
            checks(&claude_log, "claude"),
            vec![
                CheckRun {
                    command: "cargo build --bin ok".into(),
                    passed: Some(true),
                },
                CheckRun {
                    command: "cargo build --bin bad".into(),
                    passed: Some(false),
                },
            ]
        );

        // Pi: `cargo test` followed by a failing `git commit` stays unknown (never
        // promoted to pass just because Cargo printed `Finished`, and never marked
        // failed without a test failure line).
        let pi_log = [
            json!({"type":"message","message":{"role":"assistant","content":[
                {"type":"toolCall","id":"p1","name":"bash","arguments":{"command":"cargo test --workspace && git commit -m wip"}}
            ]}}),
            json!({"type":"message","message":{"role":"toolResult","toolCallId":"p1","isError":true,"content":[{"type":"text","text":"    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.40s\ntest result: ok. 12 passed; 0 failed;\nnothing to commit, working tree clean"}]}}),
        ]
        .map(|v| v.to_string())
        .join("\n");

        assert_eq!(
            checks(&pi_log, "pi"),
            vec![CheckRun {
                command: "cargo test --workspace".into(),
                passed: None,
            }]
        );
    }

    #[test]
    fn switchyard_notices_are_classified_as_notice_across_harnesses() {
        let child_msg = "[switchyard] From your child task marvin/foo: ready for review";
        let settled = "[switchyard] Your child task marvin/foo is done. Its last message: \"ok\" Use read_task for more, or message_task to reply.";
        let checkpoint = "[switchyard] 70% checkpoint from your child task marvin/foo (before verification):\n- Done";
        let watchdog = "[switchyard watchdog] Detected a non-interactive stall (agent error; retry 1/3). Please check your current state.";

        let claude_log = [
            json!({"type":"user","message":{"content":"Start the work"}}),
            json!({"type":"user","message":{"content": child_msg}}),
            json!({"type":"user","message":{"content": settled}}),
            json!({"type":"user","message":{"content": checkpoint}}),
            json!({"type":"user","message":{"content": watchdog}}),
            json!({"type":"assistant","message":{"content":"Reviewing now."}}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        assert_eq!(
            entries(&claude_log, "claude"),
            vec![
                ("user", "Start the work".to_string()),
                ("notice", child_msg.to_string()),
                ("notice", settled.to_string()),
                ("notice", checkpoint.to_string()),
                ("notice", watchdog.to_string()),
                ("assistant", "Reviewing now.".to_string()),
            ]
        );

        let pi_log = [
            json!({"type":"message","message":{"role":"user","content":[{"type":"text","text":"Check child"}]}}),
            json!({"type":"message","message":{"role":"user","content":[{"type":"text","text": child_msg}]}}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        assert_eq!(
            entries(&pi_log, "pi"),
            vec![
                ("user", "Check child".to_string()),
                ("notice", child_msg.to_string()),
            ]
        );

        let agy_log = [
            json!({"type":"USER_INPUT","content": format!("<USER_REQUEST>\n{settled}\n</USER_REQUEST>")}),
            json!({"type":"USER_INPUT","content": "<USER_REQUEST>\nSounds good\n</USER_REQUEST>"}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        assert_eq!(
            entries(&agy_log, "agy"),
            vec![
                ("notice", settled.to_string()),
                ("user", "Sounds good".to_string()),
            ]
        );

        // A notice starts a new turn for current_turn_entries, just like a user entry.
        let log_json = json!({
            "entries": [
                {"kind": "user", "text": "Spawn child"},
                {"kind": "ask", "text": "Old question?"},
                {"kind": "notice", "text": settled},
                {"kind": "assistant", "text": "Child finished cleanly."}
            ]
        });
        let turn = current_turn_entries(&log_json);
        assert_eq!(turn.len(), 1);
        assert_eq!(turn[0]["text"], "Child finished cleanly.");
    }

    fn with_claude_config<T>(root: &Path, f: impl FnOnce() -> T) -> T {
        let before = std::env::var_os("CLAUDE_CONFIG_DIR");
        // SAFETY: only this test sets it.
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", root) };
        let out = f();
        match before {
            Some(v) => unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", v) },
            None => unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") },
        }
        out
    }
}
