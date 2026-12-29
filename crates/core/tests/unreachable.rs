//! Tasks on a host that can't be reached, with a fake `ssh` and `rex` and
//! state of its own. One test, as it sets the process's environment.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use serde_json::json;
use switchyard_core::tasks::reconcile_tasks;
use switchyard_core::{reach, rex};

fn program(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_host_that_is_away_keeps_its_tasks_and_is_asked_less() {
    let dir = std::env::temp_dir().join(format!("switchyard-unreachable-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for sub in ["bin", "run", "state/rex", "config", "home"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let calls = dir.join("calls");
    let ssh = dir.join("bin/ssh");
    program(
        &ssh,
        &format!("echo \"$*\" >> '{}'\nexit 255", calls.display()),
    );
    program(&dir.join("bin/rex"), "exit 1");
    let path = format!(
        "{}:{}",
        dir.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    for (var, value) in [
        ("PATH", path),
        ("REX_BIN_DIR", dir.join("bin").display().to_string()),
        ("XDG_RUNTIME_DIR", dir.join("run").display().to_string()),
        ("XDG_STATE_HOME", dir.join("state").display().to_string()),
        ("XDG_CONFIG_HOME", dir.join("config").display().to_string()),
        ("HOME", dir.join("home").display().to_string()),
    ] {
        // SAFETY: the only test in this process, before it starts threads.
        unsafe { std::env::set_var(var, value) };
    }
    std::fs::write(
        dir.join("state/rex/spawn-tasks.json"),
        json!([{
            "host": "faraway", "session_id": "s", "window_id": "w", "project": "p",
            "name": "n", "branch": "feature/n", "repo": "/r", "worktree": "/r/n",
            "created_at": rex::now() - 9999, "ended_at": null,
        }])
        .to_string(),
    )
    .unwrap();
    let asked = || std::fs::read_to_string(&calls).map_or(0, |s| s.lines().count());

    reconcile_tasks().unwrap();
    assert!(!reach::resting("faraway"));
    reconcile_tasks().unwrap();
    assert!(reach::resting("faraway"));
    assert_eq!(asked(), 2);
    let tasks = reconcile_tasks().unwrap();
    assert_eq!(asked(), 2, "a resting host was asked");
    assert!(tasks[0]["ended_at"].is_null());

    // Running out of time isn't a failure to connect.
    program(&ssh, "sleep 5");
    for _ in 0..2 {
        let slow = rex::host_bash_within("slow", "true", Duration::from_millis(50));
        assert!(slow.unwrap_err().contains("timed out"));
    }
    assert!(!reach::resting("slow"));

    let args = std::fs::read_to_string(&calls).unwrap();
    assert!(args.contains("ServerAliveInterval=10"));
    let _ = std::fs::remove_dir_all(&dir);
}
