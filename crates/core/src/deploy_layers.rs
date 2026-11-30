//! Active `system-config` deployment layer checks.
//!
//! On hosts that deploy `system-config` via layered deployments,
//! `~/.local/state/system-config/deployment/active.json` records each active
//! layer (`layers[].owner` for the branch, `layers[].origin` for the worktree
//! path). Archiving a `system-config` worktree while a layer referencing it is
//! still live would delete the worktree/branch out from under the host's pinned
//! deployment tree.
//!
//! Non-`system-config` repositories skip this check completely. When
//! `active.json` is absent on the target host, no layer is active; when it is
//! present but malformed or unreadable, the check reports `Unreadable` so
//! normal archive fails safe while `force-archive` can still proceed with a
//! prominent warning.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::rex::{home, host_bash, local_label};

/// Relative path under `$XDG_STATE_HOME` / `~/.local/state` where
/// `system-config` records active deployment layers.
const REL_ACTIVE_JSON: &str = "system-config/deployment/active.json";

/// Bash snippet that prints the target host's `active.json`, or exits 4 when
/// the file does not exist.
const READ_ACTIVE_JSON_SH: &str = r#"p="${XDG_STATE_HOME:-$HOME/.local/state}/system-config/deployment/active.json"
[ -e "$p" ] || p="$HOME/.local/state/system-config/deployment/active.json"
[ -e "$p" ] || exit 4
cat "$p"
"#;

/// One active deployment layer recorded in `active.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveLayer {
    /// Branch name that owns the layer (e.g. `feature/home-assistant-skill`).
    pub owner: String,
    /// Worktree path from which the layer was deployed.
    pub origin: String,
}

impl ActiveLayer {
    /// Short human-readable identifier for this layer (`owner`, else `origin`).
    #[must_use]
    pub fn summary(&self) -> &str {
        if self.owner.is_empty() {
            &self.origin
        } else {
            &self.owner
        }
    }

    /// Detailed description naming `owner` and, when informative, `origin`.
    #[must_use]
    pub fn detail(&self, worktree: &str) -> String {
        let wt = norm_path(worktree);
        let origin = norm_path(&self.origin);
        match (self.owner.is_empty(), origin.is_empty()) {
            (false, false) if origin != wt => format!("{} (origin: {})", self.owner, origin),
            (false, _) => self.owner.clone(),
            (true, false) => origin.to_string(),
            (true, true) => "unnamed layer".to_string(),
        }
    }
}

/// Result of reading `active.json` on a host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActiveLayers {
    /// `active.json` does not exist on the host.
    Absent,
    /// `active.json` was parsed cleanly.
    Loaded(Vec<ActiveLayer>),
    /// `active.json` exists but could not be read or parsed, or the host could
    /// not be reached.
    Unreadable(String),
}

/// Outcome of checking whether a worktree/branch owns a live deployment layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActiveLayerCheck {
    /// Not a `system-config` task, `active.json` is absent, or no layer matches.
    None,
    /// One or more live deployment layers match `worktree` (`origin`) or
    /// `branch` (`owner`).
    Matched(Vec<ActiveLayer>),
    /// `active.json` on the target host could not be read or parsed.
    Unreadable(String),
}

impl ActiveLayerCheck {
    /// Short label for UI/task JSON (`active_layer` field), or `None` when clear.
    #[must_use]
    pub fn summary_label(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Matched(layers) => {
                let mut labels: Vec<&str> = layers.iter().map(ActiveLayer::summary).collect();
                labels.dedup();
                Some(labels.join(", "))
            }
            Self::Unreadable(_) => Some("unreadable active.json".to_string()),
        }
    }

    /// Detailed comma-separated description of matched layers for error/warning
    /// messages.
    #[must_use]
    pub fn detail_list(&self, worktree: &str) -> String {
        match self {
            Self::Matched(layers) => layers
                .iter()
                .map(|l| l.detail(worktree))
                .collect::<Vec<_>>()
                .join(", "),
            Self::Unreadable(why) => why.clone(),
            Self::None => String::new(),
        }
    }
}

/// Whether a task belongs to `system-config` and should be checked against
/// `active.json`.
#[must_use]
pub fn is_system_config(project: &str, repo: &str) -> bool {
    project == "system-config"
        || repo.trim_end_matches('/').rsplit('/').next() == Some("system-config")
}

fn norm_path(path: &str) -> &str {
    path.trim().trim_end_matches('/')
}

fn norm_branch(branch: &str) -> &str {
    let trimmed = branch.trim();
    trimmed.strip_prefix("refs/heads/").unwrap_or(trimmed)
}

/// Parse `active.json` contents into its list of active layers.
///
/// # Errors
///
/// Fails when the JSON is malformed, is not an object, is missing a `layers`
/// array, or contains a non-object layer entry.
pub fn parse_active_layers(contents: &str) -> Result<Vec<ActiveLayer>, String> {
    let value: serde_json::Value =
        serde_json::from_str(contents).map_err(|e| format!("malformed JSON: {e}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "expected JSON object".to_string())?;
    let layers = obj
        .get("layers")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "missing or invalid layers array".to_string())?;
    let mut out = Vec::with_capacity(layers.len());
    for entry in layers {
        let Some(layer) = entry.as_object() else {
            return Err("invalid layer entry in layers array".to_string());
        };
        let owner = layer
            .get("owner")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let origin = layer
            .get("origin")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        out.push(ActiveLayer { owner, origin });
    }
    Ok(out)
}

/// Layers in `layers` whose `origin` matches `worktree` or whose `owner`
/// matches `branch`.
#[must_use]
pub fn matching_layers(layers: &[ActiveLayer], worktree: &str, branch: &str) -> Vec<ActiveLayer> {
    let wt = norm_path(worktree);
    let br = norm_branch(branch);
    layers
        .iter()
        .filter(|layer| {
            let origin = norm_path(&layer.origin);
            let owner = norm_branch(&layer.owner);
            (!wt.is_empty() && !origin.is_empty() && wt == origin)
                || (!br.is_empty() && !owner.is_empty() && br == owner)
        })
        .cloned()
        .collect()
}

/// Match `worktree`/`branch` against already-fetched `ActiveLayers`.
#[must_use]
pub fn match_state(state: &ActiveLayers, worktree: &str, branch: &str) -> ActiveLayerCheck {
    match state {
        ActiveLayers::Absent => ActiveLayerCheck::None,
        ActiveLayers::Loaded(layers) => {
            let matched = matching_layers(layers, worktree, branch);
            if matched.is_empty() {
                ActiveLayerCheck::None
            } else {
                ActiveLayerCheck::Matched(matched)
            }
        }
        ActiveLayers::Unreadable(why) => ActiveLayerCheck::Unreadable(why.clone()),
    }
}

fn local_active_paths() -> Vec<PathBuf> {
    let default_path = home().join(".local/state").join(REL_ACTIVE_JSON);
    match std::env::var("XDG_STATE_HOME")
        .ok()
        .filter(|s| !s.is_empty())
    {
        Some(xdg) => {
            let xdg_path = PathBuf::from(xdg).join(REL_ACTIVE_JSON);
            if xdg_path == default_path {
                vec![default_path]
            } else {
                vec![xdg_path, default_path]
            }
        }
        None => vec![default_path],
    }
}

fn read_at(path: &Path) -> ActiveLayers {
    match std::fs::read_to_string(path) {
        Ok(contents) => match parse_active_layers(&contents) {
            Ok(layers) => ActiveLayers::Loaded(layers),
            Err(e) => ActiveLayers::Unreadable(e),
        },
        Err(e) if e.kind() == ErrorKind::NotFound => ActiveLayers::Absent,
        Err(e) => ActiveLayers::Unreadable(e.to_string()),
    }
}

/// Read `active.json` from `host` (directly on the local host, or via
/// `host_bash` over SSH on a remote host).
#[must_use]
pub fn read_on_host(host: &str) -> ActiveLayers {
    if host == local_label() {
        for path in local_active_paths() {
            match read_at(&path) {
                ActiveLayers::Absent => {}
                other => return other,
            }
        }
        return ActiveLayers::Absent;
    }
    let Some(out) = host_bash(host, READ_ACTIVE_JSON_SH) else {
        return ActiveLayers::Unreadable(format!("{host} can't be reached"));
    };
    if out.status.code() == Some(4) {
        return ActiveLayers::Absent;
    }
    if !out.status.success() {
        return ActiveLayers::Unreadable(format!(
            "reading active.json on {host} exited {}",
            out.status
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    match parse_active_layers(&text) {
        Ok(layers) => ActiveLayers::Loaded(layers),
        Err(e) => ActiveLayers::Unreadable(e),
    }
}

/// Check whether `worktree`/`branch` of `project`/`repo` owns an active
/// deployment layer on `host`. Non-`system-config` repos return `None` without
/// touching the host.
#[must_use]
pub fn check(
    host: &str,
    project: &str,
    repo: &str,
    worktree: &str,
    branch: &str,
) -> ActiveLayerCheck {
    if !is_system_config(project, repo) {
        return ActiveLayerCheck::None;
    }
    let state = read_on_host(host);
    match_state(&state, worktree, branch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_system_config_tasks_only() {
        assert!(is_system_config(
            "system-config",
            "/home/johna/dev/src/other"
        ));
        assert!(is_system_config("", "/home/johna/dev/src/system-config"));
        assert!(is_system_config(
            "",
            "/Users/john.allen/dev/src/system-config/"
        ));
        assert!(!is_system_config(
            "switchyard",
            "/home/johna/dev/src/playground/switchyard"
        ));
        assert!(!is_system_config("", ""));
    }

    #[test]
    fn parses_active_json_layers_and_rejects_malformed() {
        let sample = r#"{
            "version": 2,
            "repository": "/home/johna/dev/src/system-config",
            "layers": [
                {
                    "owner": "feature/home-assistant-skill",
                    "origin": "/home/johna/dev/src/system-config/.worktrees/home-assistant-skill",
                    "head": "abc"
                }
            ]
        }"#;
        let parsed = parse_active_layers(sample).unwrap();
        assert_eq!(
            parsed,
            vec![ActiveLayer {
                owner: "feature/home-assistant-skill".into(),
                origin: "/home/johna/dev/src/system-config/.worktrees/home-assistant-skill".into(),
            }]
        );

        assert_eq!(
            parse_active_layers(r#"{"version":2,"layers":[]}"#).unwrap(),
            vec![]
        );
        assert!(parse_active_layers("{not json").is_err());
        assert!(parse_active_layers("{}").is_err());
        assert!(parse_active_layers(r#"{"layers":"bad"}"#).is_err());
        assert!(parse_active_layers(r#"{"layers":[123]}"#).is_err());
    }

    #[test]
    fn matches_by_origin_or_owner_including_detached_and_cross_host() {
        let layers = vec![
            ActiveLayer {
                owner: "feature/home-assistant-skill".into(),
                origin: "/home/johna/dev/src/system-config/.worktrees/home-assistant-skill".into(),
            },
            ActiveLayer {
                owner: "feature/shepherd-skill-profile".into(),
                origin: "/Users/john.allen/dev/src/system-config/.worktrees/shepherd-skill-profile"
                    .into(),
            },
        ];

        // Match by origin with trailing slash even on detached HEAD (empty branch).
        let by_origin = matching_layers(
            &layers,
            "/home/johna/dev/src/system-config/.worktrees/home-assistant-skill/",
            "",
        );
        assert_eq!(by_origin.len(), 1);
        assert_eq!(by_origin[0].owner, "feature/home-assistant-skill");

        // Match cross-host origin by branch owner (including refs/heads/ prefix).
        let by_owner = matching_layers(
            &layers,
            "/home/johna/dev/src/system-config/.worktrees/other-path",
            "refs/heads/feature/shepherd-skill-profile",
        );
        assert_eq!(by_owner.len(), 1);
        assert_eq!(by_owner[0].owner, "feature/shepherd-skill-profile");

        // Non-matching worktree & branch.
        assert_eq!(
            matching_layers(
                &layers,
                "/home/johna/dev/src/system-config/.worktrees/unrelated",
                "feature/unrelated",
            ),
            vec![]
        );

        // Empty strings never match empty fields.
        let empty = vec![ActiveLayer {
            owner: String::new(),
            origin: String::new(),
        }];
        assert_eq!(matching_layers(&empty, "", ""), vec![]);
    }

    #[test]
    fn read_at_handles_absent_valid_and_malformed_files() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "switchyard-deploy-layers-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let missing = dir.join("missing.json");
        assert_eq!(read_at(&missing), ActiveLayers::Absent);

        let valid = dir.join("valid.json");
        std::fs::write(
            &valid,
            r#"{"version":2,"layers":[{"owner":"feature/x","origin":"/r/.worktrees/x"}]}"#,
        )
        .unwrap();
        assert_eq!(
            read_at(&valid),
            ActiveLayers::Loaded(vec![ActiveLayer {
                owner: "feature/x".into(),
                origin: "/r/.worktrees/x".into(),
            }])
        );

        let bad = dir.join("bad.json");
        std::fs::write(&bad, "{truncated").unwrap();
        assert!(matches!(read_at(&bad), ActiveLayers::Unreadable(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_system_config_check_skips_host_lookup() {
        assert_eq!(
            check(
                "nonexistent-host.invalid",
                "switchyard",
                "/r/switchyard",
                "/r/switchyard/.worktrees/x",
                "feature/x",
            ),
            ActiveLayerCheck::None
        );
    }
}
