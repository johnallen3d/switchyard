//! Cloudflare Workers AI System 1 integration for Switchyard:
//!
//! - [`@cf/cloudflare/clef-flash`](CLEF_FLASH_MODEL): single-pass calibrated
//!   inbox / `read_task` triage into `{ready_to_wrap, needs_human_decision,
//!   stuck_in_loop, blocked_on_prompt}` and `0..3` task complexity scoring on
//!   `spawn_task` ingress for System 2 model tiering. Per `#1694` calibration,
//!   gating uses calibrated bucket probabilities (`top_prob` / cumulative tier
//!   mass), never Clef's normalized-entropy `confidence` field.
//! - [`@cf/cloudflare/clairic`](CLAIRIC_MODEL): structured Executive Brief
//!   extraction (`{summary, behavior_changed, status, failing_checks, root_cause,
//!   open_questions}`) from git diffs, check output, and final agent messages,
//!   gated on per-field `p_null` and `confidence`.
//!
//! Credentials (`CLOUDFLARE_ACCOUNT_ID`, `CLOUDFLARE_API_TOKEN`) are read only
//! from environment variables (never hardcoded or stored in `config.toml`).
//! When credentials are absent or any network/API error occurs, callers fall
//! back cleanly to Switchyard's deterministic rules.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs::OpenOptions;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::brief::current_turn_entries;
use crate::transcript::{CheckRun, normalize_checks};

/// Default Cloudflare REST API base URL.
pub const DEFAULT_API_BASE: &str = "https://api.cloudflare.com/client/v4";
/// Workers AI model ID for fast inbox / `read_task` triage.
pub const CLEF_FLASH_MODEL: &str = "@cf/cloudflare/clef-flash";
/// Workers AI model ID for structured Executive Brief extraction.
pub const CLAIRIC_MODEL: &str = "@cf/cloudflare/clairic";
/// Default calibrated `top_prob` gate from `#1694` benchmarking.
pub const DEFAULT_TRIAGE_THRESHOLD: f64 = 0.75;
/// Maximum `p_null` accepted for Clairic extracted fields.
pub const DEFAULT_MAX_P_NULL: f64 = 0.35;
/// Minimum `confidence` accepted for Clairic extracted fields.
pub const DEFAULT_MIN_CLAIRIC_CONFIDENCE: f64 = 0.50;
/// Default per-request HTTP timeout in seconds.
pub const DEFAULT_TIMEOUT_SECS: u64 = 10;
/// Maximum expected `0..3` Clef score routed to the `Light` model tier.
pub const DEFAULT_LIGHT_MAX_SCORE: f64 = 1.25;
/// Minimum expected `0..3` Clef score reserved for the `Heavy` (default) tier.
pub const DEFAULT_HEAVY_MIN_SCORE: f64 = 2.0;
/// Minimum cumulative probability mass required before stepping down from a
/// heavier tier (`P(0)+P(1) >= 0.75` for `Light`; `P(0)+P(1)+P(2) > 0.75` and
/// `P(3) < 0.25` for `Standard`). Uncertain/bimodal distributions fail safe to
/// `Heavy`.
pub const DEFAULT_MIN_TIER_PROB: f64 = 0.75;

/// Environment variable naming the Cloudflare account ID.
pub const ENV_ACCOUNT_ID: &str = "CLOUDFLARE_ACCOUNT_ID";
/// Environment variable naming the Cloudflare Workers AI bearer token.
pub const ENV_API_TOKEN: &str = "CLOUDFLARE_API_TOKEN";
/// Optional environment override for the Cloudflare API base URL.
pub const ENV_API_BASE: &str = "CLOUDFLARE_API_BASE";

const MAX_TRIAGE_STATE_CHARS: usize = 8_000;
const MAX_BRIEF_STATE_CHARS: usize = 16_000;
const MAX_COMPLEXITY_PROMPT_CHARS: usize = 4_000;
const MAX_DIFF_PATCH_CHARS: usize = 6_000;
const MAX_MESSAGE_CHARS: usize = 3_000;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if requires &T
fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Calibrated inbox triage classes returned by `@cf/cloudflare/clef-flash`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageLabel {
    ReadyToWrap,
    NeedsHumanDecision,
    StuckInLoop,
    BlockedOnPrompt,
}

impl TriageLabel {
    /// Canonical `snake_case` label string used in Clef requests and JSON output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadyToWrap => "ready_to_wrap",
            Self::NeedsHumanDecision => "needs_human_decision",
            Self::StuckInLoop => "stuck_in_loop",
            Self::BlockedOnPrompt => "blocked_on_prompt",
        }
    }

    /// Corresponding Switchyard `status_tags` kebab-case tag.
    #[must_use]
    pub const fn status_tag(self) -> &'static str {
        match self {
            Self::ReadyToWrap => crate::status_tags::READY_TO_WRAP,
            Self::NeedsHumanDecision => crate::status_tags::NEEDS_DECISION,
            Self::StuckInLoop => crate::status_tags::STUCK_IN_LOOP,
            Self::BlockedOnPrompt => crate::status_tags::BLOCKED_ON_PROMPT,
        }
    }

    /// Parse a Clef choice string into a [`TriageLabel`].
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "ready_to_wrap" => Some(Self::ReadyToWrap),
            "needs_human_decision" => Some(Self::NeedsHumanDecision),
            "stuck_in_loop" => Some(Self::StuckInLoop),
            "blocked_on_prompt" => Some(Self::BlockedOnPrompt),
            _ => None,
        }
    }
}

/// Calibrated Clef-flash triage decision attached to `read_task`, `settled`
/// notices, and persisted task records.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TriageResult {
    pub label: TriageLabel,
    /// Calibrated probability of `label` (`probabilities[label]`), used for
    /// gating (`confident = top_prob >= threshold`).
    pub top_prob: f64,
    /// Raw Clef normalized-entropy confidence (`1 - H(p)/ln(K)`). Informational
    /// only; do not gate on this field.
    pub confidence: f64,
    pub probabilities: BTreeMap<String, f64>,
    pub threshold: f64,
    /// Whether `top_prob >= threshold` (System 1 verdict applied).
    pub confident: bool,
    pub model: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub generated_at: u64,
}

/// System 2 model complexity tier derived from a `0..3` `@cf/cloudflare/clef-flash`
/// score rubric on `spawn_task` ingress.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComplexityTier {
    /// Trivial or small scoped task (`0..1`): route to a fast, light model
    /// (`haiku` / `gemini-3.8-flash-high`).
    Light,
    /// Moderate multi-file feature or scoped debugging (`~2`): route to a
    /// balanced mid-tier model (`sonnet` / `gemini-4-neon-medium`).
    Standard,
    /// Complex, ambiguous, or uncertain task (`3` or tail-heavy): reserve the
    /// configured default model (`opus` / `gemini-4-neon-high`).
    Heavy,
}

impl ComplexityTier {
    /// Canonical `snake_case` tier label for logs and JSON responses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Standard => "standard",
            Self::Heavy => "heavy",
        }
    }
}

/// Calibrated `0..3` complexity score returned by `@cf/cloudflare/clef-flash`
/// on `spawn_task` ingress.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ComplexityScore {
    /// Expected rubric score in `0.0..=3.0`.
    pub score: f64,
    pub tier: ComplexityTier,
    /// Raw Clef normalized-entropy confidence (informational only).
    pub confidence: f64,
    pub probabilities: BTreeMap<String, f64>,
    pub model: String,
}

/// Structured fields extracted from diffs, checks, and agent messages by
/// `@cf/cloudflare/clairic`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClairicBriefExtraction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub behavior_changed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failing_checks: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_cause: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_questions: Vec<String>,
}

/// Cloudflare Workers AI HTTP client configured from environment credentials
/// and optional non-secret `[workers_ai]` settings.
#[derive(Clone)]
pub struct WorkersAiClient {
    account_id: String,
    api_token: String,
    api_base: String,
    triage_threshold: f64,
    max_p_null: f64,
    min_clairic_confidence: f64,
    timeout: Duration,
}

impl fmt::Debug for WorkersAiClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkersAiClient")
            .field("account_id", &self.account_id)
            .field("api_token", &"<redacted>")
            .field("api_base", &self.api_base)
            .field("triage_threshold", &self.triage_threshold)
            .field("max_p_null", &self.max_p_null)
            .field("min_clairic_confidence", &self.min_clairic_confidence)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl WorkersAiClient {
    /// Build a client from explicit credentials and tuning parameters.
    #[must_use]
    pub fn new(
        account_id: impl Into<String>,
        api_token: impl Into<String>,
        api_base: impl Into<String>,
        triage_threshold: f64,
        timeout: Duration,
    ) -> Self {
        let base = api_base.into();
        let trimmed_base = base.trim().trim_end_matches('/');
        let api_base = if trimmed_base.is_empty() {
            DEFAULT_API_BASE.to_string()
        } else {
            trimmed_base.to_string()
        };
        let threshold = if triage_threshold.is_finite() {
            triage_threshold.clamp(0.0, 1.0)
        } else {
            DEFAULT_TRIAGE_THRESHOLD
        };
        Self {
            account_id: account_id.into().trim().to_string(),
            api_token: api_token.into().trim().to_string(),
            api_base,
            triage_threshold: threshold,
            max_p_null: DEFAULT_MAX_P_NULL,
            min_clairic_confidence: DEFAULT_MIN_CLAIRIC_CONFIDENCE,
            timeout: timeout.max(Duration::from_secs(1)),
        }
    }

    /// Construct a client from environment credentials (`CLOUDFLARE_ACCOUNT_ID`,
    /// `CLOUDFLARE_API_TOKEN`) and optional `[workers_ai]` config settings.
    ///
    /// Returns `None` when `[workers_ai].enabled = false` or when either
    /// environment variable is unset/blank.
    /// The config is read fresh on each call, so a long-running server
    /// notices updated settings.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let settings = crate::config::read()
            .ok()
            .map(|c| c.workers_ai)
            .unwrap_or_default();
        Self::from_env_with_settings(&settings)
    }

    /// Construct a client for `spawn_task` complexity routing, also honoring
    /// `[workers_ai].route_complexity = false`.
    #[must_use]
    pub fn from_env_for_routing() -> Option<Self> {
        let settings = crate::config::read()
            .ok()
            .map(|c| c.workers_ai)
            .unwrap_or_default();
        if !settings.route_complexity {
            return None;
        }
        Self::from_env_with_settings(&settings)
    }

    fn from_env_with_settings(settings: &crate::config::WorkersAiSettings) -> Option<Self> {
        if !settings.enabled {
            return None;
        }
        let account_id = non_empty_env(ENV_ACCOUNT_ID)?;
        let api_token = non_empty_env(ENV_API_TOKEN)?;
        let api_base = non_empty_env(ENV_API_BASE)
            .or_else(|| {
                let configured = settings.api_base.trim();
                (!configured.is_empty()).then(|| configured.to_string())
            })
            .unwrap_or_else(|| DEFAULT_API_BASE.to_string());
        let timeout_secs = settings.timeout_secs.max(1);
        Some(Self::new(
            account_id,
            api_token,
            api_base,
            settings.triage_threshold,
            Duration::from_secs(timeout_secs),
        ))
    }

    /// Workers AI run endpoint URL for `model_id`.
    #[must_use]
    pub fn endpoint_url(&self, model_id: &str) -> String {
        format!(
            "{}/accounts/{}/ai/run/{model_id}",
            self.api_base.trim_end_matches('/'),
            self.account_id
        )
    }

    /// Calibrated `top_prob` threshold configured on this client.
    #[must_use]
    pub const fn triage_threshold(&self) -> f64 {
        self.triage_threshold
    }

    /// Classify a task and its transcript using `@cf/cloudflare/clef-flash`.
    ///
    /// # Errors
    ///
    /// Returns an error if the task has no usable triage context, or if the
    /// Workers AI HTTP call or response parsing fails.
    pub fn triage_task(
        &self,
        task: &Value,
        log: &Value,
        generated_at: u64,
    ) -> Result<TriageResult, String> {
        self.triage_task_with(task, log, generated_at, curl_post_json)
    }

    /// Testable variant of [`Self::triage_task`] with an injectable HTTP
    /// transport.
    ///
    /// # Errors
    ///
    /// Returns an error if the task has no triage context, the transport
    /// returns an error, or the response JSON is invalid.
    pub fn triage_task_with<F>(
        &self,
        task: &Value,
        log: &Value,
        generated_at: u64,
        transport: F,
    ) -> Result<TriageResult, String>
    where
        F: FnOnce(&str, &str, &Value, Duration) -> Result<Value, String>,
    {
        let state = build_triage_state(task, log)
            .ok_or_else(|| "no transcript or status context to triage".to_string())?;
        let url = self.endpoint_url(CLEF_FLASH_MODEL);
        let body = build_clef_triage_request(&state);
        let payload = transport(&url, &self.api_token, &body, self.timeout)?;
        parse_clef_triage_response(&payload, self.triage_threshold, generated_at)
    }

    /// Extract structured Executive Brief fields using `@cf/cloudflare/clairic`.
    ///
    /// # Errors
    ///
    /// Returns an error if there is no substantive input to extract from, or if
    /// the Workers AI HTTP call or response parsing fails.
    pub fn extract_brief(
        &self,
        transcript: &Value,
        changes: Option<&Value>,
        handoff: Option<&str>,
    ) -> Result<ClairicBriefExtraction, String> {
        self.extract_brief_with(transcript, changes, handoff, curl_post_json)
    }

    /// Testable variant of [`Self::extract_brief`] with an injectable HTTP
    /// transport.
    ///
    /// # Errors
    ///
    /// Returns an error if there is no substantive input, the transport fails,
    /// or the response JSON is invalid.
    pub fn extract_brief_with<F>(
        &self,
        transcript: &Value,
        changes: Option<&Value>,
        handoff: Option<&str>,
        transport: F,
    ) -> Result<ClairicBriefExtraction, String>
    where
        F: FnOnce(&str, &str, &Value, Duration) -> Result<Value, String>,
    {
        let state = build_brief_state(transcript, changes, handoff)
            .ok_or_else(|| "no diff, check, or message context to extract".to_string())?;
        let url = self.endpoint_url(CLAIRIC_MODEL);
        let body = build_clairic_brief_request(&state);
        let payload = transport(&url, &self.api_token, &body, self.timeout)?;
        parse_clairic_brief_response(&payload, self.max_p_null, self.min_clairic_confidence)
    }

    /// Score an incoming `spawn_task` prompt on a `0..3` complexity/ambiguity
    /// rubric using `@cf/cloudflare/clef-flash`.
    ///
    /// # Errors
    ///
    /// Returns an error if the prompt is blank, or if the Workers AI HTTP call
    /// or response parsing fails.
    pub fn score_complexity(
        &self,
        prompt: &str,
        work_item: Option<&str>,
    ) -> Result<ComplexityScore, String> {
        self.score_complexity_with(prompt, work_item, curl_post_json)
    }

    /// Testable variant of [`Self::score_complexity`] with an injectable HTTP
    /// transport.
    ///
    /// # Errors
    ///
    /// Returns an error if the prompt is blank, the transport fails, or the
    /// response JSON is invalid.
    pub fn score_complexity_with<F>(
        &self,
        prompt: &str,
        work_item: Option<&str>,
        transport: F,
    ) -> Result<ComplexityScore, String>
    where
        F: FnOnce(&str, &str, &Value, Duration) -> Result<Value, String>,
    {
        let state = build_complexity_state(prompt, work_item)
            .ok_or_else(|| "empty prompt to score".to_string())?;
        let url = self.endpoint_url(CLEF_FLASH_MODEL);
        let body = build_clef_complexity_request(&state);
        let payload = transport(&url, &self.api_token, &body, self.timeout)?;
        parse_clef_complexity_response(&payload)
    }
}

/// Format an incoming `spawn_task` prompt (and optional work item ref) into a
/// bounded text state for Clef-flash complexity scoring.
#[must_use]
pub fn build_complexity_state(prompt: &str, work_item: Option<&str>) -> Option<String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return None;
    }
    let state = match work_item.map(str::trim).filter(|w| !w.is_empty()) {
        Some(item) if !prompt.contains(item) => format!("Work item: {item}\n\n{prompt}"),
        _ => prompt.to_string(),
    };
    Some(truncate_head(&state, MAX_COMPLEXITY_PROMPT_CHARS))
}

/// Build the `@cf/cloudflare/clef-flash` `score` (`0..3`) request payload for
/// `spawn_task` complexity routing.
#[must_use]
pub fn build_clef_complexity_request(state: &str) -> Value {
    json!({
        "model": "clef-flash",
        "state": state,
        "questions": {
            "complexity": {
                "type": "score",
                "instructions": "Rate the reasoning complexity, scope, and ambiguity of this software engineering task from 0 (trivial/mechanical) to 3 (complex/ambiguous).",
                "criteria": [
                    "Trivial mechanical edit, typo fix, single-line tweak, quick lookup, or factual question with zero ambiguity",
                    "Small, well-scoped change in 1-2 files with clear instructions and straightforward verification",
                    "Multi-file feature, non-trivial refactor, or moderate debugging with some judgment calls",
                    "Complex architecture, ambiguous or open-ended design, security/concurrency tradeoffs, or deep cross-system debugging"
                ]
            }
        }
    })
}

/// Map a `0..3` Clef expected score and bucket probability distribution to a
/// [`ComplexityTier`], failing safe to [`ComplexityTier::Heavy`] whenever tail
/// mass or uncertainty is high.
#[must_use]
pub fn classify_complexity_tier(score: f64, probs: &BTreeMap<String, f64>) -> ComplexityTier {
    if !score.is_finite() || !(0.0..=3.0).contains(&score) {
        return ComplexityTier::Heavy;
    }
    let p = |k: &str| {
        probs
            .get(k)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
    };
    let p0 = p("0");
    let p1 = p("1");
    let p2 = p("2");
    let p3 = p("3");
    let p01 = p0 + p1;
    let p012 = p01 + p2;
    let max_heavy_tail = 1.0 - DEFAULT_MIN_TIER_PROB;

    if score <= DEFAULT_LIGHT_MAX_SCORE && p01 >= DEFAULT_MIN_TIER_PROB {
        ComplexityTier::Light
    } else if score < DEFAULT_HEAVY_MIN_SCORE && p012 > DEFAULT_MIN_TIER_PROB && p3 < max_heavy_tail
    {
        ComplexityTier::Standard
    } else {
        ComplexityTier::Heavy
    }
}

/// Parse a Workers AI `@cf/cloudflare/clef-flash` `score` response for
/// `spawn_task` complexity routing.
///
/// # Errors
///
/// Fails when the Workers AI envelope reports `success: false` or when the
/// `complexity` score answer, numeric `score` in `0..=3`, or `probabilities`
/// map is missing or malformed.
pub fn parse_clef_complexity_response(payload: &Value) -> Result<ComplexityScore, String> {
    let result = unwrap_workers_ai(payload)?;
    let complexity = result
        .get("answers")
        .and_then(|a| a.get("complexity"))
        .and_then(Value::as_object)
        .ok_or_else(|| "Clef response missing answers.complexity object".to_string())?;

    let raw_score = finite_f64(complexity.get("score"))
        .filter(|s| (0.0..=3.0).contains(s))
        .ok_or_else(|| "Clef answers.complexity missing valid 0..=3 score".to_string())?;

    let probs_obj = complexity
        .get("probabilities")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| "Clef answers.complexity missing probabilities map".to_string())?;

    let mut raw_probs = BTreeMap::new();
    let mut probabilities = BTreeMap::new();
    for (k, v) in probs_obj {
        let p = finite_f64(Some(v))
            .ok_or_else(|| format!("non-numeric probability for Clef level {k:?}"))?;
        raw_probs.insert(k.clone(), p);
        probabilities.insert(k.clone(), round4(p));
    }

    let confidence = finite_f64(complexity.get("confidence")).unwrap_or(0.0);
    let tier = classify_complexity_tier(raw_score, &raw_probs);
    let model = normalize_clef_model(result.get("model").and_then(Value::as_str));

    Ok(ComplexityScore {
        score: round4(raw_score),
        tier,
        confidence: round4(confidence),
        probabilities,
        model,
    })
}

fn normalize_clef_model(raw: Option<&str>) -> String {
    raw.filter(|s| !s.trim().is_empty()).map_or_else(
        || CLEF_FLASH_MODEL.to_string(),
        |m| {
            if m == "clef-flash" {
                CLEF_FLASH_MODEL.to_string()
            } else {
                m.to_string()
            }
        },
    )
}

/// Map a resolved default `HARNESS[:MODEL]` spec to the model for `tier`,
/// keeping the same harness and never upgrading past the configured default.
/// [`ComplexityTier::Heavy`] always keeps `base_spec` unchanged.
#[must_use]
pub fn route_harness_for_tier(base_spec: &str, tier: ComplexityTier) -> String {
    if tier == ComplexityTier::Heavy {
        return base_spec.to_string();
    }
    let (harness, base_model) = crate::naming::split_harness(base_spec);
    let routed = match (harness, tier) {
        ("claude", ComplexityTier::Light) => match base_model {
            None | Some("opus" | "fable" | "sonnet") => Some("haiku"),
            other => other,
        },
        ("claude", ComplexityTier::Standard) => match base_model {
            None | Some("opus" | "fable") => Some("sonnet"),
            other => other,
        },
        ("agy", ComplexityTier::Light) => match base_model {
            Some(m) if m.starts_with("gemini-3.8-flash") => Some(m),
            _ => Some("gemini-3.8-flash-high"),
        },
        ("agy", ComplexityTier::Standard) => match base_model {
            None | Some("gemini-4-neon" | "gemini-4-neon-xhigh" | "gemini-4-neon-high") => {
                Some("gemini-4-neon-medium")
            }
            Some("claude-opus-4-6-thinking") => Some("claude-sonnet-4-6"),
            other => other,
        },
        ("pi", ComplexityTier::Light | ComplexityTier::Standard) => match base_model {
            Some("anthropic/claude-opus-5-5") => Some("anthropic/claude-sonnet-5-5"),
            other => other,
        },
        _ => base_model,
    };
    if routed.is_some_and(|m| !crate::naming::models(harness).contains(&m)) {
        return base_spec.to_string();
    }
    crate::naming::harness_spec(harness, routed)
}

/// Build the `@cf/cloudflare/clef-flash` request payload for inbox triage.
#[must_use]
pub fn build_clef_triage_request(state: &str) -> Value {
    json!({
        "model": "clef-flash",
        "state": state,
        "questions": {
            "triage": {
                "type": "choice",
                "instructions": "Classify the current state of this settled or idle Switchyard coding-agent task for inbox triage.",
                "criteria": {
                    "ready_to_wrap": "The agent finished the requested work, checks passed or no unresolved failures/blockers remain, and nothing blocks wrapping, committing, or reviewing. Routine offers like 'want me to /wrap?' or 'ready for review' are ready_to_wrap.",
                    "needs_human_decision": "The agent asked a substantive question, presented design options or tradeoffs, requested clarification/confirmation before proceeding, or hit an auth/WRAP BLOCKED/human gate that requires human or coordinator input.",
                    "stuck_in_loop": "The agent is stuck repeating failing build/lint/clippy/test retries, oscillating on the same unresolved error, or stopped mid-work with unresolved failures and no completion.",
                    "blocked_on_prompt": "The agent pane or terminal is waiting on an interactive permission, approval, or command prompt in its tab."
                }
            }
        }
    })
}

/// Parse a Workers AI `@cf/cloudflare/clef-flash` response (either REST
/// `{success, result}` envelope or unwrapped object), gating on `top_prob`.
///
/// # Errors
///
/// Fails when the Workers AI envelope reports `success: false` or when the
/// `triage` choice answer, `confidence`, or `probabilities` map is missing or
/// malformed.
pub fn parse_clef_triage_response(
    payload: &Value,
    threshold: f64,
    generated_at: u64,
) -> Result<TriageResult, String> {
    let result = unwrap_workers_ai(payload)?;
    let triage = result
        .get("answers")
        .and_then(|a| a.get("triage"))
        .and_then(Value::as_object)
        .ok_or_else(|| "Clef response missing answers.triage object".to_string())?;

    let choice_raw = triage
        .get("choice")
        .and_then(Value::as_str)
        .ok_or_else(|| "Clef answers.triage missing string choice".to_string())?;
    let label = TriageLabel::parse(choice_raw)
        .ok_or_else(|| format!("invalid Clef triage choice: {choice_raw:?}"))?;

    let confidence = finite_f64(triage.get("confidence"))
        .ok_or_else(|| "Clef answers.triage missing numeric confidence".to_string())?;

    let probs_obj = triage
        .get("probabilities")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| "Clef answers.triage missing probabilities map".to_string())?;

    let mut probabilities = BTreeMap::new();
    for (k, v) in probs_obj {
        let p = finite_f64(Some(v))
            .ok_or_else(|| format!("non-numeric probability for Clef option {k:?}"))?;
        probabilities.insert(k.clone(), round4(p));
    }

    // Gate on calibrated top_prob (probabilities[choice]), NOT normalized-entropy
    // `confidence` (per #1694 calibration).
    let raw_top_prob = probs_obj
        .get(label.as_str())
        .and_then(|v| finite_f64(Some(v)))
        .unwrap_or(0.0);
    let threshold = if threshold.is_finite() {
        threshold.clamp(0.0, 1.0)
    } else {
        DEFAULT_TRIAGE_THRESHOLD
    };
    let confident = raw_top_prob >= threshold;
    let model = normalize_clef_model(result.get("model").and_then(Value::as_str));

    Ok(TriageResult {
        label,
        top_prob: round4(raw_top_prob),
        confidence: round4(confidence),
        probabilities,
        threshold,
        confident,
        model,
        generated_at,
    })
}

/// Build the `@cf/cloudflare/clairic` request payload for structured Executive
/// Brief extraction.
#[must_use]
pub fn build_clairic_brief_request(state: &str) -> Value {
    json!({
        "model": "clairic",
        "state": state,
        "fields": {
            "summary": {
                "type": "text",
                "instructions": "1-3 plain, third-person sentences for the project owner on what the task accomplished and why, based on the handoff, git diff, commits, and final agent messages. If nothing was changed (an investigation or a question), say so and state what was found or answered. Do not mention merging, pushing, deploying, closing cards, or opening PRs."
            },
            "behavior_changed": {
                "type": "list",
                "items": "text",
                "instructions": "The substantive changes the agent made, one complete sentence per item (as many as needed, usually 1-6), each saying what changed and why it matters. Exclude bookkeeping (merged, pushed, deployed, card or issue closed, PR opened, branch synced) and generic sign-offs like 'all tests pass' or 'ready to wrap'. Empty if nothing was changed."
            },
            "status": {
                "type": "list",
                "items": "text",
                "instructions": "Terse bookkeeping outcomes the agent reported as actually done, each 1-4 words, e.g. 'merged', 'pushed', 'PR #12 opened', '#1772 closed', 'deployed Mac'. Only include what the transcript shows happened. Empty if none."
            },
            "failing_checks": {
                "type": "list",
                "items": "text",
                "instructions": "Exact verification commands, test suites, linters, or builds that failed and remain unresolved in the latest run. Null or empty if all checks passed or none failed."
            },
            "root_cause": {
                "type": "text",
                "instructions": "Concise root cause of the bug fixed or of any unresolved check failure or blocker. Null if this is a straightforward feature/chore with no bug or failure root cause."
            },
            "open_questions": {
                "type": "list",
                "items": "text",
                "instructions": "Substantive unresolved questions, ambiguities, or design decisions requiring human or coordinator input before wrapping. Each question must make sense on its own and include the context it refers to (do not leave unresolved references like 'that', 'this', or 'it'). Exclude routine offers like 'want me to /wrap?' or 'shall I push?'. Null or empty if none."
            }
        }
    })
}

/// Parse a Workers AI `@cf/cloudflare/clairic` response, gating every field on
/// `p_null <= max_p_null` and `confidence >= min_confidence`.
///
/// # Errors
///
/// Fails when the Workers AI envelope reports `success: false` or lacks an
/// `answers` object.
pub fn parse_clairic_brief_response(
    payload: &Value,
    max_p_null: f64,
    min_confidence: f64,
) -> Result<ClairicBriefExtraction, String> {
    let result = unwrap_workers_ai(payload)?;
    let answers = result
        .get("answers")
        .and_then(Value::as_object)
        .ok_or_else(|| "Clairic response missing answers object".to_string())?;

    let summary = extract_clairic_text(answers.get("summary"), max_p_null, min_confidence);
    let behavior_changed =
        extract_clairic_text_list(answers.get("behavior_changed"), max_p_null, min_confidence);
    let status = extract_clairic_text_list(answers.get("status"), max_p_null, min_confidence);
    let failing_checks =
        extract_clairic_text_list(answers.get("failing_checks"), max_p_null, min_confidence);
    let root_cause = extract_clairic_text(answers.get("root_cause"), max_p_null, min_confidence);
    let open_questions =
        extract_clairic_text_list(answers.get("open_questions"), max_p_null, min_confidence);

    Ok(ClairicBriefExtraction {
        summary,
        behavior_changed,
        status,
        failing_checks,
        root_cause,
        open_questions,
    })
}

/// Format a task's status, checks, brief, and recent transcript entries into a
/// compact, bounded text state for Clef-flash triage.
#[must_use]
pub fn build_triage_state(task: &Value, log: &Value) -> Option<String> {
    let mut out = String::new();
    let status = task["status"].as_str().unwrap_or("").trim();
    let status_msg = task["status_msg"].as_str().unwrap_or("").trim();
    if !status.is_empty() {
        let _ = writeln!(out, "Task status: {status}");
    }
    if !status_msg.is_empty() {
        let _ = writeln!(out, "Status message: {status_msg}");
    }

    let checks = format_checks_section(log, task);
    if !checks.is_empty() {
        let _ = writeln!(out, "\nChecks:\n{checks}");
    }

    if let Some(questions) = log["question"].as_array().filter(|q| !q.is_empty()) {
        out.push_str("\nInteractive prompt questions:\n");
        for q in questions.iter().take(4) {
            if let Some(text) = q["question"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let _ = writeln!(out, "- {text}");
            }
        }
    }

    let turn = current_turn_entries(log);
    let mut has_turn_content = false;
    if !turn.is_empty() {
        out.push_str("\nRecent turn transcript:\n");
        let start = turn.len().saturating_sub(12);
        for entry in &turn[start..] {
            let kind = entry["kind"].as_str().unwrap_or("").trim();
            let text = entry["text"].as_str().unwrap_or("").trim();
            if kind.is_empty() || text.is_empty() {
                continue;
            }
            has_turn_content = true;
            let limit = if kind == "tool" {
                240
            } else {
                MAX_MESSAGE_CHARS
            };
            let snippet = truncate_tail_or_head(text, limit, kind != "tool");
            let _ = writeln!(out, "[{kind}] {snippet}");
        }
    }

    if !has_turn_content && status_msg.is_empty() && checks.is_empty() {
        return None;
    }
    Some(truncate_head(&out, MAX_TRIAGE_STATE_CHARS))
}

/// Format git changes, check results, handoff, and final agent messages into a
/// bounded text state for Clairic Executive Brief extraction.
#[must_use]
pub fn build_brief_state(
    transcript: &Value,
    changes: Option<&Value>,
    handoff: Option<&str>,
) -> Option<String> {
    let mut sections: Vec<String> = Vec::new();

    if let Some(h) = handoff.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!(
            "Handoff:\n{}",
            truncate_head_and_tail(h, MAX_MESSAGE_CHARS)
        ));
    }

    if let Some(questions) = transcript["question"].as_array().filter(|q| !q.is_empty()) {
        let mut q_lines = Vec::new();
        for q in questions.iter().take(6) {
            if let Some(text) = q["question"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                q_lines.push(format!("- {}", truncate_head(text, 240)));
            }
        }
        if !q_lines.is_empty() {
            sections.push(format!(
                "Interactive prompt questions:\n{}",
                q_lines.join("\n")
            ));
        }
    }

    let turn = current_turn_entries(transcript);
    let mut messages = Vec::new();
    for entry in turn
        .iter()
        .rev()
        .filter(|e| matches!(e["kind"].as_str(), Some("assistant" | "ask")))
        .take(3)
    {
        if let Some(text) = entry["text"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let kind = entry["kind"].as_str().unwrap_or("assistant");
            messages.push(format!(
                "[{kind}] {}",
                truncate_head_and_tail(text, MAX_MESSAGE_CHARS)
            ));
        }
    }
    if !messages.is_empty() {
        messages.reverse();
        sections.push(format!("Final agent messages:\n{}", messages.join("\n\n")));
    }

    let checks = format_checks_section(transcript, &Value::Null);
    if !checks.is_empty() {
        sections.push(format!("Checks run:\n{checks}"));
    }

    let tool_lines: Vec<String> = turn
        .iter()
        .rev()
        .filter(|e| e["kind"] == "tool")
        .filter_map(|e| e["text"].as_str().map(str::trim))
        .filter(|s| !s.is_empty())
        .take(8)
        .map(|s| format!("- {}", truncate_head(s, 240)))
        .collect();
    if !tool_lines.is_empty() {
        let mut rev = tool_lines;
        rev.reverse();
        sections.push(format!("Recent tool/check commands:\n{}", rev.join("\n")));
    }

    if let Some(diff) = changes.filter(|c| c.is_object() && c["error"].is_null()) {
        let diff_section = format_changes_section(diff);
        if !diff_section.is_empty() {
            sections.push(diff_section);
        }
    }

    if sections.is_empty() {
        return None;
    }
    Some(truncate_head(&sections.join("\n\n"), MAX_BRIEF_STATE_CHARS))
}

fn format_checks_section(log: &Value, task: &Value) -> String {
    let mut lines = Vec::new();
    if let Some(arr) = log["checks"].as_array().filter(|a| !a.is_empty()) {
        let raw: Vec<CheckRun> = arr
            .iter()
            .filter_map(|item| {
                let cmd = item["command"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                Some(CheckRun {
                    command: cmd.to_string(),
                    passed: item["passed"].as_bool(),
                })
            })
            .collect();
        for run in normalize_checks(raw) {
            let outcome = match run.passed {
                Some(true) => "pass",
                Some(false) => "fail",
                None => "unknown",
            };
            lines.push(format!("- {} ({outcome})", run.command));
        }
    } else if let Some(arr) = task["brief"]["checks_run"].as_array() {
        for item in arr.iter().filter_map(Value::as_str) {
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                lines.push(format!("- {trimmed}"));
            }
        }
    }
    lines.join("\n")
}

fn format_changes_section(diff: &Value) -> String {
    let mut out = String::new();
    let base = diff["base"].as_str().unwrap_or("").trim();
    let branch = diff["branch"].as_str().unwrap_or("").trim();
    let dirty = diff["dirty"].as_u64().unwrap_or(0);
    if !branch.is_empty() || !base.is_empty() || dirty > 0 {
        let _ = writeln!(
            out,
            "Git changes (base={base}, branch={branch}, dirty={dirty}):"
        );
    }
    if let Some(commits) = diff["commits"].as_array().filter(|a| !a.is_empty()) {
        out.push_str("Commits:\n");
        for c in commits.iter().take(10) {
            if let Some(subj) = c["subject"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let _ = writeln!(out, "- {subj}");
            }
        }
    }
    if let Some(files) = diff["files"].as_array().filter(|a| !a.is_empty()) {
        out.push_str("Files:\n");
        for f in files.iter().take(30) {
            if let Some(path) = f["path"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let added = f["added"].as_u64().unwrap_or(0);
                let removed = f["removed"].as_u64().unwrap_or(0);
                let _ = writeln!(out, "- {path} (+{added} -{removed})");
            }
        }
    }
    if let Some(patch) = diff["patch"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str("Diff patch:\n");
        out.push_str(&truncate_head(patch, MAX_DIFF_PATCH_CHARS));
        out.push('\n');
    }
    out.trim_end().to_string()
}

fn unwrap_workers_ai(payload: &Value) -> Result<&serde_json::Map<String, Value>, String> {
    let obj = payload
        .as_object()
        .ok_or_else(|| "Workers AI response must be a JSON object".to_string())?;
    if let Some(success) = obj.get("success") {
        if success.as_bool() != Some(true) {
            let errors = obj
                .get("errors")
                .map_or_else(|| "[]".to_string(), ToString::to_string);
            return Err(format!("Workers AI returned success=false: {errors}"));
        }
        return obj
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| "Workers AI envelope missing result object".to_string());
    }
    Ok(obj)
}

fn extract_clairic_text(
    raw: Option<&Value>,
    max_p_null: f64,
    min_confidence: f64,
) -> Option<String> {
    let ans = raw?.as_object()?;
    let text = ans.get("value")?.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    let p_null = finite_f64(ans.get("p_null")).unwrap_or(1.0);
    let confidence = finite_f64(ans.get("confidence")).unwrap_or(0.0);
    if p_null > max_p_null || confidence < min_confidence {
        return None;
    }
    Some(text.to_string())
}

fn extract_clairic_text_list(
    raw: Option<&Value>,
    max_p_null: f64,
    min_confidence: f64,
) -> Vec<String> {
    let Some(ans) = raw.and_then(Value::as_object) else {
        return Vec::new();
    };
    let Some(items) = ans.get("value").and_then(Value::as_array) else {
        return Vec::new();
    };
    if items.is_empty() {
        return Vec::new();
    }
    let n = items.len();
    let p_nulls = list_scores(ans, "p_nulls", "p_null", n, 1.0);
    let confs = list_scores(ans, "confidences", "confidence", n, 0.0);

    let mut out = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let Some(text) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if p_nulls[idx] > max_p_null || confs[idx] < min_confidence {
            continue;
        }
        if !out
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(text))
        {
            out.push(text.to_string());
        }
    }
    out
}

fn list_scores(
    ans: &serde_json::Map<String, Value>,
    array_key: &str,
    scalar_key: &str,
    count: usize,
    default: f64,
) -> Vec<f64> {
    if let Some(arr) = ans.get(array_key).and_then(Value::as_array)
        && arr.len() == count
    {
        return arr
            .iter()
            .map(|v| finite_f64(Some(v)).unwrap_or(default))
            .collect();
    }
    let scalar = finite_f64(ans.get(scalar_key)).unwrap_or(default);
    vec![scalar; count]
}

fn finite_f64(raw: Option<&Value>) -> Option<f64> {
    let v = raw?.as_f64()?;
    v.is_finite().then_some(v)
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn truncate_head(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    out
}

fn truncate_head_and_tail(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let head_len = max_chars / 2;
    let tail_len = max_chars.saturating_sub(head_len);
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text.chars().skip(count.saturating_sub(tail_len)).collect();
    format!("{head}\n…\n{tail}")
}

fn truncate_tail_or_head(text: &str, max_chars: usize, prefer_tail: bool) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if prefer_tail {
        let skip = count.saturating_sub(max_chars);
        let tail: String = text.chars().skip(skip).collect();
        format!("…{tail}")
    } else {
        truncate_head(text, max_chars)
    }
}

/// RAII guard removing a temporary `0o600` header file on drop.
struct TempAuthFile {
    path: PathBuf,
}

impl TempAuthFile {
    fn create(api_token: &str) -> Result<Self, String> {
        let sanitized = api_token.trim();
        if sanitized.is_empty() || sanitized.contains('\n') || sanitized.contains('\r') {
            return Err("invalid CLOUDFLARE_API_TOKEN".to_string());
        }
        let pid = std::process::id();
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!("switchyard-cf-auth-{pid}-{seq}-{nanos}.hdr"));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("failed to create auth header temp file: {e}"))?;
        writeln!(file, "Authorization: Bearer {sanitized}")
            .map_err(|e| format!("failed to write auth header temp file: {e}"))?;
        Ok(Self { path })
    }
}

impl Drop for TempAuthFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// POST JSON to `url` using `curl`, passing the bearer token via a short-lived
/// `0o600` header file (never in process argv) and streaming the request body
/// on stdin.
///
/// # Errors
///
/// Fails on transport, timeout, non-2xx HTTP status, or invalid JSON response.
pub fn curl_post_json(
    url: &str,
    api_token: &str,
    body: &Value,
    timeout: Duration,
) -> Result<Value, String> {
    let auth_file = TempAuthFile::create(api_token)?;
    let payload_bytes = serde_json::to_vec(body).map_err(|e| format!("JSON encode error: {e}"))?;
    let max_secs = timeout.as_secs().max(1);
    let connect_secs = max_secs.min(5);

    let mut child = Command::new("curl")
        .args([
            "-sS",
            "--connect-timeout",
            &connect_secs.to_string(),
            "--max-time",
            &max_secs.to_string(),
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-H",
            "Accept: application/json",
            "-H",
            &format!("@{}", auth_file.path.display()),
            "--data-binary",
            "@-",
            "-w",
            "\n%{http_code}",
            url,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn curl: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&payload_bytes)
            .map_err(|e| format!("failed to write curl request body: {e}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("failed waiting on curl: {e}"))?;
    drop(auth_file);

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("curl failed calling Workers AI: {err}"));
    }

    let stdout = String::from_utf8(output.stdout)
        .map_err(|e| format!("non-UTF-8 response from Workers AI: {e}"))?;
    let (resp_body, code_str) = stdout
        .rsplit_once('\n')
        .ok_or_else(|| "unexpected curl output without HTTP status code".to_string())?;
    let status: u16 = code_str
        .trim()
        .parse()
        .map_err(|_| format!("invalid HTTP status from curl: {code_str:?}"))?;

    if !(200..300).contains(&status) {
        let snippet = truncate_head(resp_body.trim(), 300);
        return Err(format!("HTTP {status} from Workers AI: {snippet}"));
    }

    serde_json::from_str(resp_body).map_err(|e| format!("invalid JSON from Workers AI: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn clef_triage_gates_on_top_prob_not_normalized_entropy_confidence() {
        // #1694 calibration: normalized-entropy `confidence` can be low (e.g. 0.58)
        // even when `top_prob` is >= 0.75 (0.82). Gate MUST use `top_prob`.
        let payload = json!({
            "success": true,
            "result": {
                "model": "clef-flash",
                "answers": {
                    "triage": {
                        "choice": "ready_to_wrap",
                        "confidence": 0.58,
                        "probabilities": {
                            "ready_to_wrap": 0.82,
                            "needs_human_decision": 0.08,
                            "stuck_in_loop": 0.06,
                            "blocked_on_prompt": 0.04
                        }
                    }
                }
            }
        });
        let res = parse_clef_triage_response(&payload, 0.75, 1_700_000_000).unwrap();
        assert_eq!(res.label, TriageLabel::ReadyToWrap);
        assert!((res.top_prob - 0.82).abs() < 1e-6);
        assert!((res.confidence - 0.58).abs() < 1e-6);
        assert!(res.confident, "top_prob=0.82 >= 0.75 must be confident");
        assert_eq!(res.model, CLEF_FLASH_MODEL);
        assert_eq!(res.generated_at, 1_700_000_000);

        // Conversely, top_prob below threshold must NOT be confident even if
        // confidence were artificially high.
        let low = json!({
            "answers": {
                "triage": {
                    "choice": "needs_human_decision",
                    "confidence": 0.90,
                    "probabilities": {
                        "ready_to_wrap": 0.30,
                        "needs_human_decision": 0.62,
                        "stuck_in_loop": 0.05,
                        "blocked_on_prompt": 0.03
                    }
                }
            }
        });
        let res_low = parse_clef_triage_response(&low, 0.75, 100).unwrap();
        assert_eq!(res_low.label, TriageLabel::NeedsHumanDecision);
        assert!((res_low.top_prob - 0.62).abs() < 1e-6);
        assert!(!res_low.confident, "top_prob=0.62 < 0.75 must decline");
    }

    #[test]
    fn clef_response_rejects_workers_ai_error_envelope_and_unknown_choice() {
        let err_env = json!({
            "success": false,
            "errors": [{"code": 7000, "message": "Invalid token"}]
        });
        assert!(parse_clef_triage_response(&err_env, 0.75, 0).is_err());

        let bad_choice = json!({
            "success": true,
            "result": {
                "answers": {
                    "triage": {
                        "choice": "unknown_state",
                        "confidence": 0.9,
                        "probabilities": {"unknown_state": 0.9}
                    }
                }
            }
        });
        assert!(parse_clef_triage_response(&bad_choice, 0.75, 0).is_err());
    }

    #[test]
    fn clairic_response_filters_by_p_null_and_confidence_for_scalar_and_list_scores() {
        let payload = json!({
            "success": true,
            "result": {
                "model": "clairic",
                "answers": {
                    "behavior_changed": {
                        "value": [
                            "Added Clef-flash inbox triage with top_prob gating",
                            "Low-confidence noisy bullet"
                        ],
                        "confidences": [0.92, 0.20],
                        "p_nulls": [0.02, 0.10]
                    },
                    "failing_checks": {
                        "value": ["cargo clippy --workspace"],
                        "confidence": 0.88,
                        "p_null": 0.05
                    },
                    "root_cause": {
                        "value": "Missing #[must_use] on TriageLabel::parse triggered clippy::pedantic",
                        "confidence": 0.85,
                        "p_null": 0.08
                    },
                    "open_questions": {
                        "value": ["Should triage threshold default to 0.75 or 0.80?", "High p_null guess"],
                        "confidences": [0.80, 0.90],
                        "p_nulls": [0.10, 0.65]
                    }
                }
            }
        });
        let ext = parse_clairic_brief_response(&payload, 0.35, 0.50).unwrap();
        assert_eq!(
            ext.behavior_changed,
            vec!["Added Clef-flash inbox triage with top_prob gating"]
        );
        assert_eq!(ext.failing_checks, vec!["cargo clippy --workspace"]);
        assert_eq!(
            ext.root_cause.as_deref(),
            Some("Missing #[must_use] on TriageLabel::parse triggered clippy::pedantic")
        );
        assert_eq!(
            ext.open_questions,
            vec!["Should triage threshold default to 0.75 or 0.80?"]
        );
    }

    #[test]
    fn clairic_response_drops_null_and_high_p_null_root_cause() {
        let payload = json!({
            "success": true,
            "result": {
                "answers": {
                    "summary": {"value": "Documented the MCP brief fields.", "confidence": 0.9, "p_null": 0.02},
                    "behavior_changed": {"value": ["Updated README docs"], "confidence": 0.9, "p_null": 0.01},
                    "status": {"value": ["merged", "pushed"], "confidence": 0.8, "p_null": 0.05},
                    "failing_checks": {"value": null, "confidence": 0.0, "p_null": 0.98},
                    "root_cause": {"value": "Guessed cause", "confidence": 0.8, "p_null": 0.75},
                    "open_questions": {"value": [], "confidence": 0.9, "p_null": 0.95}
                }
            }
        });
        let ext = parse_clairic_brief_response(&payload, 0.35, 0.50).unwrap();
        assert_eq!(
            ext.summary.as_deref(),
            Some("Documented the MCP brief fields.")
        );
        assert_eq!(ext.behavior_changed, vec!["Updated README docs"]);
        assert_eq!(ext.status, vec!["merged", "pushed"]);
        assert_eq!(ext.failing_checks, Vec::<String>::new());
        assert_eq!(ext.root_cause, None);
        assert_eq!(ext.open_questions, Vec::<String>::new());
    }

    #[test]
    fn client_debug_redacts_api_token() {
        let client = WorkersAiClient::new(
            "acct-123",
            "super-secret-token-value",
            DEFAULT_API_BASE,
            0.75,
            Duration::from_secs(5),
        );
        let dbg = format!("{client:?}");
        assert!(dbg.contains("acct-123"));
        assert!(!dbg.contains("super-secret-token-value"));
        assert!(dbg.contains("<redacted>"));
    }

    #[test]
    fn curl_transport_sends_bearer_auth_and_json_body_to_local_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut auth_header = String::new();
            let mut content_length: usize = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    if k.eq_ignore_ascii_case("authorization") {
                        auth_header = v.trim().to_string();
                    } else if k.eq_ignore_ascii_case("content-length") {
                        content_length = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            let mut body_buf = vec![0_u8; content_length];
            reader.read_exact(&mut body_buf).unwrap();
            let req_json: Value = serde_json::from_slice(&body_buf).unwrap();

            let resp = json!({
                "success": true,
                "result": {
                    "model": "clef-flash",
                    "answers": {
                        "triage": {
                            "choice": "stuck_in_loop",
                            "confidence": 0.64,
                            "probabilities": {
                                "ready_to_wrap": 0.04,
                                "needs_human_decision": 0.06,
                                "stuck_in_loop": 0.86,
                                "blocked_on_prompt": 0.04
                            }
                        }
                    }
                }
            })
            .to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp}",
                resp.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
            (request_line, auth_header, req_json)
        });

        let client = WorkersAiClient::new(
            "acct-test",
            "tok-secret-42",
            format!("http://{addr}/client/v4"),
            0.75,
            Duration::from_secs(5),
        );
        let task = json!({"status": "idle"});
        let log = json!({
            "entries": [
                {"kind": "user", "text": "Fix build"},
                {"kind": "tool", "text": "cargo test"},
                {"kind": "assistant", "text": "Still hitting the same compile error on retry 3."}
            ]
        });
        let triage = client.triage_task(&task, &log, 999).unwrap();
        let (req_line, auth_hdr, req_json) = server.join().unwrap();

        assert!(
            req_line.starts_with(
                "POST /client/v4/accounts/acct-test/ai/run/@cf/cloudflare/clef-flash HTTP/"
            ),
            "unexpected request line: {req_line}"
        );
        assert_eq!(auth_hdr, "Bearer tok-secret-42");
        assert_eq!(req_json["model"], "clef-flash");
        assert!(
            req_json["state"]
                .as_str()
                .unwrap()
                .contains("compile error")
        );
        assert_eq!(triage.label, TriageLabel::StuckInLoop);
        assert!(triage.confident);
        assert!((triage.top_prob - 0.86).abs() < 1e-6);
    }

    #[test]
    fn clef_complexity_parses_tiers_and_fails_safe_on_uncertainty() {
        let make = |score: f64, p0: f64, p1: f64, p2: f64, p3: f64| {
            json!({
                "success": true,
                "result": {
                    "model": "clef-flash",
                    "answers": {
                        "complexity": {
                            "type": "score",
                            "score": score,
                            "confidence": 0.5,
                            "probabilities": { "0": p0, "1": p1, "2": p2, "3": p3 }
                        }
                    }
                }
            })
        };

        let light = parse_clef_complexity_response(&make(0.98, 0.12, 0.80, 0.06, 0.02)).unwrap();
        assert_eq!(light.tier, ComplexityTier::Light);
        assert_eq!(light.model, CLEF_FLASH_MODEL);

        let standard = parse_clef_complexity_response(&make(1.66, 0.06, 0.30, 0.54, 0.10)).unwrap();
        assert_eq!(standard.tier, ComplexityTier::Standard);

        let heavy = parse_clef_complexity_response(&make(2.86, 0.01, 0.01, 0.08, 0.90)).unwrap();
        assert_eq!(heavy.tier, ComplexityTier::Heavy);

        // High P(3) tail or uniform uncertainty fails safe to Heavy rather than downgrading.
        let tail_heavy =
            parse_clef_complexity_response(&make(1.87, 0.06, 0.31, 0.34, 0.29)).unwrap();
        assert_eq!(tail_heavy.tier, ComplexityTier::Heavy);

        let uniform = parse_clef_complexity_response(&make(1.50, 0.25, 0.25, 0.25, 0.25)).unwrap();
        assert_eq!(uniform.tier, ComplexityTier::Heavy);

        assert!(parse_clef_complexity_response(&make(3.5, 0.0, 0.0, 0.0, 1.0)).is_err());
    }

    #[test]
    fn route_harness_for_tier_maps_models_and_never_upgrades_default() {
        assert_eq!(
            route_harness_for_tier("claude", ComplexityTier::Light),
            "claude:haiku"
        );
        assert_eq!(
            route_harness_for_tier("claude:opus", ComplexityTier::Standard),
            "claude:sonnet"
        );
        assert_eq!(
            route_harness_for_tier("claude:opus", ComplexityTier::Heavy),
            "claude:opus"
        );
        assert_eq!(
            route_harness_for_tier("claude:haiku", ComplexityTier::Standard),
            "claude:haiku"
        );

        assert_eq!(
            route_harness_for_tier("agy:gemini-4-neon-high", ComplexityTier::Light),
            "agy:gemini-3.8-flash-high"
        );
        assert_eq!(
            route_harness_for_tier("agy:gemini-4-neon-high", ComplexityTier::Standard),
            "agy:gemini-4-neon-medium"
        );
        assert_eq!(
            route_harness_for_tier("agy:gemini-4-neon-high", ComplexityTier::Heavy),
            "agy:gemini-4-neon-high"
        );
        assert_eq!(
            route_harness_for_tier("agy:gemini-3.8-flash-low", ComplexityTier::Light),
            "agy:gemini-3.8-flash-low"
        );
        assert_eq!(
            route_harness_for_tier("pi:anthropic/claude-opus-5-5", ComplexityTier::Light),
            "pi:anthropic/claude-sonnet-5-5"
        );
    }

    #[test]
    fn score_complexity_with_sends_score_rubric_and_work_item() {
        let client = WorkersAiClient::new(
            "acct-1",
            "tok-1",
            DEFAULT_API_BASE,
            0.75,
            Duration::from_secs(5),
        );
        let scored = client
            .score_complexity_with("Fix typo in README", Some("1699"), |url, _, body, _| {
                assert!(url.ends_with(CLEF_FLASH_MODEL));
                assert_eq!(body["questions"]["complexity"]["type"], "score");
                assert_eq!(
                    body["questions"]["complexity"]["criteria"]
                        .as_array()
                        .unwrap()
                        .len(),
                    4
                );
                assert!(body["state"].as_str().unwrap().contains("Work item: 1699"));
                Ok(json!({
                    "success": true,
                    "result": {
                        "model": "clef-flash",
                        "answers": {
                            "complexity": {
                                "score": 0.2,
                                "confidence": 0.7,
                                "probabilities": { "0": 0.85, "1": 0.12, "2": 0.02, "3": 0.01 }
                            }
                        }
                    }
                }))
            })
            .unwrap();
        assert_eq!(scored.tier, ComplexityTier::Light);
        assert!((scored.score - 0.2).abs() < 1e-6);
    }

    #[test]
    fn build_brief_state_includes_prompt_questions_and_preserves_closing_question() {
        let long_body = format!(
            "Implemented the cache rewrite.\n{}\nShould we migrate old entries?",
            "x".repeat(MAX_MESSAGE_CHARS + 500)
        );
        let transcript = json!({
            "question": [{"question": "Use strict mode?"}],
            "entries": [
                {"kind": "user", "text": "Rewrite cache"},
                {"kind": "assistant", "text": long_body}
            ]
        });
        let state = build_brief_state(&transcript, None, None).unwrap();
        assert!(
            state.contains("Interactive prompt questions:\n- Use strict mode?"),
            "{state}"
        );
        assert!(state.contains("Implemented the cache rewrite."), "{state}");
        assert!(state.contains("Should we migrate old entries?"), "{state}");
    }

    #[test]
    fn build_brief_state_excludes_answered_ask_and_pre_answer_messages() {
        let transcript = json!({
            "entries": [
                {"kind": "user", "text": "Clean up bottom sheets"},
                {"kind": "assistant", "text": "Before editing, should we remove the grabber?"},
                {
                    "kind": "ask",
                    "text": "What should happen to the bottom-sheet grabber?\n  - (Recommended) Remove the grabber pill\n  - Make it drag down to dismiss"
                },
                {"kind": "tool", "text": "edit_file: index.html"},
                {"kind": "assistant", "text": "Removed the decorative `.grabber` pill from all bottom sheets in index.html."}
            ]
        });
        let brief_state = build_brief_state(&transcript, None, None).unwrap();
        assert!(
            brief_state.contains("Removed the decorative `.grabber` pill"),
            "{brief_state}"
        );
        assert!(
            !brief_state.contains("What should happen to the bottom-sheet grabber?"),
            "{brief_state}"
        );
        assert!(
            !brief_state.contains("Before editing, should we remove the grabber?"),
            "{brief_state}"
        );

        let triage_state = build_triage_state(&json!({"status": "done"}), &transcript).unwrap();
        assert!(
            !triage_state.contains("What should happen to the bottom-sheet grabber?"),
            "{triage_state}"
        );
        assert!(
            triage_state.contains("Removed the decorative `.grabber` pill"),
            "{triage_state}"
        );
    }
}
