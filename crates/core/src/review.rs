//! Reviewing in tuicr, for the tab picker's review float (`switchyard
//! review`, see the CLI): a task's changes in its checkout, to send the
//! review to its agent, or a pull request on GitHub.
//!
//! A task's review runs on the agent's host. For an agent elsewhere, the
//! float runs `open`, which starts the same `switchyard review` in a tab of
//! the agent's session there, and `wait`s for it to end. Everything up to
//! sending the review then happens on that host, so losing the connection
//! only stops the waiting.
//!
//! On the agent's host, `prepare` writes a small script into a fresh
//! temporary folder, `run` runs it in the terminal, and `collect` reads back
//! what it left and removes the folder. The script runs tuicr in the checkout on
//! the branch's commits since its base (the nearest of local and origin's
//! default branches, as core's `changes` finds it) and the working
//! tree, with `--stdout`: tuicr draws on the terminal, and its `y` writes
//! the review as Markdown to stdout and quits, which the script keeps in a
//! file.
//! Quitting with `:q` leaves no review.
//!
//! tuicr keeps a review's comments in a session between runs; `clear`
//! drops them (keeping the files marked reviewed) once the review has
//! reached the agent, so the next review starts afresh.

use std::process::{Command, ExitStatus, Output, Stdio};
use std::time::Duration;

use serde_json::Value;

use crate::changes::BASE_SH;
use crate::rex::{host_bash, local_label, rex, rex_command, rex_json, sh_quote};
use crate::transcript::unhex;

/// The review float's pane label.
pub const LABEL: &str = "switchyard-review";

/// `switchyard review task`'s exit status when John quit without sending a
/// review.
pub const QUIT: u8 = 10;

/// Puts the user's own tools (tuicr, Git) on `PATH`, for a pane or SSH
/// command that may start with a bare one.
pub const PATH_SETUP: &str = "PATH=\"$HOME/.local/bin:$HOME/.nix-profile/bin:\
/etc/profiles/per-user/$(id -un)/bin:/run/current-system/sw/bin:/opt/homebrew/bin:$PATH\"; \
export PATH";

/// The script `run` runs, with the checkout as `$1`; it leaves tuicr's
/// review, stderr and exit status beside itself.
fn script() -> String {
    format!(
        r#"{PATH_SETUP}
here=$(dirname "$0")
cd "$1" || {{ echo "no checkout at $1" >"$here/stderr"; echo 1 >"$here/status"; exit 1; }}
{BASE_SH}if [ -n "$base" ] && [ "$best" -gt 0 ]; then
  set -- -r "$base..HEAD"
else
  set --
fi
tuicr -w "$@" --stdout --no-update-check >"$here/review.md" 2>"$here/stderr"
echo $? >"$here/status"
"#
    )
}

/// The agent's host for a picker target: `-` for this host, else the
/// hex-encoded Rex label.
#[must_use]
pub fn target_host(target: &str) -> String {
    if target == "-" {
        local_label()
    } else {
        unhex(target)
    }
}

/// Start the review of the task at `place` (see `panes`) in `session` on
/// `host`, another host, in a tab of its own there, without showing it; or
/// find the one already open. A review tab whose program has exited, which
/// Rex keeps after a quick failure, is closed first. Gives the tab's pane.
///
/// # Errors
///
/// Fails when the host's Rex server can't be reached or refuses the tab, or
/// the task's tab is gone.
pub fn open(host: &str, session: &str, place: &str) -> Result<String, String> {
    let list = rex_json(host, &["window", "ls", "-s", session, "--json"])?;
    let label = tab_label(&list, place).ok_or("the task's tab is gone")?;
    if let Some(block) = open_review(&list, &label) {
        let process = rex_json(
            host,
            &["block", "call", "-s", session, "-b", &block, "process"],
        )?;
        if process["last_exit"].is_null() {
            return Ok(block);
        }
        rex(host, &["block", "close", "-s", session, &block])?;
    }
    let run = format!("{PATH_SETUP}; exec switchyard review task - \"$@\"");
    let mut args = vec!["window", "new", "--focus=false", "-s", session, &label];
    args.extend(["--json", "--", "sh", "-c", &run, "sh", session, place]);
    rex_json(host, &args)?["block_ids"][0]
        .as_str()
        .map(String::from)
        .ok_or_else(|| "rex window new returned no block".to_string())
}

/// The name of the review tab for the task at `place`, from the name of its
/// tab or pane in `rex window ls` output.
fn tab_label(list: &Value, place: &str) -> Option<String> {
    let windows = list["windows"].as_array()?;
    let name = windows.iter().find_map(|w| {
        if w["window_id"].as_str() == Some(place) {
            return w["label"].as_str();
        }
        blocks(w)
            .find(|b| b["block_id"].as_str() == Some(place))
            .and_then(|b| b["label"].as_str())
    })?;
    Some(format!("review {name}"))
}

/// The pane of the tab `label` in `rex window ls` output.
fn open_review(list: &Value, label: &str) -> Option<String> {
    let windows = list["windows"].as_array()?;
    let tab = windows
        .iter()
        .find(|w| w["label"].as_str() == Some(label))?;
    blocks(tab).next()?["block_id"].as_str().map(String::from)
}

fn blocks(window: &Value) -> impl Iterator<Item = &Value> {
    let layers = window["layers"].as_array().into_iter().flatten();
    layers.flat_map(|l| l["blocks"].as_array().into_iter().flatten())
}

/// How a review on another host stands.
#[derive(Debug, PartialEq, Eq)]
pub enum Waited {
    /// It is still open.
    Running,
    /// It ended by itself, with this exit status: 0 once the review is sent,
    /// `QUIT`, 1 for a failure John has seen there, or another when it
    /// couldn't run.
    Exited(i64),
    /// Its tab is gone.
    Closed,
    /// The host can't be reached; the review goes on there. Why, from Rex.
    Lost(String),
}

/// Wait up to `limit` for the review `open` started in pane `block` to end.
/// A long wait should be made of several: each connects anew, so one can't
/// hang on a dead connection.
#[must_use]
pub fn wait(host: &str, session: &str, block: &str, limit: Duration) -> Waited {
    let limit = format!("{}s", limit.as_secs());
    let out = rex_command()
        .args(["-S", host, "wait", block, "-s", session])
        .args(["--for", &limit, "--json"])
        .stdin(Stdio::null())
        .output();
    match out {
        Ok(out) => waited(
            out.status.code(),
            &String::from_utf8_lossy(&out.stdout),
            &String::from_utf8_lossy(&out.stderr),
        ),
        Err(e) => Waited::Lost(format!("rex: {e}")),
    }
}

/// Read what `rex wait --json` gave: the event that ended the wait, if one
/// did, else only its status (3 for a target that doesn't exist) and error.
fn waited(status: Option<i32>, stdout: &str, stderr: &str) -> Waited {
    if let Ok(event) = serde_json::from_str::<Value>(stdout) {
        return event["exit_code"]
            .as_i64()
            .map_or(Waited::Closed, Waited::Exited);
    }
    if status == Some(3) {
        Waited::Closed
    } else if stderr.contains("wait timed out") {
        Waited::Running
    } else {
        Waited::Lost(stderr.trim().to_string())
    }
}

/// Run a Bash script here.
fn bash(script: &str) -> Result<Output, String> {
    host_bash(&local_label(), script).ok_or_else(|| "can't run bash".to_string())
}

/// Write the review script into a new temporary folder, and give the
/// folder.
///
/// # Errors
///
/// Fails when the folder can't be made.
pub fn prepare() -> Result<String, String> {
    let out = bash(&format!(
        "d=$(mktemp -d \"${{TMPDIR:-/tmp}}/switchyard-review.XXXXXX\") || exit 1\n\
         cat >\"$d/run.sh\" <<'SWITCHYARD_REVIEW'\n{}SWITCHYARD_REVIEW\n\
         printf %s \"$d\"\n",
        script()
    ))?;
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || dir.is_empty() {
        return Err("can't make a temporary folder".to_string());
    }
    Ok(dir)
}

/// Run the script `prepare` wrote in `folder` on `checkout`, in this
/// terminal.
///
/// # Errors
///
/// Fails when the shell can't be started.
pub fn run(folder: &str, checkout: &str) -> Result<ExitStatus, String> {
    Command::new("sh")
        .arg(format!("{folder}/run.sh"))
        .arg(checkout)
        .status()
        .map_err(|e| format!("can't run the review: {e}"))
}

/// What a review run left.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// tuicr's exit status, when it got as far as having one.
    pub status: Option<i32>,
    /// What tuicr wrote to stderr: its session and summary lines, or why
    /// it failed.
    pub stderr: String,
    /// The review, Markdown; empty when John quit without one.
    pub review: String,
}

impl Outcome {
    /// tuicr's session slug, for `clear`.
    #[must_use]
    pub fn session(&self) -> Option<&str> {
        self.line("tuicr-session:")
    }

    /// tuicr's summary: files reviewed and comments added.
    #[must_use]
    pub fn summary(&self) -> Option<&str> {
        self.line("tuicr-summary:")
    }

    fn line(&self, prefix: &str) -> Option<&str> {
        self.stderr
            .lines()
            .find_map(|l| l.strip_prefix(prefix))
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

/// Read what the review in `folder` left, then remove the folder.
///
/// # Errors
///
/// Fails when Bash can't be run.
pub fn collect(folder: &str) -> Result<Outcome, String> {
    let d = sh_quote(folder);
    let out = bash(&format!(
        "cat {d}/status 2>/dev/null; printf '\\0'; cat {d}/stderr 2>/dev/null; \
         printf '\\0'; cat {d}/review.md 2>/dev/null; rm -rf {d}"
    ))?;
    Ok(parse(&String::from_utf8_lossy(&out.stdout)))
}

fn parse(text: &str) -> Outcome {
    let mut parts = text.splitn(3, '\0');
    let status = parts.next().and_then(|s| s.trim().parse().ok());
    let stderr = parts.next().unwrap_or_default().trim().to_string();
    let review = parts.next().unwrap_or_default().trim().to_string();
    Outcome {
        status,
        stderr,
        review,
    }
}

/// Drop the comments of tuicr's review session `session` of `checkout`,
/// keeping its reviewed marks.
///
/// # Errors
///
/// Fails when tuicr refuses.
pub fn clear(checkout: &str, session: &str) -> Result<(), String> {
    let out = bash(&format!(
        "{PATH_SETUP}; tuicr review clearc --repo {} --session {} >/dev/null",
        sh_quote(checkout),
        sh_quote(session)
    ))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("tuicr couldn't clear review session {session}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_splits_status_stderr_and_review() {
        let o = parse(
            "0\n\0tuicr-session: repo@feat/x\ntuicr-summary: reviewed 0/4 files, 1 comment added\n\
             \0## Session: repo@feat/x\n\n1. **[ISSUE]** `f.txt:3` - fix\n",
        );
        assert_eq!(o.status, Some(0));
        assert_eq!(o.session(), Some("repo@feat/x"));
        assert_eq!(o.summary(), Some("reviewed 0/4 files, 1 comment added"));
        assert!(o.review.starts_with("## Session"));
        assert!(o.review.ends_with("- fix"));
    }

    #[test]
    fn parse_a_run_that_never_started() {
        let o = parse("\0\0");
        assert_eq!(o, Outcome::default());
        assert_eq!(o.session(), None);
    }

    #[test]
    fn the_script_reviews_the_branch_and_working_tree() {
        let s = script();
        assert!(s.contains("tuicr -w \"$@\" --stdout"));
        assert!(s.contains("set -- -r \"$base..HEAD\""));
        assert!(s.contains("origin/main origin/master"));
        // It ends before the heredoc's terminator, on a line of its own.
        assert!(s.ends_with('\n'));
        assert!(!s.contains("SWITCHYARD_REVIEW"));
    }

    #[test]
    fn waiting_tells_an_ended_review_from_a_lost_host() {
        // What rex 1.0.2 prints in each case.
        let quit = "{\"exit_code\":10,\"error\":\"exit status 10\"}\n";
        assert_eq!(
            waited(Some(10), quit, "Error: exit status 10"),
            Waited::Exited(i64::from(QUIT))
        );
        let closed = "{\"block_id\":\"block:1\"}\n";
        assert_eq!(waited(Some(1), closed, ""), Waited::Closed);
        let gone = "Error: block or window target \"block:1\" not found";
        assert_eq!(waited(Some(3), "", gone), Waited::Closed);
        let timeout = "Error: wait timed out after 2s: context deadline exceeded";
        assert_eq!(waited(Some(1), "", timeout), Waited::Running);
        let down = "Error: connecting to Rex server http://h: connection refused";
        assert_eq!(waited(Some(4), "", down), Waited::Lost(down.into()));
    }

    #[test]
    fn an_open_review_is_found_by_its_tasks_name() {
        let tab = |id: &str, label: &str, block: &str, name: &str| {
            serde_json::json!({"window_id": id, "label": label,
                "layers": [{"blocks": [{"block_id": block, "label": name}]}]})
        };
        let list = serde_json::json!({"windows": [
            tab("window:1", "fix-it", "block:1", "shell"),
            tab("window:2", "kids", "block:2", "p/child"),
            tab("window:3", "review fix-it", "block:3", "shell"),
        ]});
        let label = tab_label(&list, "window:1").unwrap();
        assert_eq!(open_review(&list, &label).as_deref(), Some("block:3"));
        let label = tab_label(&list, "block:2").unwrap();
        assert_eq!(label, "review p/child");
        assert_eq!(open_review(&list, &label), None);
        assert_eq!(tab_label(&list, "window:9"), None);
    }
}
