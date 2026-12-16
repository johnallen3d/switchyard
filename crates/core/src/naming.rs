//! Work names. Naming follows the old herdr short-name convention: `api-work`
//! becomes branch `feature/api-work` in `.worktrees/api-work` with tab
//! `api-work`; a name with a slash is used as the branch as is, its slug
//! replacing `/` with `-`.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};

use crate::config::HarnessDefault;

/// The agent harnesses work can run in; the first is the default where the
/// config's `[harnesses]` names none (see `default_harness`).
pub const HARNESSES: [&str; 3] = ["claude", "pi", "agy"];

/// The models work can pick for `harness`; the first, empty, is the
/// harness's own default. Claude's are its aliases for the latest of each
/// family; pi's name their provider so the pattern is unambiguous;
/// Antigravity's (`agy`) are IDs from `agy models`.
#[must_use]
pub fn models(harness: &str) -> &'static [&'static str] {
    match harness {
        "claude" => &["", "fable", "opus", "sonnet", "haiku"],
        "pi" => &[
            "",
            "subscription-codex/gpt-6.1-sol",
            "subscription-codex/gpt-6-astra",
            "subscription-codex/gpt-6-luna",
            "anthropic/claude-opus-5-5",
            "anthropic/claude-sonnet-5-5",
        ],
        "agy" => &[
            "",
            "gemini-4-neon",
            "gemini-4-neon-xhigh",
            "gemini-4-neon-high",
            "gemini-4-neon-medium",
            "gemini-4-neon-low",
            "gemini-3.8-flash-high",
            "gemini-3.8-flash-medium",
            "gemini-3.8-flash-low",
            "claude-opus-4-6-thinking",
            "claude-sonnet-4-6",
        ],
        _ => &[""],
    }
}

/// A launch's harness argument, `HARNESS` or `HARNESS:MODEL`, as the
/// harness and its model (None for the harness default). Only the first
/// colon splits: pi models may carry their own (`sonnet:high`).
#[must_use]
pub fn split_harness(spec: &str) -> (&str, Option<&str>) {
    match spec.split_once(':') {
        Some((harness, model)) if !model.is_empty() => (harness, Some(model)),
        Some((harness, _)) => (harness, None),
        None => (spec, None),
    }
}

/// The harness argument for `harness` running `model` (see `split_harness`).
#[must_use]
pub fn harness_spec(harness: &str, model: Option<&str>) -> String {
    match model.filter(|m| !m.is_empty()) {
        Some(model) => format!("{harness}:{model}"),
        None => harness.to_string(),
    }
}

/// The default `HARNESS[:MODEL]` new work under `profile` would get next,
/// without taking it: the config's `[harnesses]` entry for it (a pool's
/// current turn, see `next_default_harness`), or the first harness on its
/// own default model when it has none or the config can't be read.
#[must_use]
pub fn default_harness(profile: &str) -> String {
    match crate::config::read() {
        Ok(config) => default_harness_in(&config.harnesses, profile),
        Err(_) => HARNESSES[0].to_string(),
    }
}

/// `default_harness`, and whether `profile`'s default is a round-robin pool
/// (more than one entry), so the default shown changes as work is spawned.
#[must_use]
pub fn default_harness_rotating(profile: &str) -> (String, bool) {
    match crate::config::read() {
        Ok(config) => (
            default_harness_in(&config.harnesses, profile),
            harness_pool_in(&config.harnesses, profile).len() > 1,
        ),
        Err(_) => (HARNESSES[0].to_string(), false),
    }
}

/// `default_harness` under `harnesses`, a config's `[harnesses]` table.
#[must_use]
pub fn default_harness_in<S: std::hash::BuildHasher>(
    harnesses: &HashMap<String, HarnessDefault, S>,
    profile: &str,
) -> String {
    let pool = harness_pool_in(harnesses, profile);
    if pool.len() <= 1 {
        return pool[0].clone();
    }
    peek_at(&rr_path(), profile, &pool)
}

/// The default `HARNESS[:MODEL]` for new work under `profile`, taking its
/// turn: a `[harnesses]` pool's entries are handed out round-robin, the
/// cursor kept per profile in `$XDG_STATE_HOME/rex/harness-rr.json`. A
/// single default touches no state; when the cursor can't be saved the
/// pool's first entry is used.
#[must_use]
pub fn next_default_harness(profile: &str) -> String {
    let pool = configured_pool(profile);
    if pool.len() <= 1 {
        return pool[0].clone();
    }
    advance_at(&rr_path(), profile, &pool).unwrap_or_else(|e| {
        crate::rex::log(&format!("harness round-robin for {profile}: {e}"));
        pool[0].clone()
    })
}

/// `profile`'s default pool from the config (see `harness_pool_in`), read
/// fresh so a long-running server sees `[harnesses]` edits.
fn configured_pool(profile: &str) -> Vec<String> {
    match crate::config::read() {
        Ok(config) => harness_pool_in(&config.harnesses, profile),
        Err(_) => vec![HARNESSES[0].to_string()],
    }
}

/// `profile`'s defaults under `harnesses`, a config's `[harnesses]` table,
/// as known `HARNESS[:MODEL]` specs in order: unknown harnesses are dropped,
/// unknown models fall back to the harness's own default, and an empty pool
/// becomes the first harness. Never empty.
#[must_use]
pub fn harness_pool_in<S: std::hash::BuildHasher>(
    harnesses: &HashMap<String, HarnessDefault, S>,
    profile: &str,
) -> Vec<String> {
    let specs: &[String] = match harnesses.get(profile) {
        Some(HarnessDefault::Single(spec)) => std::slice::from_ref(spec),
        Some(HarnessDefault::Pool(specs)) => specs,
        None => &[],
    };
    let pool: Vec<String> = specs.iter().filter_map(|s| known_harness(s)).collect();
    if pool.is_empty() {
        vec![HARNESSES[0].to_string()]
    } else {
        pool
    }
}

/// `spec` if it names a known harness, with its model only if the harness
/// lists it.
fn known_harness(spec: &str) -> Option<String> {
    let (harness, model) = split_harness(spec.trim());
    let h = HARNESSES.iter().find(|h| **h == harness)?;
    Some(harness_spec(h, model.filter(|m| models(h).contains(m))))
}

/// The round-robin cursors: a JSON object of profile to next index.
fn rr_path() -> PathBuf {
    std::env::var("XDG_STATE_HOME")
        .ok()
        .filter(|d| !d.is_empty())
        .map_or_else(|| crate::rex::home().join(".local/state"), PathBuf::from)
        .join("rex/harness-rr.json")
}

fn read_cursors(path: &Path) -> HashMap<String, usize> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// `pool`'s current turn for `profile` under the cursors at `path`.
fn peek_at(path: &Path, profile: &str, pool: &[String]) -> String {
    let idx = read_cursors(path).get(profile).copied().unwrap_or(0);
    pool[idx % pool.len()].clone()
}

/// Take `pool`'s current turn for `profile` and move its cursor at `path`
/// on, under an flock on a sibling `.json.lock` so concurrent launches
/// each get their own turn. The file is replaced atomically.
fn advance_at(path: &Path, profile: &str, pool: &[String]) -> Result<String, String> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let lock = path.with_extension("json.lock");
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock)
        .map_err(|e| format!("{}: {e}", lock.display()))?;
    lock.lock().map_err(|e| e.to_string())?;
    let mut cursors = read_cursors(path);
    let idx = cursors.get(profile).copied().unwrap_or(0) % pool.len();
    cursors.insert(profile.to_string(), (idx + 1) % pool.len());
    let tmp = path.with_extension(format!("json.{}", std::process::id()));
    let text = serde_json::to_string(&cursors).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{}: {e}", path.display())
        })?;
    Ok(pool[idx].clone())
}

/// Normalise typed input: lowercase, spaces become dashes, and only
/// characters that are safe in a branch, a path and a tab label survive.
#[must_use]
pub fn name_char(c: char) -> Option<char> {
    match c {
        ' ' | '_' => Some('-'),
        'A'..='Z' => Some(c.to_ascii_lowercase()),
        'a'..='z' | '0'..='9' | '-' | '.' | '/' => Some(c),
        _ => None,
    }
}

/// Why a name can't be used yet, or None when it can.
#[must_use]
pub fn name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("name the work");
    }
    if name.starts_with(['/', '-', '.'])
        || name.ends_with(['/', '.'])
        || name.contains("//")
        || name.contains("..")
    {
        return Some("not a valid branch name");
    }
    None
}

/// (branch, slug) for a work name.
#[must_use]
pub fn branch_and_slug(name: &str) -> (String, String) {
    if name.contains('/') {
        (name.to_string(), name.replace('/', "-"))
    } else {
        (format!("feature/{name}"), name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(entry: HarnessDefault) -> Vec<String> {
        harness_pool_in(&HashMap::from([("p".to_string(), entry)]), "p")
    }

    fn single(spec: &str) -> Vec<String> {
        pool(HarnessDefault::Single(spec.into()))
    }

    #[test]
    fn configured_defaults_keep_only_known_harnesses_and_models() {
        for spec in [
            "agy:gemini-4-neon",
            "agy:gemini-4-neon-xhigh",
            "agy:gemini-4-neon-high",
            "agy:gemini-4-neon-medium",
            "agy:gemini-4-neon-low",
            "pi",
        ] {
            assert_eq!(single(spec), [spec]);
        }
        assert_eq!(single("agy:no-such-model"), ["agy"]);
        assert_eq!(single("nope:opus"), [HARNESSES[0]]);
        assert_eq!(single(""), [HARNESSES[0]]);
        assert_eq!(harness_pool_in(&HashMap::new(), "p"), [HARNESSES[0]]);
    }

    #[test]
    fn pools_keep_order_and_duplicates_and_drop_unknowns() {
        let list = |specs: &[&str]| {
            pool(HarnessDefault::Pool(
                specs.iter().map(ToString::to_string).collect(),
            ))
        };
        assert_eq!(
            list(&["claude", "nope", "agy:bad", "claude:opus", "claude"]),
            ["claude", "agy", "claude:opus", "claude"]
        );
        assert_eq!(list(&[]), [HARNESSES[0]]);
        assert_eq!(list(&["nope"]), [HARNESSES[0]]);
    }

    #[test]
    fn round_robin_peeks_without_moving_and_wraps_when_taken() {
        let dir = std::env::temp_dir().join(format!("switchyard-rr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("harness-rr.json");
        let pool = ["claude".to_string(), "agy:gemini-4-neon-high".to_string()];
        assert_eq!(peek_at(&path, "personal", &pool), "claude");
        assert_eq!(peek_at(&path, "personal", &pool), "claude");
        assert_eq!(advance_at(&path, "personal", &pool).unwrap(), "claude");
        assert_eq!(peek_at(&path, "personal", &pool), "agy:gemini-4-neon-high");
        assert_eq!(peek_at(&path, "work", &pool), "claude");
        assert_eq!(
            advance_at(&path, "personal", &pool).unwrap(),
            "agy:gemini-4-neon-high"
        );
        assert_eq!(advance_at(&path, "personal", &pool).unwrap(), "claude");
        // A pool that shrank still lands inside it.
        std::fs::write(&path, r#"{"personal": 5}"#).unwrap();
        assert_eq!(peek_at(&path, "personal", &pool), "agy:gemini-4-neon-high");
        assert_eq!(
            advance_at(&path, "personal", &pool).unwrap(),
            "agy:gemini-4-neon-high"
        );
        assert_eq!(read_cursors(&path)["personal"], 0);
        // A corrupt file starts the turns over and is replaced.
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(advance_at(&path, "personal", &pool).unwrap(), "claude");
        assert_eq!(read_cursors(&path)["personal"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn harness_specs_split_on_their_first_colon() {
        assert_eq!(split_harness("claude"), ("claude", None));
        assert_eq!(split_harness("claude:opus"), ("claude", Some("opus")));
        assert_eq!(split_harness("pi:sonnet:high"), ("pi", Some("sonnet:high")));
        assert_eq!(split_harness("pi:"), ("pi", None));
        assert_eq!(harness_spec("pi", Some("")), "pi");
        assert_eq!(harness_spec("claude", Some("opus")), "claude:opus");
    }

    #[test]
    fn every_harness_lists_its_default_first() {
        for harness in HARNESSES {
            assert_eq!(models(harness)[0], "", "{harness}");
        }
    }
}
