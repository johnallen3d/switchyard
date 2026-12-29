//! The task registry in the background. Checking tasks against their hosts
//! (core's `reconcile_tasks`: worktrees over SSH, tabs over Rex, ending the
//! gone ones) takes a few hundred milliseconds, so the server never does it
//! for a request. It runs when a watcher hears a tab, pane or session
//! close, when the registry file changes (a launch, an archive), and every
//! minute for what no event shows, such as a worktree removed by hand. A
//! client that has just archived, resumed or launched asks for one at once
//! (`refresh`), rather than waiting for the registry poll. So does a watcher
//! that hears from a host again; until then a host that keeps failing is
//! asked less often (core's `reach`), and its tasks keep what was last read.
//! Between checks the tasks get live status from the watchers' rows.
//! After each check, tasks whose work has landed upstream and whose agent
//! has gone quiet are archived (core's `auto_archive`), and so are clean,
//! landed orphan worktrees. Every `orphans::SCAN_SECS` it also scans the
//! catalog projects for orphan worktrees, linked worktrees no task owns,
//! and records the new ones (core's `orphans::record_orphans`), which
//! changes the registry and so prompts the next check.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use switchyard_core::actions::auto_archive;
use switchyard_core::orphans::{SCAN_SECS, record_orphans};
use switchyard_core::tasks::{load_tasks, reconcile_tasks, tasks_path};

use crate::state::Shared;

/// Checks with nothing to prompt them.
const EVERY: Duration = Duration::from_secs(60);

/// Wait this long after a trigger for the rest of its burst (closing a tab
/// closes its panes too; an archive closes the tab, then rewrites the
/// registry).
const SETTLE: Duration = Duration::from_millis(500);

/// How often to look at the registry file; std has no portable file events,
/// and a stat costs nothing.
const POLL: Duration = Duration::from_secs(1);

/// The registry file's modification time and size, to notice changes.
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Read the registry for a first answer, then reconcile on each trigger
/// from `triggers` (and the timer) until every sender is gone.
pub fn run(shared: &Arc<Shared>, triggers: &Receiver<&'static str>) {
    let read_at = Instant::now();
    shared.update(|s| s.set_tasks(load_tasks(), false, read_at));
    let mut why = "start";
    let mut scanned: Option<Instant> = None;
    loop {
        let started = Instant::now();
        let mut got = reconcile_tasks();
        if let Err(e) = &got {
            crate::log(&format!("tasks ({why}): {e}"));
        }
        // What this check read itself, which is all an archive may go by.
        let checked = got.as_ref().ok().cloned().unwrap_or_default();
        if let Ok(tasks) = &mut got {
            shared.lock().keep_last_known(tasks);
        }
        shared.update(|s| s.set_tasks(got, true, Instant::now()));
        // An archive rewrites the registry, which prompts the next check.
        for outcome in auto_archive(&checked) {
            crate::log(&format!("auto-archive: {}", outcome.unwrap_or_else(|e| e)));
        }
        if scanned.is_none_or(|at| at.elapsed() >= Duration::from_secs(SCAN_SECS)) {
            scanned = Some(Instant::now());
            match record_orphans() {
                Ok(new) => {
                    for orphan in new {
                        crate::log(&format!("orphan worktree: {orphan}"));
                    }
                }
                Err(e) => crate::log(&format!("orphan scan: {e}")),
            }
        }
        shared.check_wakes();
        if started.elapsed() > Duration::from_secs(5) {
            crate::log(&format!(
                "tasks ({why}): checking took {:.1} s",
                started.elapsed().as_secs_f64()
            ));
        }
        why = match triggers.recv_timeout(EVERY) {
            Ok(why) => why,
            Err(RecvTimeoutError::Timeout) => "timer",
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Let the burst finish, and fold it into this one check. A client's
        // refresh comes after its action has finished: check at once.
        let mut now = why == "refresh";
        while let Ok(w) = triggers.try_recv() {
            now |= w == "refresh";
        }
        if now {
            why = "refresh";
        } else {
            thread::sleep(SETTLE);
            while triggers.try_recv().is_ok() {}
        }
    }
}

/// Trigger a check when the registry file changes. A check that saves the
/// registry changes it too, which costs one more check that saves nothing.
pub fn watch_registry(trigger: &Sender<&'static str>) {
    let path = tasks_path();
    let mut last = stamp(&path);
    loop {
        thread::sleep(POLL);
        let now = stamp(&path);
        if now != last {
            last = now;
            if trigger.send("registry").is_err() {
                return;
            }
        }
    }
}
