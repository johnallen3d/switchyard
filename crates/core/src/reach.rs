//! Which hosts answer, as this process has seen: over SSH from each
//! `rex::host_bash` call, and over Rex from switchyard-server's watchers.
//!
//! Background loops ask `resting` before they call a host, so one that is
//! asleep or offline is tried less and less often: normally until SSH has
//! failed twice in a row, then after 1, 2, 4 and at most every 5 minutes
//! (every minute while its Rex server still answers). A
//! watcher keeps trying its Rex server at least once a minute, so when it
//! hears from it again the rest is over at once (`rex_answered`). Nothing
//! John starts asks, so it always tries, and an answer ends the rest too.
//!
//! A host that goes away is logged once, whichever way it was noticed, and
//! once more when everything that failed answers again.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// SSH failures in a row that make a host count as unreachable.
const FAILURES: u32 = 2;
const FIRST_REST: Duration = Duration::from_mins(1);
const LONGEST_REST: Duration = Duration::from_mins(5);

#[derive(Default)]
struct Host {
    /// SSH failures since it last answered.
    failures: u32,
    /// When the last SSH outcome that counted came in.
    heard: Option<Instant>,
    rest_until: Option<Instant>,
    ssh_down: bool,
    /// Whether a watcher has its Rex server; None when nothing watches it.
    rex_up: Option<bool>,
    /// Since when it is unreachable, once that is logged.
    away: Option<Instant>,
}

impl Host {
    /// A call that started at `started` failed at `now`. Calls made at the
    /// same moment fail together and count once, and one that hung since
    /// before the host last answered says nothing new.
    fn ssh_failed(&mut self, started: Instant, now: Instant) {
        if self.heard.is_some_and(|at| started < at) {
            return;
        }
        self.heard = Some(now);
        self.failures += 1;
        if self.failures >= FAILURES {
            self.ssh_down = true;
            let doublings = (self.failures - FAILURES).min(8);
            // With Rex up there will be no return for the watcher to notice.
            let longest = if self.rex_up == Some(true) {
                FIRST_REST
            } else {
                LONGEST_REST
            };
            self.rest_until = Some(now + (FIRST_REST * 2_u32.pow(doublings)).min(longest));
        }
    }

    fn ssh_answered(&mut self, now: Instant) {
        self.failures = 0;
        self.heard = Some(now);
        self.rest_until = None;
        self.ssh_down = false;
    }

    /// The Rex server answers; whether it didn't before. SSH is worth trying
    /// at once then, with short rests again if it isn't up yet.
    fn rex_answered(&mut self) -> bool {
        if self.rex_up.replace(true) != Some(false) {
            return false;
        }
        self.failures = self.failures.min(1);
        self.rest_until = None;
        true
    }

    fn resting(&self, now: Instant) -> bool {
        self.rest_until.is_some_and(|until| now < until)
    }

    /// The line to log when `host` has just gone away (for the reason `why`)
    /// or come back.
    fn news(&mut self, host: &str, why: &str, now: Instant) -> Option<String> {
        match (self.ssh_down || self.rex_up == Some(false), self.away) {
            (true, None) => {
                self.away = Some(now);
                Some(format!("{host} is unreachable: {why}"))
            }
            (false, Some(since)) => {
                self.away = None;
                let mins = now.saturating_duration_since(since).as_secs() / 60;
                Some(format!("{host} is reachable again after {mins} min"))
            }
            _ => None,
        }
    }
}

static HOSTS: Mutex<Option<HashMap<String, Host>>> = Mutex::new(None);

fn hosts() -> MutexGuard<'static, Option<HashMap<String, Host>>> {
    HOSTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Update `host` and log what that changes.
fn update<T>(host: &str, why: &str, f: impl FnOnce(&mut Host, Instant) -> T) -> T {
    let now = Instant::now();
    let (result, news) = {
        let mut hosts = hosts();
        let h = hosts
            .get_or_insert_default()
            .entry(host.to_string())
            .or_default();
        let result = f(h, now);
        (result, h.news(host, why, now))
    };
    if let Some(line) = news {
        crate::rex::diagnose(&line);
    }
    result
}

fn ask(host: &str, f: impl FnOnce(&Host) -> bool) -> bool {
    hosts().as_ref().and_then(|h| h.get(host)).is_some_and(f)
}

/// An SSH call to `host`, started at `started`, couldn't connect or lost
/// its connection.
pub fn ssh_failed(host: &str, started: Instant) {
    update(host, "no answer over SSH", |h, now| {
        h.ssh_failed(started, now);
    });
}

pub fn ssh_answered(host: &str) {
    update(host, "", Host::ssh_answered);
}

/// `host`'s Rex server can't be reached, or its watcher lost it.
pub fn rex_failed(host: &str, why: &str) {
    update(host, why, |h, _| h.rex_up = Some(false));
}

/// `host`'s Rex server answers. True when it didn't before, so that the
/// caller can run the checks that waited for it.
#[must_use]
pub fn rex_answered(host: &str) -> bool {
    update(host, "", |h, _| h.rex_answered())
}

/// Whether background work should leave `host` alone for now.
#[must_use]
pub fn resting(host: &str) -> bool {
    let now = Instant::now();
    ask(host, |h| h.resting(now))
}

/// Whether `host`'s watcher is waiting for its Rex server to come back.
#[must_use]
pub fn rex_down(host: &str) -> bool {
    ask(host, |h| h.rex_up == Some(false))
}

/// Drop what is known of `host`, when nothing watches it any more.
pub fn forget(host: &str) {
    if let Some(hosts) = hosts().as_mut() {
        hosts.remove(host);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_slow_down_and_the_watcher_ends_the_rest() {
        let t0 = Instant::now();
        let at = |secs| t0 + Duration::from_secs(secs);
        let mut h = Host::default();
        // Three calls made together fail together: one failure.
        for _ in 0..3 {
            h.ssh_failed(at(0), at(3));
        }
        assert!(!h.resting(at(3)));
        h.ssh_failed(at(30), at(33));
        assert!(h.resting(at(92)) && !h.resting(at(93)));
        for _ in 0..20 {
            h.ssh_failed(at(100), at(100));
        }
        assert!(h.resting(at(399)) && !h.resting(at(400)));

        // A watcher that never lost Rex says nothing about SSH, but caps
        // the rest.
        assert!(!h.rex_answered());
        assert!(h.resting(at(101)));
        h.ssh_failed(at(110), at(110));
        assert!(h.resting(at(169)) && !h.resting(at(170)));
        h.rex_up = Some(false);
        assert!(h.rex_answered());
        assert!(!h.resting(at(111)));
        // SSH isn't up yet: it rests again.
        h.ssh_failed(at(112), at(115));
        assert!(h.resting(at(174)) && !h.resting(at(175)));

        h.ssh_answered(at(200));
        // A call that hung since before the answer doesn't count.
        h.ssh_failed(at(190), at(220));
        assert_eq!(h.failures, 0);
    }

    #[test]
    fn going_away_and_coming_back_are_logged_once_each() {
        let t0 = Instant::now();
        let at = |secs| t0 + Duration::from_secs(secs);
        let mut h = Host::default();
        h.ssh_failed(at(0), at(3));
        assert_eq!(h.news("mac", "ssh", at(3)), None);
        h.rex_up = Some(false);
        assert_eq!(
            h.news("mac", "timed out", at(4)).as_deref(),
            Some("mac is unreachable: timed out")
        );
        h.ssh_failed(at(30), at(33));
        assert_eq!(h.news("mac", "ssh", at(33)), None);
        h.rex_answered();
        // SSH still fails.
        assert_eq!(h.news("mac", "", at(600)), None);
        h.ssh_answered(at(604));
        assert_eq!(
            h.news("mac", "", at(604)).as_deref(),
            Some("mac is reachable again after 10 min")
        );
        assert_eq!(h.news("mac", "", at(700)), None);
    }
}
