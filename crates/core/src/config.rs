//! Runtime settings, written by the Home Manager module (nix/module.nix) to
//! `$XDG_CONFIG_HOME/switchyard/config.toml` (default `~/.config`): the
//! project catalog, the dev hosts, the `auto` pools, the palette and each
//! profile's default harness. Read once per process; the tools that need the
//! catalog fail with a clear error when the file is missing, and the palette
//! falls back to Rosé Pine.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::naming::{HARNESSES, split_harness};
use crate::rex::{home, local_label};

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Rex host labels of the Linux dev machines the pickers offer.
    pub hosts: Vec<String>,
    /// Hosts `auto` chooses from per profile group.
    pub pools: HashMap<String, Vec<String>>,
    /// Rosé Pine role names to `#rrggbb`.
    pub palette: HashMap<String, String>,
    pub projects: Vec<ProjectEntry>,
    /// Read-only quota caches, session roots and optional API-equivalent prices.
    pub usage: crate::usage::Settings,
    /// Where `switchyard-server` and the task registry live.
    pub control_plane: ControlPlane,
    /// switchyard-server's MCP endpoint for agents on the tailnet.
    pub mcp: Mcp,
    /// `[access]`: the Tailscale devices that may use the server's HTTP port.
    pub access: Access,
    /// `[inbox]`: what the tab picker's Inbox leaves out.
    pub inbox: Inbox,
    /// `[watchdog]`: automatic recovery of non-interactive stalls in
    /// `switchyard-server`.
    pub watchdog: Watchdog,
    /// `[workers_ai]`: optional non-secret tuning for Cloudflare Workers AI
    /// System 1 triage and task complexity routing (`@cf/cloudflare/clef-flash`).
    /// Credentials are always read from environment variables
    /// (`CLOUDFLARE_ACCOUNT_ID`, `CLOUDFLARE_API_TOKEN`).
    pub workers_ai: WorkersAiSettings,
    /// `[harnesses]`: each profile group's default `HARNESS[:MODEL]` for
    /// new work, or a list of them to take in turn (see
    /// `naming::default_harness`).
    pub harnesses: HashMap<String, HarnessDefault>,
    /// `[harnesses_off]`: the harnesses new work can't use, per profile
    /// group. A table of its own, since binaries from before it ignore an
    /// unknown table but reject an unknown shape in `[harnesses]`.
    pub harnesses_off: HarnessesOff,
}

/// `[harnesses_off]`: harness names by profile group. Tasks already on one
/// still list, resume and archive.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(transparent)]
pub struct HarnessesOff(HashMap<String, Vec<String>>);

impl HarnessesOff {
    /// The harnesses new work under `profile` can use. A task with no
    /// recorded profile is personal.
    #[must_use]
    pub fn available(&self, profile: &str) -> Vec<&'static str> {
        let profile = if profile.is_empty() {
            "personal"
        } else {
            profile
        };
        let off = self.0.get(profile).map_or(&[][..], Vec::as_slice);
        HARNESSES
            .into_iter()
            .filter(|h| !off.iter().any(|o| o == h))
            .collect()
    }

    /// Check that new work under `profile` can use `spec`, a known
    /// `HARNESS[:MODEL]`.
    ///
    /// # Errors
    ///
    /// Fails, naming the harnesses that are available, when it is turned off.
    pub fn check(&self, profile: &str, spec: &str) -> Result<(), String> {
        let harness = split_harness(spec).0;
        let available = self.available(profile);
        if available.contains(&harness) {
            return Ok(());
        }
        let available = if available.is_empty() {
            "none".to_string()
        } else {
            available.join(", ")
        };
        Err(format!(
            "can't use {spec}: {harness} is turned off for {profile} work \
             ([harnesses_off] in Switchyard's config); available: {available}"
        ))
    }
}

/// A `[harnesses]` entry: one `HARNESS[:MODEL]`, or a round-robin pool.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum HarnessDefault {
    Single(String),
    Pool(Vec<String>),
}

/// `[control_plane]`: which host runs `switchyard-server` and owns the task
/// registry. When unset, macOS is the control plane (the original setup).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ControlPlane {
    /// Rex host label of the control-plane host (e.g. `"omarchy"`). Empty
    /// keeps the legacy default where the Mac is the control plane.
    pub host: String,
    /// HTTP base URL of the control-plane server for clients on other hosts
    /// (e.g. `"http://omarchy.taila14c2.ts.net:7391"`). Ignored on the
    /// control-plane host itself, which uses its local socket and registry.
    pub url: String,
}

/// `[inbox]`: what the tab picker's Inbox and cmd+k float leave out.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Inbox {
    /// Folders on the config host whose agent tabs stay out of the Inbox:
    /// each one and everything under it. `~` is home; a folder reached
    /// through a symlink matches its target too.
    pub exclude: Vec<String>,
}

/// `[mcp]`: switchyard-server's MCP endpoint (see the server's `mcp`).
#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct Mcp {
    /// Serve `/mcp`. When unset (`None`), enabled on the control-plane host.
    pub enabled: Option<bool>,
    /// The TCP port, on loopback and the Tailscale address, shared by `/mcp`
    /// and the remote control-plane HTTP API.
    pub port: u16,
}

impl Default for Mcp {
    fn default() -> Self {
        Mcp {
            enabled: None,
            port: 7391,
        }
    }
}

/// `[access]`: which Tailscale devices may use switchyard-server's HTTP port
/// (see the server's `access`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Access {
    pub mode: AccessMode,
    /// Stable Tailscale device IDs by a readable name.
    pub devices: HashMap<String, String>,
}

/// What happens to a device outside `[access.devices]`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccessMode {
    /// Nothing is checked.
    #[default]
    Off,
    /// It's logged and answered.
    Log,
    /// It's logged and refused.
    Enforce,
}

impl AccessMode {
    /// The mode `name` gives in the config, if any.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "off" => Some(Self::Off),
            "log" => Some(Self::Log),
            "enforce" => Some(Self::Enforce),
            _ => None,
        }
    }
}

/// `[watchdog]`: `switchyard-server` auto-resume settings for non-interactive
/// stalls (transient SSH/network drops, rate limits, host sleep). Never nudges
/// tasks blocked on human input, auth, decisions, or already ready to wrap.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Watchdog {
    /// Whether the server watchdog is active. Defaults to `true`.
    pub enabled: bool,
    /// How long (in seconds) a non-interactive stall must persist before the
    /// watchdog nudges the task, giving the harness's own retry loop time first.
    pub stall_secs: u64,
    /// Base cooldown (in seconds) between watchdog nudges on the same task;
    /// doubles on each subsequent retry (capped at 30 minutes).
    pub cooldown_secs: u64,
    /// Maximum automatic resume nudges per stall episode before pausing and
    /// alerting the user.
    pub max_retries: u32,
}

impl Default for Watchdog {
    fn default() -> Self {
        Self {
            enabled: true,
            stall_secs: 120,
            cooldown_secs: 180,
            max_retries: 3,
        }
    }
}

/// `[workers_ai]`: optional non-secret settings for Cloudflare Workers AI
/// triage and task complexity routing (`@cf/cloudflare/clef-flash`).
///
/// Secrets (`CLOUDFLARE_ACCOUNT_ID`, `CLOUDFLARE_API_TOKEN`) are never stored
/// here; they are read from environment variables (e.g. injected via Doppler
/// `notes`/`prd`). When credentials are absent, Workers AI calls are skipped
/// and deterministic heuristics / configured defaults run cleanly.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct WorkersAiSettings {
    /// Enable Workers AI calls when credentials are present in the environment.
    /// Defaults to `true`.
    pub enabled: bool,
    /// Enable complexity-based model tiering on `spawn_task` ingress when
    /// `enabled` is true and credentials are present. Defaults to `true`.
    pub route_complexity: bool,
    /// Optional Cloudflare API base URL override (defaults to
    /// `https://api.cloudflare.com/client/v4`).
    pub api_base: String,
    /// Minimum calibrated `top_prob` required to apply a Clef-flash triage
    /// verdict (defaults to `0.75`).
    pub triage_threshold: f64,
    /// Per-request HTTP timeout in seconds (defaults to `10`).
    pub timeout_secs: u64,
}

impl Default for WorkersAiSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            route_complexity: true,
            api_base: String::new(),
            triage_threshold: crate::workers_ai::DEFAULT_TRIAGE_THRESHOLD,
            timeout_secs: crate::workers_ai::DEFAULT_TIMEOUT_SECS,
        }
    }
}

impl Config {
    /// Whether `local` is the control-plane host under this config.
    #[must_use]
    pub fn is_control_plane_on(&self, local: &str) -> bool {
        let host = self.control_plane.host.trim();
        if !host.is_empty() {
            return host == local;
        }
        if !self.control_plane.url.trim().is_empty() {
            return false;
        }
        cfg!(target_os = "macos")
    }

    /// The remote control-plane HTTP base URL (no trailing slash) for a client
    /// on `local`, or `None` when `local` is the control plane or no URL is
    /// configured.
    #[must_use]
    pub fn remote_control_url_on(&self, local: &str) -> Option<&str> {
        if self.is_control_plane_on(local) {
            return None;
        }
        let url = self.control_plane.url.trim().trim_end_matches('/');
        (!url.is_empty()).then_some(url)
    }

    /// The Rex label of the control-plane host: `control_plane.host` when set,
    /// else `local`.
    #[must_use]
    pub fn control_host_on(&self, local: &str) -> String {
        let host = self.control_plane.host.trim();
        if host.is_empty() {
            local.to_string()
        } else {
            host.to_string()
        }
    }

    /// Whether `/mcp` should be served on `local`.
    #[must_use]
    pub fn mcp_enabled_on(&self, local: &str) -> bool {
        self.mcp
            .enabled
            .unwrap_or_else(|| self.is_control_plane_on(local))
    }
}

/// Whether this host is the Switchyard control plane.
#[must_use]
pub fn is_control_plane() -> bool {
    let local = local_label();
    load().map_or(cfg!(target_os = "macos"), |c| c.is_control_plane_on(&local))
}

/// The configured remote control-plane URL for this host, or `None` when this
/// host is the control plane or none is configured.
#[must_use]
pub fn remote_control_url() -> Option<String> {
    let local = local_label();
    load()
        .ok()
        .and_then(|c| c.remote_control_url_on(&local).map(String::from))
}

/// Whether this host can access a control plane (either locally or via a
/// configured remote URL).
#[must_use]
pub fn has_control_plane() -> bool {
    let local = local_label();
    load().map_or(cfg!(target_os = "macos"), |c| {
        c.is_control_plane_on(&local) || c.remote_control_url_on(&local).is_some()
    })
}

/// The explicitly configured `control_plane.host`, if any.
#[must_use]
pub fn configured_control_host() -> Option<String> {
    load().ok().and_then(|c| {
        let host = c.control_plane.host.trim();
        (!host.is_empty()).then(|| host.to_string())
    })
}

/// The Rex label of the control-plane host: `control_plane.host` when set,
/// else this host's own label.
#[must_use]
pub fn control_host() -> String {
    configured_control_host().unwrap_or_else(local_label)
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct ProjectEntry {
    pub profile: String,
    pub path: String,
    pub clone_url: String,
    pub hosts: Vec<String>,
    /// What the project's refs mean (see `links::Tracker`):
    /// `github:OWNER/REPO` and/or `fizzy:ACCOUNT/BOARD`.
    pub tracker: String,
    /// Whether tasks create a Git worktree (`true`, the default) or run
    /// directly in `path` (`false`, for non-worktree folders like `~/notes`).
    #[serde(default = "default_true")]
    pub worktree: bool,
}

impl Default for ProjectEntry {
    fn default() -> Self {
        Self {
            profile: String::new(),
            path: String::new(),
            clone_url: String::new(),
            hosts: Vec::new(),
            tracker: String::new(),
            worktree: true,
        }
    }
}

pub fn path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map_or_else(|| home().join(".config"), PathBuf::from)
        .join("switchyard/config.toml")
}

/// The config, or why it couldn't be read.
///
/// # Errors
///
/// Fails, as `read` does, when the config file is missing or invalid; the
/// first outcome is kept for the process's lifetime.
pub fn load() -> Result<&'static Config, String> {
    static CONFIG: OnceLock<Result<Config, String>> = OnceLock::new();
    CONFIG.get_or_init(read).as_ref().map_err(Clone::clone)
}

/// The config as the file says now, for a long-running process (the
/// server) that should notice an activation; `load` reads it once.
///
/// # Errors
///
/// Fails when the config file can't be read or isn't valid TOML for
/// `Config`.
pub fn read() -> Result<Config, String> {
    let path = path();
    let text = std::fs::read_to_string(&path).map_err(|e| {
        format!(
            "can't read {} ({e}); Home Manager writes it, so activate this host's configuration",
            path.display()
        )
    })?;
    toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::naming::harness_pool_in;

    #[test]
    fn harnesses_take_a_spec_or_a_pool() {
        let cfg: Config = toml::from_str(
            r#"
            [harnesses]
            work = "pi"
            personal = ["claude", "agy:gemini-4-neon-high"]
            "#,
        )
        .unwrap();
        assert_eq!(cfg.harnesses["work"], HarnessDefault::Single("pi".into()));
        assert_eq!(
            cfg.harnesses["personal"],
            HarnessDefault::Pool(vec!["claude".into(), "agy:gemini-4-neon-high".into()])
        );
    }

    #[test]
    fn a_turned_off_harness_is_refused_and_skipped_for_its_profile_only() {
        let cfg: Config = toml::from_str(
            r#"
            [harnesses]
            personal = ["pi", "claude:opus"]
            work = "pi"
            [harnesses_off]
            personal = ["pi"]
            "#,
        )
        .unwrap();
        let off = &cfg.harnesses_off;
        let err = off.check("personal", "pi:some/model").unwrap_err();
        assert!(err.contains("available: claude"), "{err}");
        assert!(off.check("personal", "claude").is_ok());
        assert!(off.check("work", "pi").is_ok());
        assert_eq!(harness_pool_in(&cfg, "personal"), ["claude:opus"]);
        assert_eq!(harness_pool_in(&cfg, "work"), ["pi"]);
    }

    #[test]
    fn control_plane_defaults_to_legacy_behavior_when_unset() {
        let cfg: Config = toml::from_str("").unwrap();
        assert_eq!(cfg.is_control_plane_on("m4-mbp"), cfg!(target_os = "macos"));
        assert_eq!(cfg.remote_control_url_on("m4-mbp"), None);
        assert_eq!(cfg.control_host_on("m4-mbp"), "m4-mbp");
        assert_eq!(cfg.mcp_enabled_on("m4-mbp"), cfg!(target_os = "macos"));
        assert_eq!(cfg.mcp.port, 7391);
    }

    #[test]
    fn control_plane_host_and_url_distinguish_server_from_clients() {
        let cfg: Config = toml::from_str(
            r#"
            [control_plane]
            host = "omarchy"
            url = "http://omarchy.taila14c2.ts.net:7391/"
            "#,
        )
        .unwrap();
        // On Omarchy: local control plane, no remote URL, MCP enabled by default.
        assert!(cfg.is_control_plane_on("omarchy"));
        assert_eq!(cfg.remote_control_url_on("omarchy"), None);
        assert_eq!(cfg.control_host_on("omarchy"), "omarchy");
        assert!(cfg.mcp_enabled_on("omarchy"));
        // On Mac: client of Omarchy, trailing slash stripped, MCP disabled by default.
        assert!(!cfg.is_control_plane_on("m4-mbp"));
        assert_eq!(
            cfg.remote_control_url_on("m4-mbp"),
            Some("http://omarchy.taila14c2.ts.net:7391")
        );
        assert_eq!(cfg.control_host_on("m4-mbp"), "omarchy");
        assert!(!cfg.mcp_enabled_on("m4-mbp"));
    }

    #[test]
    fn access_is_off_unless_set() {
        assert_eq!(Config::default().access.mode, AccessMode::Off);
        let cfg: Config = toml::from_str(
            r#"
            [access]
            mode = "log"
            [access.devices]
            mac = "nMac"
            "#,
        )
        .unwrap();
        assert_eq!(cfg.access.mode, AccessMode::Log);
        assert_eq!(cfg.access.devices["mac"], "nMac");
        assert!(toml::from_str::<Config>("[access]\nmode = \"on\"").is_err());
    }

    #[test]
    fn explicit_mcp_enabled_overrides_default() {
        let off: Config = toml::from_str(
            r#"
            [control_plane]
            host = "omarchy"
            [mcp]
            enabled = false
            port = 8000
            "#,
        )
        .unwrap();
        assert!(!off.mcp_enabled_on("omarchy"));
        assert_eq!(off.mcp.port, 8000);

        let on: Config = toml::from_str(
            r#"
            [control_plane]
            host = "omarchy"
            [mcp]
            enabled = true
            "#,
        )
        .unwrap();
        assert!(on.mcp_enabled_on("m4-mbp"));
    }

    #[test]
    fn url_only_control_plane_marks_host_as_client() {
        let cfg: Config = toml::from_str(
            r#"
            [control_plane]
            url = "http://omarchy.taila14c2.ts.net:7391"
            "#,
        )
        .unwrap();
        assert!(!cfg.is_control_plane_on("m4-mbp"));
        assert_eq!(
            cfg.remote_control_url_on("m4-mbp"),
            Some("http://omarchy.taila14c2.ts.net:7391")
        );
    }

    #[test]
    fn project_worktree_defaults_to_true_and_supports_in_place() {
        assert!(ProjectEntry::default().worktree);
        let cfg: Config = toml::from_str(
            r#"
            [[projects]]
            profile = "personal"
            path = "~/dev/switchyard"
            clone_url = "git@github.com:johnallen3d/switchyard.git"

            [[projects]]
            profile = "personal"
            path = "~/notes"
            worktree = false
            hosts = ["omarchy"]
            "#,
        )
        .unwrap();
        assert_eq!(cfg.projects.len(), 2);
        assert!(cfg.projects[0].worktree);
        assert!(!cfg.projects[1].worktree);
        assert_eq!(cfg.projects[1].path, "~/notes");
        assert_eq!(cfg.projects[1].clone_url, "");
        assert_eq!(cfg.projects[1].tracker, "");
        assert_eq!(cfg.projects[1].hosts, ["omarchy"]);
    }

    #[test]
    fn watchdog_defaults_and_overrides_parse() {
        let defaults: Config = toml::from_str("").unwrap();
        assert!(defaults.watchdog.enabled);
        assert_eq!(defaults.watchdog.stall_secs, 120);
        assert_eq!(defaults.watchdog.cooldown_secs, 180);
        assert_eq!(defaults.watchdog.max_retries, 3);

        let custom: Config = toml::from_str(
            r"
            [watchdog]
            enabled = false
            stall_secs = 90
            cooldown_secs = 240
            max_retries = 5
            ",
        )
        .unwrap();
        assert!(!custom.watchdog.enabled);
        assert_eq!(custom.watchdog.stall_secs, 90);
        assert_eq!(custom.watchdog.cooldown_secs, 240);
        assert_eq!(custom.watchdog.max_retries, 5);
    }

    #[test]
    fn workers_ai_route_complexity_defaults_true_and_parses_override() {
        let defaults: Config = toml::from_str("").unwrap();
        assert!(defaults.workers_ai.enabled);
        assert!(defaults.workers_ai.route_complexity);

        let disabled: Config = toml::from_str(
            r"
            [workers_ai]
            route_complexity = false
            ",
        )
        .unwrap();
        assert!(disabled.workers_ai.enabled);
        assert!(!disabled.workers_ai.route_complexity);
    }
}
