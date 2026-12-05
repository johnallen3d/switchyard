//! A long-running process (switchyard-server) sees projects and hosts added
//! to config.toml after it started, without a restart.
//!
//! Its own test binary with a single test, because it sets `XDG_CONFIG_HOME`
//! and no sibling test may touch the environment concurrently.

use std::ffi::OsString;
use std::path::PathBuf;

use switchyard_core::hosts::{Project, catalog, dev_hosts, pool};

/// Restores `XDG_CONFIG_HOME` and removes the temp config dir, even when an
/// assertion panics.
struct Guard {
    dir: PathBuf,
    before: Option<OsString>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: this binary's only test; nothing else reads or writes the
        // environment concurrently.
        match self.before.take() {
            Some(v) => unsafe { std::env::set_var("XDG_CONFIG_HOME", v) },
            None => unsafe { std::env::remove_var("XDG_CONFIG_HOME") },
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn names(catalog: &[Project]) -> Vec<String> {
    catalog.iter().map(|p| p.name.clone()).collect()
}

#[test]
fn catalog_and_hosts_follow_config_edits() {
    let dir = std::env::temp_dir().join(format!("switchyard-reload-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("switchyard")).unwrap();
    let guard = Guard {
        dir,
        before: std::env::var_os("XDG_CONFIG_HOME"),
    };
    // SAFETY: as in `Guard::drop`.
    unsafe { std::env::set_var("XDG_CONFIG_HOME", &guard.dir) };
    let write =
        |toml: &str| std::fs::write(guard.dir.join("switchyard/config.toml"), toml).unwrap();

    write(
        r#"
        hosts = ["miller"]
        [[projects]]
        profile = "personal"
        path = "~/dev/one"
        "#,
    );
    assert_eq!(names(&catalog().unwrap()), ["one"]);
    assert_eq!(dev_hosts(), ["miller"]);

    write(
        r#"
        hosts = ["miller", "drummer"]
        [pools]
        personal = ["omarchy"]
        [[projects]]
        profile = "personal"
        path = "~/dev/one"
        [[projects]]
        profile = "personal"
        path = "~/dev/two"
        "#,
    );
    let c = catalog().unwrap();
    assert_eq!(names(&c), ["one", "two"]);
    assert_eq!(dev_hosts(), ["miller", "drummer"]);
    assert_eq!(c.get(1).map(pool), Some(vec!["omarchy".to_string()]));
}
