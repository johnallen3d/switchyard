//! Names unnamed work at launch. `launch` asks for a name when the picker
//! left it blank: from the work item's title when there is one and its
//! tracker can say it, otherwise from the prompt. On macOS, the name first
//! comes from the on-device Foundation Model through Apple's `fm` CLI
//! (preinstalled from macOS 27; its license must have been accepted once with
//! `sudo fm license`). When `fm` is unavailable or fails — including on a
//! Linux control plane — `name_work` tries an ephemeral, toolless, hook-free,
//! no-retry, no-thinking `claude -p --model haiku` call requesting a single
//! JSON object, and falls back to an ephemeral, toolless `pi -p` call using
//! Pi's configured default model if `claude` fails or gives no grounded name. When no model
//! gives a usable grounded name, a work item's title, or else the prompt's
//! first words, becomes the name as it is (slugged). Harness errors are
//! returned as warnings so the UI can toast them without blocking the launch.
//!
//! The model makes up a name when the text gives it nothing to go on (a
//! bare link and a slash command become `fix/crash-fix`, echoing its
//! instructions), so:
//!
//! - A prompt names work only when it is `nameable`: enough words of its
//!   own once links, paths, slash commands and code are dropped (see
//!   `prose`). The picker asks for a name otherwise, and `name_work` gives
//!   none.
//! - An answer counts only when it is `grounded`: some specific word of its
//!   slug (not a prefix or a generic word like `fix` or `issue`) appears in
//!   the text, near enough (see `same_word`).
//!
//! On macOS, the picker also asks the on-device model for a name as the
//! prompt is typed (`suggest_name`), so Enter rarely waits on the model at
//! launch.

use std::process::Command;
use std::time::Duration;

use serde_json::Value;

use crate::links::{BoundedRun, Tracker, bounded_output, bounded_run, gh_title, parse_ref};
use crate::naming::{name_char, name_problem};
use crate::rex::diagnose;

/// How long one `fm` call may take; a warm call can take 4 seconds, and a
/// cold one longer.
const FM_TIMEOUT: Duration = Duration::from_secs(15);
/// How long one `claude -p` naming call may take before falling back to
/// `pi -p` or `prompt_name` / `title_name`, keeping synchronous launches snappy.
const CLAUDE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the backup `pi -p` naming call may take before falling back to
/// `prompt_name` / `title_name`.
const PI_TIMEOUT: Duration = Duration::from_secs(8);
/// Fast model alias for `claude -p` fallback naming.
const CLAUDE_MODEL: &str = "haiku";
/// Inline `--settings` override that disables user/plugin hooks and extended
/// thinking while still reading user `env`/auth from `--setting-sources user`.
const CLAUDE_NAMING_SETTINGS: &str = r#"{"disableAllHooks":true,"alwaysThinkingEnabled":false}"#;
/// Maximum length of a logged or toasted autoname error summary.
const MAX_DIAG_CHARS: usize = 200;
/// How long a work item's title lookup may take.
const TITLE_TIMEOUT: Duration = Duration::from_secs(10);
/// Prompt characters the model sees; its context is a few thousand tokens.
const MAX_INPUT_CHARS: usize = 2000;
/// The longest slug kept, cut at a word.
const MAX_SLUG_CHARS: usize = 40;
/// The prefixes a name may have; `feature` work is named by its slug alone
/// (see `naming::branch_and_slug`).
const PREFIXES: [&str; 5] = ["feature", "fix", "chore", "docs", "refactor"];
/// How many words of its own (see `content_words`) a prompt needs to name
/// work from.
const MIN_PROSE_WORDS: usize = 2;
/// Words that say nothing about which work is meant: they don't make a
/// prompt nameable, nor ground a name (with `GENERIC`).
const FILLER: &[&str] = &[
    "about", "after", "again", "all", "also", "and", "any", "are", "before", "but", "can", "check",
    "could", "did", "does", "doing", "done", "for", "from", "get", "give", "got", "had", "has",
    "have", "help", "here", "hey", "hello", "how", "into", "its", "just", "let", "lets", "like",
    "look", "make", "more", "need", "not", "now", "okay", "one", "our", "out", "please", "read",
    "really", "see", "should", "some", "take", "thank", "thanks", "that", "the", "then", "there",
    "these", "this", "those", "try", "very", "want", "was", "were", "what", "when", "where",
    "which", "who", "why", "will", "with", "would", "yeah", "yes", "you", "your",
];
/// Slug words too generic to show the model read the text: the model
/// reaches for them (and its instructions' examples) when it has nothing.
const GENERIC: &[&str] = &[
    "add", "bug", "change", "chore", "crash", "docs", "error", "feature", "fix", "improve",
    "issue", "problem", "refactor", "support", "task", "update", "work",
];
/// Letters two words must share at the start to count as one (`archive`
/// and `archiving`).
const STEM_CHARS: usize = 5;

const INSTRUCTIONS: &str = "Name a software task as a git branch. Pick the prefix by intent: \
fix for bugs and crashes, feature for new behaviour, docs for documentation, refactor for \
restructuring code, chore for maintenance. The slug names the specific thing being changed in \
2 to 5 lowercase kebab-case words, never a generic word alone. Examples: \"the login page \
rejects valid passwords\" -> fix / login-rejects-valid-passwords; \"let users export reports \
as CSV\" -> feature / csv-report-export.";

const JSON_INSTRUCTIONS: &str = "Name a software task as a git branch. Reply with ONLY a single \
JSON object and nothing else: {\"prefix\":\"...\",\"slug\":\"...\"}. Prefix must be one of: \
feature, fix, chore, docs, refactor (fix for bugs/crashes, feature for new behaviour, docs for \
documentation, refactor for restructuring, chore for maintenance). Slug is 2 to 5 lowercase \
kebab-case words naming the specific thing being changed, never a generic word alone. Examples: \
\"the login page rejects valid passwords\" -> {\"prefix\":\"fix\",\"slug\":\"login-rejects-valid-passwords\"}; \
\"let users export reports as CSV\" -> {\"prefix\":\"feature\",\"slug\":\"csv-report-export\"}.";

/// The structured output `fm respond --schema` must produce, as
/// `fm schema object --name WorkName --string prefix … --string slug …`
/// writes it.
const FM_SCHEMA: &str = r#"{
  "title": "WorkName",
  "type": "object",
  "additionalProperties": false,
  "required": ["prefix", "slug"],
  "x-order": ["prefix", "slug"],
  "properties": {
    "prefix": {"type": "string", "description": "one of: feature, fix, chore, docs, refactor"},
    "slug": {"type": "string", "description": "2 to 5 lowercase kebab-case words naming the specific change"}
  }
}"#;

/// A name for work that has none: from its work item's `title` when it has
/// one (the model's name, or the title itself slugged; see `item_title`),
/// otherwise from `prompt` (likewise) when it is `nameable`. None when
/// neither gives one.
#[must_use]
pub fn name_work(title: Option<&str>, prompt: &str) -> Option<String> {
    name_work_with_warnings(title, prompt).0
}

/// Like [`name_work`], also returning any user-facing warnings when a naming
/// harness failed (for example, an expired auth token on `claude -p` even when
/// `pi -p` or slug fallback still produced a name).
#[must_use]
pub fn name_work_with_warnings(title: Option<&str>, prompt: &str) -> (Option<String>, Vec<String>) {
    let mut warnings = Vec::new();
    if let Some(title) = title {
        let (suggested, w) = suggest_with_warnings(title);
        warnings.extend(w);
        if let Some(named) = suggested.or_else(|| title_name(title)) {
            return (Some(named), warnings);
        }
    }
    let prompt = prompt.trim();
    if nameable(prompt) {
        let (suggested, w) = suggest_with_warnings(prompt);
        warnings.extend(w);
        if let Some(named) = suggested.or_else(|| prompt_name(prompt)) {
            return (Some(named), warnings);
        }
    }
    (None, warnings)
}

/// The on-device model's name for work described by `prompt`, for the picker
/// to offer as it is typed; None when the prompt isn't `nameable`, off the
/// Mac, or when the model gives nothing `grounded`.
#[must_use]
pub fn suggest_name(prompt: &str) -> Option<String> {
    let prompt = prompt.trim();
    if nameable(prompt) {
        suggest_fm(prompt)
    } else {
        None
    }
}

/// Have the on-device model loaded, so the first `suggest_name` answers
/// sooner: one throwaway question, its answer ignored. Does nothing off
/// the Mac.
pub fn warm_up() {
    if cfg!(target_os = "macos") {
        let _ = bounded_output(
            Command::new("fm").args(["respond", "--no-stream", "--greedy"]),
            Some("ok"),
            FM_TIMEOUT,
        );
    }
}

/// Whether `prompt` says enough to name work from: at least
/// `MIN_PROSE_WORDS` words of its own (see `content_words`).
#[must_use]
pub fn nameable(prompt: &str) -> bool {
    content_words(&prose(prompt)).len() >= MIN_PROSE_WORDS
}

/// `text`'s prose: its words with fenced code blocks, links, paths (any
/// word with a slash, including backslash-escaped or quoted paths with
/// spaces), slash commands and `@file` mentions dropped, and backticks and
/// leading list marks stripped.
fn prose(text: &str) -> String {
    let mut words = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        for word in line_tokens(line) {
            let word = word.trim_matches('`');
            if word.contains('/') || word.contains('\\') || word.starts_with('@') {
                continue;
            }
            if word.starts_with("www.") || word.contains("://") {
                continue;
            }
            if word.chars().any(char::is_alphanumeric) {
                words.push(word);
            }
        }
    }
    words.join(" ")
}

/// Split `line` on unescaped whitespace while keeping shell-escaped spaces
/// (`\ `) and quoted path tokens (`'/path with spaces'`, `"/path ..."`) intact
/// so paths with spaces don't leak trailing filename fragments into `prose`.
fn line_tokens(line: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some(&(start, first)) = chars.peek() {
        if first.is_whitespace() {
            chars.next();
            continue;
        }
        if let Some(end) = quoted_path_end(line, start, first) {
            tokens.push(&line[start..end]);
            while chars.peek().is_some_and(|&(idx, _)| idx < end) {
                chars.next();
            }
            continue;
        }
        let mut end = line.len();
        while let Some((idx, ch)) = chars.next() {
            if ch == '\\' {
                if chars.peek().is_some_and(|&(_, next)| next.is_whitespace()) {
                    chars.next();
                }
                continue;
            }
            if ch.is_whitespace() {
                end = idx;
                break;
            }
        }
        tokens.push(&line[start..end]);
    }
    tokens
}

/// Byte end (exclusive) of a quoted path token starting at `start` with
/// `quote` (`'` or `"`), when the quoted text begins like a filesystem path
/// and closes on the same line.
fn quoted_path_end(line: &str, start: usize, quote: char) -> Option<usize> {
    if quote != '\'' && quote != '"' {
        return None;
    }
    let rest = &line[start + quote.len_utf8()..];
    let looks_like_path = rest.starts_with('/')
        || rest.starts_with("~/")
        || rest.starts_with("./")
        || rest.starts_with("../");
    if !looks_like_path {
        return None;
    }
    let close = rest.find(quote)?;
    Some(start + quote.len_utf8() + close + quote.len_utf8())
}

/// `text`'s words, lowercased and split at anything but letters and
/// digits.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
}

/// The words in `text` that could say which work is meant: three letters
/// or more, with a letter, and not `FILLER`.
fn content_words(text: &str) -> Vec<String> {
    words(text)
        .filter(|w| w.chars().count() >= 3 && w.chars().any(char::is_alphabetic))
        .filter(|w| !FILLER.contains(&w.as_str()))
        .collect()
}

/// Whether two lowercase words are the same word: equal, or sharing their
/// first `STEM_CHARS` letters (or all of the shorter, when that has three
/// or more), so `hangs` and `hang` or `archive` and `archiving` match.
fn same_word(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let n = a.chars().count().min(b.chars().count()).min(STEM_CHARS);
    n >= 3 && a.chars().take(n).eq(b.chars().take(n))
}

/// Whether `name`'s slug shows the model read `text`: one of its words,
/// other than prefixes, `FILLER` and `GENERIC` words, is a word of `text`.
fn grounded(name: &str, text: &str) -> bool {
    let slug = name.rsplit('/').next().unwrap_or(name);
    let said: Vec<String> = words(text).collect();
    content_words(slug)
        .iter()
        .filter(|w| !GENERIC.contains(&w.as_str()) && !PREFIXES.contains(&w.as_str()))
        .any(|w| said.iter().any(|s| same_word(w, s)))
}

/// A work item's title: a Fizzy card's from the Fizzy CLI, a GitHub issue
/// or PR's from gh under the project's profile. None for refs no tracker
/// places (a Linear key, say) or when the lookup fails.
#[must_use]
pub fn item_title(profile: &str, item: &str, tracker: &Tracker) -> Option<String> {
    link_title(profile, &parse_ref(item, tracker)?, tracker)
}

/// A link's title (see `item_title`), for `titles`' cache.
pub(crate) fn link_title(profile: &str, link: &Value, tracker: &Tracker) -> Option<String> {
    let number = link["ref"].as_str()?;
    let title = match link["system"].as_str()? {
        "fizzy" => {
            let mut cmd = Command::new("fizzy");
            cmd.args(["card", "show", number, "--jq", ".data.title"]);
            // The Fizzy CLI's profiles are named after their accounts.
            if let Some(account) = card_account(link).or(tracker.fizzy_account.clone()) {
                cmd.env("FIZZY_PROFILE", account);
            }
            bounded_output(&mut cmd, None, TITLE_TIMEOUT)?
        }
        "github" => {
            let (repo, n) = number.split_once('#')?;
            gh_title(profile, link["kind"].as_str()?, repo, n)?
        }
        _ => return None,
    };
    Some(title.trim().to_string()).filter(|t| !t.is_empty())
}

/// The account in a Fizzy card link's URL.
fn card_account(link: &Value) -> Option<String> {
    let rest = link["url"]
        .as_str()?
        .strip_prefix("https://app.fizzy.do/")?;
    rest.split('/')
        .next()
        .filter(|a| !a.is_empty())
        .map(String::from)
}

/// Ask an available model to name work described by `text`: macOS's on-device
/// `fm` first, then `claude -p --model haiku`, then `pi -p` as a backup
/// harness when `claude` fails or gives no usable grounded name.
fn suggest_with_warnings(text: &str) -> (Option<String>, Vec<String>) {
    if let Some(name) = suggest_fm(text) {
        return (Some(name), Vec::new());
    }
    let claude_err = match suggest_claude(text) {
        Ok(Some(name)) => return (Some(name), Vec::new()),
        Ok(None) => None,
        Err(e) => {
            diagnose(&format!("autoname claude failed: {e}"));
            Some(e)
        }
    };
    let pi_outcome = suggest_pi(text);
    if let Err(ref e) = pi_outcome {
        diagnose(&format!("autoname pi failed: {e}"));
    }
    combine_fallback(claude_err, pi_outcome)
}

/// Combine an optional `claude -p` error with the backup `pi -p` outcome into
/// a final suggestion and any user-facing warnings.
fn combine_fallback(
    claude_err: Option<String>,
    pi_outcome: Result<Option<String>, String>,
) -> (Option<String>, Vec<String>) {
    match pi_outcome {
        Ok(Some(name)) => (
            Some(name),
            claude_err
                .map(|e| format!("claude autoname failed (used pi): {e}"))
                .into_iter()
                .collect(),
        ),
        Ok(None) => (
            None,
            claude_err
                .map(|e| format!("claude autoname failed: {e}"))
                .into_iter()
                .collect(),
        ),
        Err(pi_err) => {
            let msg = match claude_err {
                Some(ce) => format!("autoname failed — claude: {ce}; pi: {pi_err}"),
                None => format!("pi autoname failed: {pi_err}"),
            };
            (None, vec![msg])
        }
    }
}

/// Ask macOS's on-device Foundation Model (`fm`) to name work described by
/// `text`.
fn suggest_fm(text: &str) -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let text: String = text.chars().take(MAX_INPUT_CHARS).collect();
    // `fm` reads the schema from a file; one per process keeps concurrent
    // launches from tripping over each other.
    let schema = std::env::temp_dir().join(format!(
        "switchyard-name-schema-{}.json",
        std::process::id()
    ));
    std::fs::write(&schema, FM_SCHEMA).ok()?;
    let mut cmd = Command::new("fm");
    cmd.args([
        "respond",
        "--no-stream",
        "--greedy",
        "--instructions",
        INSTRUCTIONS,
        "--schema",
    ])
    .arg(&schema);
    // The text goes in on stdin, so one starting with `-` stays text.
    let out = bounded_output(&mut cmd, Some(&text), FM_TIMEOUT);
    let _ = std::fs::remove_file(&schema);
    parse(&out?).filter(|name| grounded(name, &text))
}

/// Build the ephemeral, toolless, hook-free, no-retry, no-thinking `claude -p`
/// naming command.
fn claude_command() -> Command {
    let mut cmd = Command::new("claude");
    // Disable SDK retries (fail fast on 503/429), adaptive/extended thinking
    // (otherwise haiku burns hundreds of thinking tokens), and nonessential
    // startup traffic (telemetry / `/api/hello` probes). Avoid `--json-schema`,
    // which runs a 2-turn synthetic `StructuredOutput` tool loop (~7-8s) and
    // reliably trips `CLAUDE_TIMEOUT`.
    cmd.env_remove("CLAUDECODE")
        .env("CLAUDE_CODE_MAX_RETRIES", "0")
        .env("CLAUDE_CODE_DISABLE_ADAPTIVE_THINKING", "1")
        .env("MAX_THINKING_TOKENS", "0")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .args([
            "-p",
            "--model",
            CLAUDE_MODEL,
            "--no-session-persistence",
            "--tools",
            "",
            "--disable-slash-commands",
            "--strict-mcp-config",
            "--setting-sources",
            "user",
            "--settings",
            CLAUDE_NAMING_SETTINGS,
            "--system-prompt",
            JSON_INSTRUCTIONS,
            "--output-format",
            "json",
        ]);
    cmd
}

/// Ask `claude -p --model haiku` (ephemeral, toolless, single-turn JSON) to
/// name work described by `text`, for Linux control planes or when `fm`
/// didn't answer.
fn suggest_claude(text: &str) -> Result<Option<String>, String> {
    let text: String = text.chars().take(MAX_INPUT_CHARS).collect();
    let mut cmd = claude_command();
    // The text goes in on stdin, so one starting with `-` stays text.
    match bounded_run(&mut cmd, Some(&text), CLAUDE_TIMEOUT) {
        BoundedRun::Ok(out) => {
            if let Some(msg) = claude_error(&out) {
                return Err(msg);
            }
            Ok(parse_claude(&out).filter(|name| grounded(name, &text)))
        }
        BoundedRun::Failed {
            code,
            stdout,
            stderr,
        } => Err(cli_failure_reason(code, &stdout, &stderr)),
        BoundedRun::TimedOut => Err(format!("timed out after {}s", CLAUDE_TIMEOUT.as_secs())),
        BoundedRun::SpawnError(e) => Err(e.to_string()),
    }
}

/// Build the ephemeral, toolless, extension-free `pi -p` backup naming
/// command, using Pi's configured default provider and model.
fn pi_command(text: &str) -> Command {
    let mut cmd = Command::new("pi");
    // Prefix with `"Task:\n"` after `--` so input starting with `-` or `@`
    // is never parsed by `pi` as a flag or file reference.
    cmd.args([
        "-p",
        "--no-session",
        "--no-tools",
        "--no-extensions",
        "--no-mcp",
        "--no-skills",
        "--no-prompt-templates",
        "--no-context-files",
        "--thinking",
        "off",
        "--system-prompt",
        JSON_INSTRUCTIONS,
        "--",
    ])
    .arg(format!("Task:\n{text}"));
    cmd
}

/// Ask `pi -p` (ephemeral, toolless) to name work described by `text` when
/// `claude -p` failed or gave no grounded name.
fn suggest_pi(text: &str) -> Result<Option<String>, String> {
    let text: String = text.chars().take(MAX_INPUT_CHARS).collect();
    let mut cmd = pi_command(&text);
    match bounded_run(&mut cmd, None, PI_TIMEOUT) {
        BoundedRun::Ok(out) => Ok(parse_pi(&out).filter(|name| grounded(name, &text))),
        BoundedRun::Failed {
            code,
            stdout,
            stderr,
        } => Err(cli_failure_reason(code, &stdout, &stderr)),
        BoundedRun::TimedOut => Err(format!("timed out after {}s", PI_TIMEOUT.as_secs())),
        BoundedRun::SpawnError(e) => Err(e.to_string()),
    }
}

/// Extract a short single-line error message from `claude --output-format json`
/// output when `is_error` is true.
fn claude_error(stdout: &str) -> Option<String> {
    let v: Value = serde_json::from_str(stdout.trim()).ok()?;
    if v["is_error"].as_bool() != Some(true) {
        return None;
    }
    let msg = v["result"].as_str()?.trim();
    if msg.is_empty() {
        return None;
    }
    Some(single_line_cap(msg, MAX_DIAG_CHARS))
}

/// Summarize a non-zero naming CLI exit: prefer a structured `claude` JSON
/// `result` error, else the first non-empty stderr line, else the first
/// non-empty stdout line, else the exit code.
fn cli_failure_reason(code: Option<i32>, stdout: &str, stderr: &str) -> String {
    if let Some(msg) = claude_error(stdout) {
        return msg;
    }
    if let Some(line) = stderr.lines().map(str::trim).find(|l| !l.is_empty()) {
        return single_line_cap(line, MAX_DIAG_CHARS);
    }
    if let Some(line) = stdout.lines().map(str::trim).find(|l| !l.is_empty()) {
        return single_line_cap(line, MAX_DIAG_CHARS);
    }
    match code {
        Some(c) => format!("exit {c}"),
        None => "killed by signal".into(),
    }
}

/// Collapse whitespace to a single line and cap at `max` characters.
fn single_line_cap(text: &str, max: usize) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.chars().count() >= max {
            return out.chars().take(max).collect();
        }
    }
    out
}

/// A work item's title as a feature name, for when the model can't name it.
fn title_name(title: &str) -> Option<String> {
    Some(slug(title)).filter(|s| !s.is_empty() && name_problem(s).is_none())
}

/// A prompt's first words of prose (see `prose`) as a feature name, for
/// when the model can't name it. Line breaks separate words, rather than
/// joining them.
fn prompt_name(prompt: &str) -> Option<String> {
    title_name(&prose(prompt))
}

/// The work name in `claude --output-format json`'s envelope.
fn parse_claude(answer: &str) -> Option<String> {
    let v: Value = serde_json::from_str(answer.trim()).ok()?;
    if v["is_error"].as_bool() == Some(true) {
        return None;
    }
    if v["structured_output"].is_object() {
        return parse_value(&v["structured_output"]);
    }
    v["result"].as_str().and_then(parse_pi)
}

/// The work name in `pi -p`'s reply: bare JSON, or a JSON object inside a
/// markdown code fence or surrounding prose.
fn parse_pi(answer: &str) -> Option<String> {
    if let Some(name) = parse(answer) {
        return Some(name);
    }
    let start = answer.find('{')?;
    let end = answer.rfind('}')?;
    (end > start).then(|| parse(&answer[start..=end])).flatten()
}

/// The work name in `fm`'s JSON answer, cleaned up: a known prefix
/// (`feature` otherwise) and a lowercase kebab-case slug, or None when
/// there is no usable slug.
fn parse(answer: &str) -> Option<String> {
    let v: Value = serde_json::from_str(answer.trim()).ok()?;
    parse_value(&v)
}

/// Extract and validate `prefix` and `slug` from a parsed JSON object.
fn parse_value(v: &Value) -> Option<String> {
    let prefix = v["prefix"]
        .as_str()
        .map(|p| p.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let prefix = PREFIXES
        .iter()
        .find(|p| **p == prefix)
        .copied()
        .unwrap_or("feature");
    let slug = slug(v["slug"].as_str()?);
    if slug.is_empty() {
        return None;
    }
    let name = if prefix == "feature" {
        slug
    } else {
        format!("{prefix}/{slug}")
    };
    name_problem(&name).is_none().then_some(name)
}

/// `text` as a slug: lowercase ASCII words joined by single dashes, cut at
/// a word to `MAX_SLUG_CHARS`.
fn slug(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .filter_map(name_char)
        .map(|c| if c == '/' || c == '.' { '-' } else { c })
        .collect();
    let mut slug = String::new();
    for word in cleaned.split('-').filter(|w| !w.is_empty()) {
        let extra = if slug.is_empty() {
            word.len()
        } else {
            word.len() + 1
        };
        if slug.len() + extra > MAX_SLUG_CHARS {
            if slug.is_empty() {
                slug.push_str(&word[..MAX_SLUG_CHARS]);
            }
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(word);
    }
    slug
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_names() {
        assert_eq!(
            parse(r#"{"prefix": "fix", "slug": "archive-during-check-crash"}"#).as_deref(),
            Some("fix/archive-during-check-crash")
        );
        // Key order varies; feature work is named by its slug alone.
        assert_eq!(
            parse(r#"{"slug": "dark-mode-toggle", "prefix": "feature"}"#).as_deref(),
            Some("dark-mode-toggle")
        );
        assert_eq!(
            parse(r#"{"prefix": "Docs", "slug": "README Linux install"}"#).as_deref(),
            Some("docs/readme-linux-install")
        );
        // An unknown prefix falls back to feature.
        assert_eq!(
            parse(r#"{"prefix": "bugfix", "slug": "x"}"#).as_deref(),
            Some("x")
        );
        assert_eq!(
            parse(r#"{"prefix": "fix", "slug": "a/b.c--d_e"}"#).as_deref(),
            Some("fix/a-b-c-d-e")
        );
    }

    #[test]
    fn unusable_answers_give_no_name() {
        assert_eq!(parse("not json"), None);
        assert_eq!(parse(r#"{"prefix": "fix"}"#), None);
        assert_eq!(parse(r#"{"prefix": "fix", "slug": "!!! ---"}"#), None);
    }

    #[test]
    fn titles_name_work_the_model_cannot() {
        assert_eq!(
            title_name("Archive: crashes while a check runs!").as_deref(),
            Some("archive-crashes-while-a-check-runs")
        );
        assert_eq!(title_name("!!!"), None);
    }

    #[test]
    fn prompts_name_work_the_model_cannot() {
        assert_eq!(
            prompt_name("when i archive a session the item stays in the list\nwhile it works")
                .as_deref(),
            Some("when-i-archive-a-session-the-item-stays")
        );
        assert_eq!(prompt_name("fix\nthis").as_deref(), Some("fix-this"));
        assert_eq!(prompt_name("日本語"), None);
    }

    #[test]
    fn prompts_need_words_of_their_own_to_name_work() {
        let slack = "- read this: https://example.slack.com/archives/C08/p17?thread_ts=1.5&cid=C08\n\
                     - /agent-kit:issue-create";
        assert!(!nameable(slack));
        assert!(!nameable("hello"));
        assert!(!nameable(
            "```\nfn main() { panic!(\"tab picker\") }\n```\nlook"
        ));
        assert!(!nameable("@crates/core/src/lib.rs ~/notes/x.md"));
        assert!(nameable("the tab picker hangs"));
        assert!(nameable("fix login"));
        assert!(nameable(
            "```\n/home/x/session.jsonl\n```\n\non drummer -- what is this session's title?"
        ));
        assert_eq!(name_work(None, slack), None);
    }

    #[test]
    fn claude_envelope_answers_become_names() {
        assert_eq!(
            parse_claude(
                r#"{"is_error": false, "structured_output": {"prefix": "feature", "slug": "dashboard-horizontal-layout"}, "result": "ignored"}"#
            )
            .as_deref(),
            Some("dashboard-horizontal-layout")
        );
        assert_eq!(
            parse_claude(
                r#"{"is_error": false, "structured_output": {"prefix": "fix", "slug": "archive-crash"}}"#
            )
            .as_deref(),
            Some("fix/archive-crash")
        );
        // Falls back to `result` when `structured_output` is absent, including
        // fenced JSON.
        assert_eq!(
            parse_claude(
                r#"{"is_error": false, "result": "{\"prefix\": \"chore\", \"slug\": \"bump-deps\"}"}"#
            )
            .as_deref(),
            Some("chore/bump-deps")
        );
        assert_eq!(
            parse_claude(
                r#"{"is_error": false, "result": "```json\n{\"prefix\": \"fix\", \"slug\": \"autoname-timeout\"}\n```"}"#
            )
            .as_deref(),
            Some("fix/autoname-timeout")
        );
        // Errors are rejected even if other fields are present.
        assert_eq!(
            parse_claude(
                r#"{"is_error": true, "structured_output": {"prefix": "fix", "slug": "auth-error"}}"#
            ),
            None
        );
        assert_eq!(parse_claude("not json"), None);
    }

    #[test]
    fn prompt_names_skip_links_paths_and_code() {
        assert_eq!(
            prompt_name("see https://x.y/z and `@a/b.rs`\n```\ncode here\n```\nthe picker hangs")
                .as_deref(),
            Some("see-and-the-picker-hangs")
        );
    }

    #[test]
    fn prompt_names_drop_escaped_and_quoted_paths_with_spaces() {
        let escaped = "/Users/john.allen/Desktop/Screenshot\\ 2026-11-26\\ at\\ 18.48.58.png\n\n\
                       what does this gap indicate?";
        assert_eq!(
            prompt_name(escaped).as_deref(),
            Some("what-does-this-gap-indicate")
        );
        let single_quoted = "'/Users/john.allen/Desktop/Screenshot 2026-11-26 at 18.48.58.png' \
                             what does this gap indicate?";
        assert_eq!(
            prompt_name(single_quoted).as_deref(),
            Some("what-does-this-gap-indicate")
        );
        let double_quoted = "\"/Users/john.allen/Pictures/Photos Library.photoslibrary/a.jpeg\" \
                             surely we can lay this dashboard out better";
        assert_eq!(
            prompt_name(double_quoted).as_deref(),
            Some("surely-we-can-lay-this-dashboard-out")
        );
        // A prompt that is only an escaped screenshot path isn't nameable.
        assert!(!nameable(
            "/Users/john.allen/Desktop/Screenshot\\ 2026-11-26\\ at\\ 18.48.58.png"
        ));
        // Normal quoted prose and contractions survive.
        assert_eq!(
            prompt_name("don't break \"hello world\"").as_deref(),
            Some("dont-break-hello-world")
        );
    }

    #[test]
    fn names_must_echo_the_text_not_the_instructions() {
        let slack =
            "- read this: https://example.slack.com/archives/C08\n- /agent-kit:issue-create";
        assert!(!grounded("fix/crash-fix", slack));
        assert!(!grounded("fix/login-timeout-issue", "hello"));
        assert!(!grounded("fix/csv-report-export", "the tab picker hangs"));
        assert!(grounded("fix/tab-picker-hangs", "the tab picker hangs"));
        assert!(grounded("fix/picker-freeze", "the tab picker hangs"));
        assert!(grounded(
            "fix/archive-during-check",
            "archiving while a check runs"
        ));
        assert!(grounded("fix/hang-on-archive", "it hangs"));
        // A crash the text names is the text's own word.
        assert!(grounded("fix/archive-crash", "a crash on archive"));
        assert!(!grounded("fix/crash", "a crash on archive"));
    }

    #[test]
    fn same_word_matches_stems() {
        assert!(same_word("hangs", "hang"));
        assert!(same_word("archive", "archiving"));
        assert!(!same_word("crash", "create"));
        assert!(!same_word("ab", "abc"));
    }

    #[test]
    fn long_slugs_are_cut_at_a_word() {
        let s = slug("one two three four five six seven eight nine ten");
        assert_eq!(s, "one-two-three-four-five-six-seven-eight");
        assert!(s.len() <= MAX_SLUG_CHARS);
        assert_eq!(slug(&"x".repeat(60)).len(), MAX_SLUG_CHARS);
    }

    /// Asks the real on-device model and Fizzy; run with `--ignored` on a
    /// Mac with `fm` set up.
    #[test]
    #[ignore = "asks the real on-device model and Fizzy"]
    fn live_names_from_prompt_and_card() {
        let fizzy = Tracker::new("fizzy:6284043/board", "");
        for prompt in [
            "the tab picker crashes when you archive a task while its check is still running",
            "-n starts with a dash",
        ] {
            let name = name_work(None, prompt);
            eprintln!("{prompt} -> {name:?}");
            assert!(name.is_some());
        }
        // Nothing of its own to name it from: no name rather than a made-up one.
        let slack = "- read this: https://example.slack.com/archives/C08/p17?thread_ts=1.5\n\
                     - /agent-kit:issue-create";
        assert_eq!(suggest_name(slack), None);
        let named = suggest_name("the tab picker hangs when archiving a task");
        eprintln!("suggested {named:?}");
        assert!(named.is_some());
        let title = item_title("personal", "#1056", &fizzy);
        eprintln!(
            "#1056 -> {title:?} -> {:?}",
            name_work(title.as_deref(), "")
        );
        assert!(title.is_some());
    }

    #[test]
    fn card_links_carry_their_account() {
        let link = parse_ref(
            "https://app.fizzy.do/6284043/cards/1056",
            &Tracker::default(),
        )
        .unwrap();
        assert_eq!(card_account(&link).as_deref(), Some("6284043"));
    }

    #[test]
    fn claude_command_disables_retries_hooks_thinking_and_schema_loop() {
        let cmd = claude_command();
        assert_eq!(cmd.get_program(), "claude");
        let envs: Vec<_> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy(), v.map(|s| s.to_string_lossy())))
            .collect();
        for (key, val) in [
            ("CLAUDE_CODE_MAX_RETRIES", Some("0")),
            ("CLAUDE_CODE_DISABLE_ADAPTIVE_THINKING", Some("1")),
            ("MAX_THINKING_TOKENS", Some("0")),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", Some("1")),
            ("CLAUDECODE", None),
        ] {
            assert!(
                envs.iter().any(|(k, v)| k == key && v.as_deref() == val),
                "expected env {key}={val:?} in {envs:?}"
            );
        }
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--settings" && w[1] == CLAUDE_NAMING_SETTINGS)
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--model" && w[1] == CLAUDE_MODEL)
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--system-prompt" && w[1] == JSON_INSTRUCTIONS)
        );
        assert!(args.iter().any(|a| a == "--no-session-persistence"));
        assert!(
            !args.iter().any(|a| a == "--json-schema"),
            "--json-schema triggers a 2-turn tool loop that exceeds CLAUDE_TIMEOUT: {args:?}"
        );
        assert!(CLAUDE_TIMEOUT <= Duration::from_secs(5));
    }

    #[test]
    fn claude_error_and_failure_reason_summarize_errors() {
        let err_json = r#"{"is_error": true, "api_error_status": 503, "result": "API Error: 503\nauth_unavailable: no auth available"}"#;
        assert_eq!(
            claude_error(err_json).as_deref(),
            Some("API Error: 503 auth_unavailable: no auth available")
        );
        assert_eq!(
            cli_failure_reason(Some(1), err_json, "ignored stderr"),
            "API Error: 503 auth_unavailable: no auth available"
        );
        assert_eq!(claude_error(r#"{"is_error": false, "result": "ok"}"#), None);
        assert_eq!(
            cli_failure_reason(Some(1), "not json", "\n  boom on stderr  \nsecond line"),
            "boom on stderr"
        );
        assert_eq!(
            cli_failure_reason(Some(1), "\nstdout error\n", ""),
            "stdout error"
        );
        assert_eq!(cli_failure_reason(Some(42), "", ""), "exit 42");
        assert_eq!(cli_failure_reason(None, "", ""), "killed by signal");
        let long = format!(
            "{{\"is_error\": true, \"result\": \"{}\"}}",
            "x".repeat(300)
        );
        assert_eq!(claude_error(&long).unwrap().chars().count(), MAX_DIAG_CHARS);
    }

    #[test]
    fn pi_command_is_ephemeral_and_prefixes_input() {
        let cmd = pi_command("-n @secret.txt fix delay");
        assert_eq!(cmd.get_program(), "pi");
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        for flag in [
            "-p",
            "--no-session",
            "--no-tools",
            "--no-extensions",
            "--no-mcp",
            "--no-skills",
            "--no-prompt-templates",
            "--no-context-files",
            "--",
        ] {
            assert!(args.iter().any(|a| a == flag), "missing {flag} in {args:?}");
        }
        assert_eq!(
            args.last().map(String::as_str),
            Some("Task:\n-n @secret.txt fix delay")
        );
        assert!(
            !args.iter().any(|a| a == "--model" || a == "--provider"),
            "should use pi's configured default model/provider: {args:?}"
        );
    }

    #[test]
    fn parse_pi_handles_bare_and_fenced_json() {
        assert_eq!(
            parse_pi(r#"{"prefix":"fix","slug":"session-launch-delay"}"#).as_deref(),
            Some("fix/session-launch-delay")
        );
        assert_eq!(
            parse_pi("```json\n{\"prefix\": \"feature\", \"slug\": \"dark-mode\"}\n```").as_deref(),
            Some("dark-mode")
        );
        assert_eq!(
            parse_pi("Here is the name: {\"prefix\":\"docs\",\"slug\":\"install-guide\"} done.")
                .as_deref(),
            Some("docs/install-guide")
        );
        assert_eq!(parse_pi("no json here"), None);
    }

    #[test]
    fn combine_fallback_reports_harness_errors_as_warnings() {
        // claude failed, pi succeeded -> keep pi's name AND warn about claude.
        let (name, warns) = combine_fallback(
            Some("API Error: 503".into()),
            Ok(Some("fix/session-delay".into())),
        );
        assert_eq!(name.as_deref(), Some("fix/session-delay"));
        assert_eq!(warns, ["claude autoname failed (used pi): API Error: 503"]);

        // claude ungrounded (no error), pi succeeded -> no warning.
        let (name, warns) = combine_fallback(None, Ok(Some("fix/session-delay".into())));
        assert_eq!(name.as_deref(), Some("fix/session-delay"));
        assert_eq!(warns, [] as [String; 0]);

        // claude failed, pi ungrounded -> warn about claude.
        let (name, warns) = combine_fallback(Some("API Error: 503".into()), Ok(None));
        assert_eq!(name, None);
        assert_eq!(warns, ["claude autoname failed: API Error: 503"]);

        // both failed -> single combined warning.
        let (name, warns) =
            combine_fallback(Some("503 auth".into()), Err("timed out after 8s".into()));
        assert_eq!(name, None);
        assert_eq!(
            warns,
            ["autoname failed — claude: 503 auth; pi: timed out after 8s"]
        );

        // claude ungrounded, pi failed -> warn about pi.
        let (name, warns) = combine_fallback(None, Err("exit 1".into()));
        assert_eq!(name, None);
        assert_eq!(warns, ["pi autoname failed: exit 1"]);
    }
}
