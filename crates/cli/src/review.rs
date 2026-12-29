//! `switchyard review ...`: what the tab picker's review float runs (see
//! core's `review`). `task` reviews the changes of the agent task in a tab
//! in tuicr and, once John says so, sends the review to the agent as if
//! he typed it; `pr` reviews a pull request in tuicr, which submits it to
//! GitHub itself. The float closes when this exits, so a failure waits
//! for Enter before it does.
//!
//! For an agent on another host, `task` runs itself there in a tab, shows
//! John that tab, and brings him back to the float's when it ends.

use std::io::{self, BufRead, Write};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use switchyard_core::actions;
use switchyard_core::changes::task_dir;
use switchyard_core::review::{self, Outcome, Waited};
use switchyard_core::rex::{home, local_label, log, rex, select};
use switchyard_core::sessions::work_env;

pub const USAGE: &str = "usage: switchyard review task TARGET SESSION_ID WINDOW_ID
       switchyard review pr PROFILE PR

task reviews the changes of the agent task in the tab (TARGET is - for
this host, else its hex-encoded Rex label) in tuicr, in its checkout on
its host: the branch's commits since its base and the working tree. y in
tuicr ends the review; Enter then sends it to the agent as if typed in its
tab, and clears the comments from tuicr's session. On another host the
review runs in a Rex tab there, which this shows and waits for. The exit
status is 10 when no review was sent. pr reviews the pull
request PR (owner/repo#N or its URL) in tuicr, with gh under PROFILE's
account (work loads amfaro's env); tuicr's :submit sends the review.";

pub fn main(args: &[&str]) -> ExitCode {
    let result = match args {
        ["task", target, session, window] => task(target, session, window),
        ["pr", profile, reference] => pr(profile, reference).map(|()| ExitCode::SUCCESS),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("\n{e}");
            wait_for_enter();
            ExitCode::FAILURE
        }
    }
}

/// How long one wait for a review on another host lasts (see
/// `review::wait`).
const WAIT: Duration = Duration::from_secs(60);

/// How long to leave a host that can't be reached before trying it again.
const RETRY: Duration = Duration::from_secs(5);

/// How soon a review that can't run on another host ends.
const STARTUP: Duration = Duration::from_secs(3);

fn task(target: &str, session: &str, window: &str) -> Result<ExitCode, String> {
    let host = review::target_host(target);
    println!("Opening the review on {host}…");
    if host != local_label() {
        return away(&host, session, window);
    }
    let checkout = task_dir(&host, session, window)?;
    let folder = review::prepare()?;
    let ran = review::run(&folder, &checkout);
    let outcome = review::collect(&folder)?;
    let status = ran?;
    match outcome.status {
        Some(0) => {}
        Some(_) => return Err(failure("tuicr failed", &outcome)),
        None => return Err(format!("the review didn't run on {host} ({status})")),
    }
    // Quit without a review: nothing to send.
    if outcome.review.is_empty() || !send(&host, session, window, &checkout, &outcome)? {
        return Ok(ExitCode::from(review::QUIT));
    }
    Ok(ExitCode::SUCCESS)
}

/// Review the task on `host`, another host, in a tab there: show the tab,
/// wait for the review to end, then show the float's own tab again if John is
/// still there. Closing the float, or losing the host, leaves the review
/// open; reviewing the task again returns to it.
fn away(host: &str, session: &str, window: &str) -> Result<ExitCode, String> {
    let block = review::open(host, session, window)?;
    println!("It is in a tab of its own there, and ending it leads back here.");
    println!("Ctrl-C stops waiting and leaves it open; ctrl-t on the agent returns to it.");
    if let Err(e) = select(host, session, &block) {
        eprintln!("{e}");
    }
    let shown = Instant::now();
    let status = wait(host, session, &block);
    log(&format!(
        "review of {window} on {host}: exit status {status:?}"
    ));
    let Some(status) = status else {
        // Its tab was closed, or it ended while the host was lost: John may
        // be anywhere by now.
        return Ok(ExitCode::FAILURE);
    };
    // Rex keeps the tab of a program that fails at once.
    let _ = rex(host, &["block", "close", "-s", session, &block]);
    let known = u8::try_from(status)
        .ok()
        .filter(|s| [0, 1, review::QUIT].contains(s));
    // Rex can't say what John is looking at. But these reviews end on a key
    // he presses in their tab, and one that couldn't run ends as it is shown.
    if (known.is_some() || shown.elapsed() < STARTUP)
        && let Ok(own) = std::env::var("REX_BLOCK")
        && let Err(e) = select(&local_label(), "", &own)
    {
        log(&format!("can't show the picker after a review: {e}"));
    }
    known.map(ExitCode::from).ok_or_else(|| {
        format!(
            "the review couldn't run on {host} (exit status {status}); is Switchyard installed there?"
        )
    })
}

/// Wait for the review in pane `block` to end, through lost connections: its
/// exit status, or None when its tab is gone.
fn wait(host: &str, session: &str, block: &str) -> Option<i64> {
    let mut lost = false;
    loop {
        // After a loss, a short wait tells soon whether the host is back.
        let limit = if lost { Duration::from_secs(1) } else { WAIT };
        match review::wait(host, session, block, limit) {
            Waited::Running => {
                if lost {
                    println!("Connected to {host} again.");
                }
                lost = false;
            }
            Waited::Lost(why) => {
                if !lost {
                    println!("Lost {host}; the review is still open there. Trying again…\n{why}");
                }
                lost = true;
                std::thread::sleep(RETRY);
            }
            Waited::Exited(status) => return Some(status),
            Waited::Closed => return None,
        }
    }
}

/// Ask, then send the review to the agent and clear tuicr's comments; a
/// review that can't be sent is kept in a file. Gives whether it was sent.
fn send(
    host: &str,
    session: &str,
    window: &str,
    checkout: &str,
    outcome: &Outcome,
) -> Result<bool, String> {
    clear_screen();
    println!("{}\n", outcome.review);
    if let Some(summary) = outcome.summary() {
        println!("tuicr: {summary}");
    }
    print!("Enter sends this review to the agent; n and Enter keeps it in tuicr: ");
    let _ = io::stdout().flush();
    let mut answer = String::new();
    let _ = io::stdin().lock().read_line(&mut answer);
    if answer.trim().eq_ignore_ascii_case("n") {
        return Ok(false);
    }
    match actions::message(host, session, window, &outcome.review) {
        Ok(sent) => {
            if let Some(slug) = outcome.session()
                && let Err(e) = review::clear(checkout, slug)
            {
                return Err(format!("{sent}, but {e}"));
            }
            Ok(true)
        }
        Err(e) => Err(match keep(&outcome.review) {
            Ok(path) => format!("{e}\nThe review is in {path} on {host}"),
            Err(keep_err) => format!("{e}\n{keep_err}"),
        }),
    }
}

/// Write an unsent review to Switchyard's state folder, and give its path.
fn keep(review: &str) -> Result<String, String> {
    let dir = std::env::var_os("XDG_STATE_HOME")
        .map_or_else(|| home().join(".local/state"), std::path::PathBuf::from)
        .join("switchyard/reviews");
    std::fs::create_dir_all(&dir).map_err(|e| format!("can't keep the review: {e}"))?;
    let path = dir.join(format!("{}.md", switchyard_core::rex::now()));
    std::fs::write(&path, review).map_err(|e| format!("can't keep the review: {e}"))?;
    Ok(path.display().to_string())
}

fn pr(profile: &str, reference: &str) -> Result<(), String> {
    let env = if profile == "work" {
        work_env()?
    } else {
        Vec::new()
    };
    let status = Command::new("tuicr")
        .args(["pr", reference, "--no-update-check"])
        .envs(env)
        .current_dir(home())
        .status()
        .map_err(|e| format!("can't run tuicr: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("tuicr failed ({status})"))
    }
}

fn failure(what: &str, outcome: &Outcome) -> String {
    let why: Vec<&str> = outcome
        .stderr
        .lines()
        .filter(|l| !l.starts_with("tuicr-session:") && !l.starts_with("tuicr-summary:"))
        .collect();
    if why.is_empty() {
        what.to_string()
    } else {
        format!("{what}: {}", why.join("\n"))
    }
}

fn clear_screen() {
    print!("\x1b[2J\x1b[H");
}

fn wait_for_enter() {
    eprint!("Press Enter to close.");
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
}
