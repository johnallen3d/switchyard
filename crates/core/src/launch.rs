//! `switchyard task launch`: open a work's tab on its host and record the task.
//! Runs on the config host (the Mac), which can reach every Rex host.

use crate::autoname::{item_title, name_work_with_warnings};
use crate::hosts::{AUTO, Project, catalog, choose_host};
use crate::images::carry_from;
use crate::links::{FIZZY_BOARD_SH, Tracker, parse_ref, refs_in_text, tracker_or_fizzy};
use crate::naming::{
    HARNESSES, branch_and_slug, models, name_problem, next_default_harness, split_harness,
};
use crate::panes;
use crate::prompts::{PROMPT_DIR, discard_prompt, fetch_prompt, parse_prompt_ref};
use crate::rex::{host_bash, host_home, local_label, log, now, rex, rex_json, sh_quote};
use crate::sessions::new_session_id;
use crate::tasks::{load_tasks, lock_placement, record_task};

/// Resolve an existing folder on its own host, including a subdirectory or
/// linked worktree, to the primary checkout. Never clone or move an arbitrary
/// host-local path to a catalog pool.
fn folder_project(host: &str, path: &str, projects: &[Project]) -> Result<Project, String> {
    if host == AUTO {
        return Err("a folder needs its own host, not auto".into());
    }
    let script = folder_script(path);
    let out = host_bash(host, &script).ok_or_else(|| format!("{host} can't be reached"))?;
    if !out.status.success() {
        return Err(format!(
            "{path} is not an accessible Git working folder on {host}"
        ));
    }
    let repo = String::from_utf8(out.stdout).map_err(|e| format!("Git folder path: {e}"))?;
    if !repo.starts_with('/') {
        return Err(format!(
            "Git returned no repository path for {path} on {host}"
        ));
    }
    let display = crate::folders::home_relative(&repo);
    // A catalog repository selected through one of its subfolders keeps its
    // configured profile. Otherwise use the host's normal login environment,
    // just like personal catalog work (no profile or credential switching).
    let configured = projects
        .iter()
        .find(|p| crate::folders::home_relative(p.path.trim_end_matches('/')) == display);
    Ok(Project {
        profile: configured.map_or_else(|| "personal".into(), |p| p.profile.clone()),
        name: repo.rsplit('/').next().unwrap_or(&repo).to_string(),
        path: repo,
        clone_url: String::new(),
        hosts: vec![host.to_string()],
        tracker: configured.map(|p| p.tracker.clone()).unwrap_or_default(),
        worktree: true,
    })
}

fn folder_script(path: &str) -> String {
    let path = match path.strip_prefix("~/") {
        Some(rest) => format!("\"$HOME\"/{}", sh_quote(rest)),
        None if path == "~" => "\"$HOME\"".to_string(),
        None => sh_quote(path),
    };
    format!(
        "cd -- {path} || exit 1\n\
         [ \"$(git rev-parse --is-inside-work-tree)\" = true ] || exit 1\n\
         IFS= read -r -d '' first < <(git worktree list --porcelain -z) || exit 1\n\
         case \"$first\" in 'worktree '*) printf '%s' \"${{first#worktree }}\";; *) exit 1;; esac"
    )
}

/// The slash command a new top-level agent starts a work item with; the item
/// follows it. Pi invokes skills with a `skill:` prefix; Claude and
/// Antigravity take the bare name.
#[must_use]
pub fn work_item_command(harness: &str) -> &'static str {
    if split_harness(harness).0 == "pi" {
        "/skill:shepherd"
    } else {
        "/shepherd"
    }
}

/// The prompt that starts work on `item` ahead of the typed `prompt`.
///
/// Top-level launches (`has_parent == false`) hand the item to
/// `work_item_command(harness)` (`/shepherd`, or `/skill:shepherd` for Pi).
/// Child launches (`has_parent == true`, such as a shepherd spawning an
/// implementer via MCP `spawn_task`) keep a plain lead so children don't
/// recursively shepherd.
///
/// The item is given as its URL when the tracker can place it, after its
/// `title` when that is known: the agent's own session title is made from this
/// first message, and a bare URL makes it "Fizzy card 1052". A prompt that
/// starts with a slash command keeps it first and uses the plain lead so it
/// does not compete with `/shepherd`, since Pi and Antigravity run a command
/// only at the start of a message.
#[must_use]
pub fn work_item_prompt(
    harness: &str,
    has_parent: bool,
    item: &str,
    title: Option<&str>,
    tracker: &Tracker,
    prompt: &str,
) -> String {
    let url = parse_ref(item, tracker)
        .and_then(|l| l["url"].as_str().map(String::from))
        .unwrap_or_default();
    let item = if url.is_empty() { item } else { &url };
    let target = match title {
        Some(title) => format!("\"{title}\": {item}"),
        None => item.to_string(),
    };
    let plain = format!("Let's work on {target}");
    match prompt {
        p if p.starts_with('/') => format!("{p}\n\n{plain}"),
        "" if has_parent => plain,
        "" => format!("{} {target}", work_item_command(harness)),
        p if has_parent => format!("{plain}\n\n{p}"),
        p => format!("{} {target}\n\n{p}", work_item_command(harness)),
    }
}

/// The `spawn` links a new task records: its work item alone when it has
/// one, since the prompt may mention other refs only as examples or
/// context; otherwise the refs the prompt names.
fn spawn_links(work_item: Option<&str>, prompt: &str, tracker: &Tracker) -> Vec<serde_json::Value> {
    let links = match work_item {
        Some(item) => parse_ref(item, tracker).into_iter().collect(),
        None => refs_in_text(prompt, tracker),
    };
    links
        .into_iter()
        .map(|mut l| {
            l["source"] = "spawn".into();
            l
        })
        .collect()
}

/// A work item as typed: one ref or key, without spaces.
fn work_item_problem(item: &str) -> Option<&'static str> {
    item.chars()
        .any(|c| c.is_whitespace() || c.is_control())
        .then_some("a work item is one ref, without spaces")
}

/// Open the work's tab on `host` and record it, with its work item, or
/// without one the work items its prompt names, as `spawn` links (see
/// `spawn_links`). An optional work item leads the prompt
/// (see `work_item_prompt`). A path outside the catalog must be an
/// existing Git folder on that explicit host. With `resume`, the tab
/// resumes that agent session with its recorded profile instead of starting
/// a new one, and `host` is used as is (never `auto`: the session lives there).
/// An empty `name` is named here (see `autoname`), from the work item or the
/// prompt; with neither, the launch fails. `harness` is `HARNESS` or
/// `HARNESS:MODEL`, MODEL one of `naming::models`, or empty or `auto` for
/// the profile default (see `naming::next_default_harness`). A failure after the
/// prompt was read says where its file is kept.
///
/// # Errors
///
/// Fails when the project, host, or worktree can't be prepared, the task
/// can't be named, or Rex can't open the tab.
pub fn launch(
    host: &str,
    path: &str,
    name: &str,
    harness: &str,
    prompt_ref: Option<&str>,
    work_item: Option<&str>,
    resume: Option<(&str, &str)>,
) -> Result<(String, String, String), String> {
    if crate::server::remote_url().is_some() && resume.is_none() {
        let local = local_label();
        let local_ref = prompt_ref.filter(|r| parse_prompt_ref(r).is_ok_and(|(h, _)| h == local));
        let typed = local_ref.map(fetch_prompt).transpose()?;
        let req = crate::server::LaunchRequest {
            host,
            path,
            name,
            harness,
            prompt: typed.as_deref(),
            prompt_ref: if local_ref.is_some() {
                None
            } else {
                prompt_ref
            },
            from_host: Some(local.as_str()),
            work_item,
        };
        return match crate::server::remote_launch(&req) {
            Ok(tab) => {
                if let Some(r) = local_ref {
                    discard_prompt(r);
                }
                Ok(tab)
            }
            Err(e) => match local_ref {
                Some(r) if typed.as_deref().is_some_and(|t| !t.trim().is_empty()) => {
                    Err(format!("{e}\n{}", kept_prompt(r)))
                }
                _ => Err(e),
            },
        };
    }
    launch_from(
        host, path, name, harness, prompt_ref, None, work_item, resume,
    )
}

/// `launch` with an optional caller host (`from_host`) used as a fallback
/// source for pasted local image paths when the prompt file itself lives on
/// another host (e.g. a remote float invoked from the Mac).
///
/// # Errors
///
/// Fails as `launch` does.
#[allow(clippy::too_many_arguments)]
pub fn launch_from(
    host: &str,
    path: &str,
    name: &str,
    harness: &str,
    prompt_ref: Option<&str>,
    from_host: Option<&str>,
    work_item: Option<&str>,
    resume: Option<(&str, &str)>,
) -> Result<(String, String, String), String> {
    // Fetch the prompt first: without it the agent would start on nothing.
    let typed = prompt_ref.map(fetch_prompt).transpose()?;
    launch_with(
        host,
        path,
        name,
        harness,
        Prompt::Ref(typed.as_deref().unwrap_or_default(), prompt_ref, from_host),
        work_item,
        resume,
        Placement::default(),
    )
    .map_err(|e| match prompt_ref {
        Some(r) if typed.as_deref().is_some_and(|t| !t.trim().is_empty()) => {
            format!("{e}\n{}", kept_prompt(r))
        }
        _ => e,
    })
}

/// Where a failed launch left the prompt file `prompt_ref` names, so the
/// text typed into a picker that has since closed isn't lost.
fn kept_prompt(prompt_ref: &str) -> String {
    let (label, id) = parse_prompt_ref(prompt_ref).unwrap_or((prompt_ref, ""));
    format!(
        "Your prompt is kept for a day on {label} at \
         ~/.local/state/{PROMPT_DIR}/{id}"
    )
}

/// Where a launched agent goes besides its project's session. By default
/// it has no parent.
#[derive(Clone, Copy, Debug, Default)]
pub struct Placement<'a> {
    /// Who spawned the task, if known: either another agent in a Rex tab
    /// or a non-Rex caller reachable at an HTTP callback URL.
    pub parent: Option<Parent<'a>>,
    /// Prompt the spawned task to send a 70% pre-verification checkpoint via
    /// `message_parent` before slow build/test loops.
    pub checkpoint: bool,
}

/// Who spawned a task, and whether to tell them when it settles.
#[derive(Clone, Copy, Debug)]
pub enum Parent<'a> {
    /// Another agent in a Rex tab: the registry keeps `parent_window`,
    /// `parent_host`, and `parent_session`, and the tab picker nests the
    /// task under that tab.
    Rex {
        /// The Rex label of its host.
        host: &'a str,
        session: &'a str,
        window: &'a str,
        /// Tell it when the task settles (see switchyard-server's `notices`);
        /// kept as `notify_parent: false` when off.
        notify: bool,
    },
    /// A non-Rex caller reachable at an HTTP callback URL: the registry
    /// keeps `parent_url` and optional `parent_label`, leaving
    /// `parent_window` unset so the task stays top-level in the Inbox.
    Callback {
        url: &'a str,
        label: Option<&'a str>,
        /// Post to `url` when the task settles (see switchyard-server's
        /// `notices`); kept as `notify_parent: false` when off.
        notify: bool,
    },
}

/// `launch` with the prompt's text itself rather than a prompt file, for
/// callers that have it in hand (switchyard-server's MCP tools), placed as
/// `placement` says.
///
/// # Errors
///
/// Fails as `launch` does.
pub fn launch_text(
    host: &str,
    path: &str,
    name: &str,
    harness: &str,
    prompt: &str,
    work_item: Option<&str>,
    placement: Placement,
) -> Result<(String, String, String), String> {
    if crate::server::remote_url().is_some() {
        let local = local_label();
        return crate::server::remote_launch(&crate::server::LaunchRequest {
            host,
            path,
            name,
            harness,
            prompt: Some(prompt),
            prompt_ref: None,
            from_host: Some(&local),
            work_item,
        });
    }
    launch_text_from(
        host, path, name, harness, prompt, None, work_item, placement,
    )
}

/// `launch_text` with an optional source host (`from_host`) for pasted upload
/// files, used by the remote control-plane RPC endpoint.
///
/// # Errors
///
/// Fails as `launch` does.
#[allow(clippy::too_many_arguments)]
pub fn launch_text_from(
    host: &str,
    path: &str,
    name: &str,
    harness: &str,
    prompt: &str,
    from_host: Option<&str>,
    work_item: Option<&str>,
    placement: Placement,
) -> Result<(String, String, String), String> {
    launch_with(
        host,
        path,
        name,
        harness,
        Prompt::Text(prompt, from_host),
        work_item,
        None,
        placement,
    )
}

/// Relaunch the agent session `resume` (`AGENT_SESSION`, `PROFILE`) of the
/// registry record `task` with no prompt, keeping its parent and checkpoint
/// placement so a resumed child stays a child (muted bell, checkpoint note).
///
/// # Errors
///
/// Fails as `launch` does.
pub fn relaunch(
    host: &str,
    path: &str,
    name: &str,
    harness: &str,
    resume: (&str, &str),
    task: &serde_json::Value,
) -> Result<(String, String, String), String> {
    launch_with(
        host,
        path,
        name,
        harness,
        Prompt::Ref("", None, None),
        None,
        Some(resume),
        recorded_placement(task),
    )
}

/// The `Placement` a registry record was launched with.
fn recorded_placement(task: &serde_json::Value) -> Placement<'_> {
    let field = |k: &str| task[k].as_str().filter(|v| !v.is_empty());
    let notify = task["notify_parent"].as_bool() != Some(false);
    let parent = match (field("parent_window"), field("parent_url")) {
        (Some(window), _) => Some(Parent::Rex {
            host: field("parent_host").unwrap_or_default(),
            session: field("parent_session").unwrap_or_default(),
            window,
            notify,
        }),
        (None, Some(url)) => Some(Parent::Callback {
            url,
            label: field("parent_label"),
            notify,
        }),
        (None, None) => None,
    };
    Placement {
        parent,
        checkpoint: task["checkpoint_hook"].as_bool() == Some(true),
    }
}

/// Where a launch's prompt comes from.
#[derive(Clone, Copy)]
enum Prompt<'a> {
    /// A prompt file's text (see `prompts`), its reference, and an optional
    /// caller host for pasted files on the client machine; the prompt file is
    /// removed once the tab holds it.
    Ref(&'a str, Option<&'a str>, Option<&'a str>),
    Text(&'a str, Option<&'a str>),
}

#[allow(clippy::too_many_arguments)]
fn launch_with(
    host: &str,
    path: &str,
    name: &str,
    harness: &str,
    prompt: Prompt,
    work_item: Option<&str>,
    resume: Option<(&str, &str)>,
    placement: Placement,
) -> Result<(String, String, String), String> {
    let project = launch_project(host, path, resume)?;
    let work_item = check_request(name, harness, work_item, resume.is_some())?;
    let (typed, prompt_ref, sources) = match prompt {
        Prompt::Ref(text, r, caller) => {
            let mut hosts = Vec::new();
            if let Some((label, _)) = r.and_then(|r| parse_prompt_ref(r).ok()) {
                hosts.push(label.to_string());
            }
            hosts.push(caller.map_or_else(local_label, String::from));
            (text.to_string(), r, hosts)
        }
        Prompt::Text(text, from) => (
            text.to_string(),
            None,
            vec![from.map_or_else(local_label, String::from)],
        ),
    };
    if name.is_empty() && typed.trim().is_empty() && work_item.is_none() {
        return Err("name the work, or give it a prompt or work item to name it from".into());
    }
    // No harness, or `auto`, means the project's profile default, taking its
    // round-robin turn once the request is known to be good; an explicit
    // harness leaves the turn alone.
    let default;
    let spec = if wants_default(harness, resume.is_some()) {
        default = next_default_harness(&project.profile);
        default.as_str()
    } else {
        harness
    };
    if resume.is_none() {
        harnesses_off().check(&project.profile, spec)?;
    }
    // `task run` takes the whole spec; the registry keeps its parts.
    let (harness, model) = split_harness(spec);
    let host = launch_host(host, &project, name)?;
    let host = host.as_str();
    // Images pasted into the prompt are files on the prompt's host (or the
    // caller's host when the float ran remotely); give the agent copies on its
    // own.
    let source_refs: Vec<&str> = sources.iter().map(String::as_str).collect();
    let typed = carry_from(&source_refs, host, &typed)?;

    let cwd = launch_cwd(host, &project)?;
    let existing = project_session(host, &project)?;
    // The agent's own session ID, chosen here so the registry knows it from
    // the start; an archive later records the newest one (after /clear).
    // Antigravity picks its own; the registry learns it when the task ends.
    let agent_session = match resume {
        Some((id, _)) => id.to_string(),
        None if harness == "agy" => String::new(),
        None => new_session_id(),
    };
    let mode = if resume.is_some() { "resume" } else { "new" };
    let tracker = resolve_tracker(host, &cwd, &project, &typed, work_item);
    let (prompt, name) = prompt_and_name(
        name,
        &project,
        harness,
        placement.parent.is_some(),
        work_item,
        &tracker,
        &typed,
    )?;
    let name = name.as_str();
    let (branch, slug) = if project.worktree {
        branch_and_slug(name)
    } else {
        (String::new(), branch_and_slug(name).1)
    };
    let run = task_run_args(
        &project,
        name,
        spec,
        &agent_session,
        mode,
        &prompt,
        placement.checkpoint,
    );
    // Locked until the task is recorded, for the next sibling to find its pane.
    let (session, place, _lock) = open_place(
        host,
        existing,
        &project.name,
        &slug,
        &cwd,
        &run,
        placement.parent,
    )?;
    // The tab holds the prompt now.
    if let Some(r) = prompt_ref {
        discard_prompt(r);
    }
    let links = spawn_links(work_item, &prompt, &tracker);
    let task = task_record(
        &project,
        host,
        &session,
        &place,
        &cwd,
        name,
        &branch,
        &slug,
        harness,
        model,
        &agent_session,
        &links,
        placement,
    );
    save_launched(task, resume.is_some());
    Ok((host.to_string(), session, place))
}

/// Record a just launched `task`.
fn save_launched(task: serde_json::Value, resumed: bool) {
    let label = crate::actions::label_of(&task);
    // Its agent is already running: a registry failure only costs the inbox
    // entry.
    if let Err(e) = record_task(task) {
        log(&format!("could not record {label}: {e}"));
    }
    // List the new task now rather than at the server's next registry poll;
    // a resume does it once it has updated the registry (see `actions`).
    if !resumed {
        crate::server::refresh();
    }
}

fn task_run_args<'a>(
    project: &'a Project,
    name: &'a str,
    spec: &'a str,
    agent_session: &'a str,
    mode: &'a str,
    prompt: &'a str,
    checkpoint: bool,
) -> Vec<&'a str> {
    let mut run = vec!["switchyard", "task", "run"];
    if !project.worktree {
        run.push("--in-place");
    }
    if checkpoint {
        run.push("--checkpoint");
    }
    run.extend([
        project.profile.as_str(),
        project.path.as_str(),
        name,
        spec,
        project.clone_url.as_str(),
        agent_session,
        mode,
    ]);
    if !prompt.is_empty() {
        run.push(prompt);
    }
    run
}

#[allow(clippy::too_many_arguments)]
fn task_record(
    project: &Project,
    host: &str,
    session: &str,
    window_id: &str,
    cwd: &str,
    name: &str,
    branch: &str,
    slug: &str,
    harness: &str,
    model: Option<&str>,
    agent_session: &str,
    links: &[serde_json::Value],
    placement: Placement,
) -> serde_json::Value {
    let worktree = if project.worktree {
        format!("{cwd}/.worktrees/{slug}")
    } else {
        cwd.to_string()
    };
    let mut task = serde_json::json!({
        "host": host,
        "session_id": session,
        "window_id": window_id,
        "project": project.name,
        "profile": project.profile,
        "repo": cwd,
        "name": name,
        "branch": branch,
        // Where `task run` puts a new worktree (or `cwd` for `worktree = false`
        // in-place projects); `task list` corrects worktree tasks if the branch
        // already had one elsewhere.
        "worktree": worktree,
        "harness": harness,
        "model": model,
        "agent_session": agent_session,
        // Work items (issues, cards, PRs); see `links`.
        "links": links,
        "created_at": now(),
        "ended_at": null,
        "ended_reason": null,
    });
    if !project.worktree {
        task["in_place"] = true.into();
    }
    if placement.checkpoint {
        task["checkpoint_hook"] = true.into();
    }
    match placement.parent {
        Some(Parent::Rex {
            host,
            session,
            window,
            notify,
        }) if !window.is_empty() => {
            task["parent_window"] = window.into();
            task["parent_host"] = host.into();
            task["parent_session"] = session.into();
            if !notify {
                task["notify_parent"] = false.into();
            }
        }
        Some(Parent::Callback { url, label, notify }) if !url.is_empty() => {
            task["parent_url"] = url.into();
            if let Some(label) = label.filter(|s| !s.is_empty()) {
                task["parent_label"] = label.into();
            }
            if !notify {
                task["notify_parent"] = false.into();
            }
        }
        _ => {}
    }
    task
}

/// The catalog project at `path`, or a project for the Git folder there on
/// `host`; a resume runs under its recorded profile.
fn launch_project(host: &str, path: &str, resume: Option<(&str, &str)>) -> Result<Project, String> {
    let projects = catalog()?;
    let mut project = match projects.iter().find(|p| p.path == path) {
        Some(project) => project.clone(),
        None => folder_project(host, path, &projects)?,
    };
    if let Some((_, profile)) = resume.filter(|(_, profile)| !profile.is_empty()) {
        project.profile = profile.to_string();
    }
    Ok(project)
}

/// Check a launch's name, harness (`HARNESS[:MODEL]`, see `split_harness`)
/// and work item before anything starts, and return the work item trimmed
/// (None when blank). An empty or `auto` harness, the profile default, is
/// left to the launch, except on a resume. A resume keeps whatever model the
/// task recorded, even one since dropped from the list, and may be on
/// Antigravity, which new work can't start on.
fn check_request<'a>(
    name: &str,
    harness: &str,
    work_item: Option<&'a str>,
    resume: bool,
) -> Result<Option<&'a str>, String> {
    // An empty name is named later, once the prompt and tracker are known.
    if (!name.is_empty() || resume)
        && let Some(problem) = name_problem(name)
    {
        return Err(format!("{name}: {problem}"));
    }
    if !wants_default(harness, resume) {
        let (harness, model) = split_harness(harness);
        let known = HARNESSES.contains(&harness) || (resume && harness == "agy");
        if !known {
            return Err(format!("unknown harness {harness}"));
        }
        if let Some(model) = model.filter(|m| !resume && !models(harness).contains(m)) {
            return Err(format!("unknown {harness} model {model}"));
        }
    }
    let work_item = work_item.map(str::trim).filter(|i| !i.is_empty());
    if let Some(problem) = work_item.and_then(work_item_problem) {
        return Err(format!("{}: {problem}", work_item.unwrap_or_default()));
    }
    Ok(work_item)
}

/// The config's `[harnesses_off]`, read fresh so a long-running server sees
/// edits; nothing is off when it can't be read.
pub(crate) fn harnesses_off() -> crate::config::HarnessesOff {
    crate::config::read()
        .map(|c| c.harnesses_off)
        .unwrap_or_default()
}

/// Whether a launch's harness asks for the profile default: empty or `auto`,
/// never on a resume (which keeps the harness it recorded).
fn wants_default(harness: &str, resume: bool) -> bool {
    !resume && (harness.is_empty() || harness == "auto")
}

/// The project's tracker, falling back to the checkout's `.fizzy.yaml` board
/// when the catalog sets none and the launch carries a prompt or work item.
fn resolve_tracker(
    host: &str,
    cwd: &str,
    project: &Project,
    typed: &str,
    work_item: Option<&str>,
) -> Tracker {
    let board = if project.worktree
        && project.tracker.trim().is_empty()
        && (!typed.trim().is_empty() || work_item.is_some())
    {
        checkout_board(host, cwd)
    } else {
        String::new()
    };
    Tracker::new(
        &tracker_or_fizzy(&project.tracker, &board),
        &project.clone_url,
    )
}

/// The agent's first prompt and the task's name: `name`, or one made from
/// the work item's title or the typed prompt. The title, looked up once,
/// leads the prompt too (see `work_item_prompt`).
fn prompt_and_name(
    name: &str,
    project: &Project,
    harness: &str,
    has_parent: bool,
    work_item: Option<&str>,
    tracker: &Tracker,
    typed: &str,
) -> Result<(String, String), String> {
    let title = work_item.and_then(|item| item_title(&project.profile, item, tracker));
    let prompt = match work_item {
        Some(item) => work_item_prompt(
            harness,
            has_parent,
            item,
            title.as_deref(),
            tracker,
            typed.trim(),
        ),
        None => typed.to_string(),
    };
    let name = task_name(
        name,
        project,
        work_item.is_some(),
        title.as_deref(),
        typed.trim(),
    )?;
    Ok((prompt, name))
}

/// `name`, or when it is empty a name made from the work item's title or
/// the prompt (see `autoname`), logged.
fn task_name(
    name: &str,
    project: &Project,
    has_item: bool,
    title: Option<&str>,
    typed: &str,
) -> Result<String, String> {
    if !name.is_empty() {
        return Ok(name.to_string());
    }
    let (named, warnings) = name_work_with_warnings(title, typed);
    for warning in warnings {
        crate::server::alert(&warning);
    }
    let named = named.ok_or(
        "couldn't name the work: neither its work item's title nor its prompt says enough \
         to name it from; name it yourself",
    )?;
    log(&format!(
        "named {}/{named} from its {}",
        project.name,
        if has_item {
            "work item or prompt"
        } else {
            "prompt"
        }
    ));
    Ok(named)
}

/// The host to launch on: `host` itself, or for `auto` the least busy one
/// in the project's pool, with the choice logged.
fn launch_host(host: &str, project: &Project, name: &str) -> Result<String, String> {
    if host != AUTO {
        return Ok(host.to_string());
    }
    let (chosen, why) = choose_host(project)?;
    log(&format!(
        "auto chose {chosen} for {}/{}: {why}",
        project.name,
        if name.is_empty() { "(unnamed)" } else { name }
    ));
    Ok(chosen)
}

/// The project's absolute path on `host`.
///
/// Start the session and tab in the project so their processes, and splits
/// taken from them, sit there rather than in ~. Rex doesn't expand ~ in
/// --cwd and quietly falls back to home for a missing directory (a project
/// not cloned yet), so give it the host's absolute path. The remote dev
/// hosts are Linux, so home is /home/ACCOUNT for the account its Rex server
/// runs as.
fn launch_cwd(host: &str, project: &Project) -> Result<String, String> {
    let remote_home = host_home(host)?;
    Ok(match project.path.strip_prefix("~/") {
        Some(rest) if !remote_home.is_empty() => format!("{remote_home}/{rest}"),
        _ => project.path.clone(),
    })
}

/// The ID of the project's session on `host`, if it has one: one session
/// per project, shared with the project picker's sessions.
fn project_session(host: &str, project: &Project) -> Result<Option<String>, String> {
    let sessions = rex_json(host, &["ls", "--json"])?;
    Ok(sessions["sessions"].as_array().and_then(|list| {
        list.iter()
            .find(|s| s["label"].as_str() == Some(project.name.as_str()))
            .and_then(|s| s["session_id"].as_str())
            .map(String::from)
    }))
}

/// The Fizzy board the checkout at `cwd` on `host` names in its
/// `.fizzy.yaml`, or empty.
fn checkout_board(host: &str, cwd: &str) -> String {
    let script = format!("{FIZZY_BOARD_SH}fizzy_board {}\n", sh_quote(cwd));
    host_bash(host, &script)
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// Mute `window`'s tab in every Rex app connected to `host`. Rex apps play
/// a sound and post a notification when a tab's program reports blocked or
/// done (Claude reports through OSC 7501); only top-level tasks should.
fn mute_tab(host: &str, window: &str) {
    let clients = match rex_json(host, &["client", "ls", "--json"]) {
        Ok(list) => list,
        Err(e) => return log(&format!("could not mute {window}: {e}")),
    };
    let window_arg = format!("window_id={window}");
    for id in app_clients(&clients) {
        let args = ["-C", id, "do", "client.tab.mute", "muted=true", &window_arg];
        if let Err(e) = rex(host, &args) {
            log(&format!("could not mute {window} in {id}: {e}"));
        }
    }
}

/// The connected Rex apps in `rex client ls --json` output.
fn app_clients(list: &serde_json::Value) -> Vec<&str> {
    list["clients"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["info"]["kind"] == "app" && c["connection_state"] == "connected")
        .filter_map(|c| c["client_id"].as_str())
        .collect()
}

/// Start a task's agent (as `open_tab` does) and return its session and place
/// (see `panes`). A top-level task gets its own tab. One an agent spawned gets
/// a pane in the muted tab it shares with its relatives in the project's
/// session, or opens that tab when there is none with room, or Rex refuses
/// the split. `panes::slots` says where. A pane comes with the placement lock.
fn open_place(
    host: &str,
    existing: Option<String>,
    project_name: &str,
    slug: &str,
    cwd: &str,
    run: &[&str],
    parent: Option<Parent>,
) -> Result<(String, String, Option<std::fs::File>), String> {
    let spawner = match parent {
        Some(Parent::Rex { window, .. }) if !window.is_empty() => Some(window),
        _ => None,
    };
    let lock = spawner.map(|_| lock_placement()).transpose()?;
    if let (Some(spawner), Some(session)) = (spawner, &existing) {
        let label = format!("{project_name}/{slug}");
        let slots = rex_json(host, &["window", "ls", "-s", session, "--json"])
            .and_then(|list| Ok(panes::slots(&load_tasks()?, spawner, &list)))
            .unwrap_or_else(|e| {
                log(&format!("{label}: can't look for its siblings' tab: {e}"));
                Vec::new()
            });
        for slot in slots {
            match panes::split(host, session, &slot, &label, cwd, run) {
                Ok(block) => return Ok((session.clone(), block, lock)),
                // It may have opened: another would be a second agent.
                Err(e) if e.contains("timed out") || e.contains("deadline") => return Err(e),
                Err(e) => log(&format!("{label}: no pane beside its siblings: {e}")),
            }
        }
    }
    let (session, window, block) = open_tab(host, existing, project_name, slug, cwd, run)?;
    if parent.is_some() {
        mute_tab(host, &window);
    }
    let place = block.filter(|_| spawner.is_some()).unwrap_or(window);
    Ok((session, place, lock))
}

/// Open tab `slug` running `run` in `cwd` on `host`, in the project's
/// session `existing` or a new session `project_name`, and return the
/// session and window IDs, and the ID of the tab's pane if Rex says. A new
/// session gets the work as its first tab, not beside a default shell tab.
fn open_tab(
    host: &str,
    existing: Option<String>,
    project_name: &str,
    slug: &str,
    cwd: &str,
    run: &[&str],
) -> Result<(String, String, Option<String>), String> {
    let block = |made: &serde_json::Value| made["block_ids"][0].as_str().map(String::from);
    if let Some(session) = existing {
        // Leave the host's active window alone: the picker decides what
        // John sees next (see lua/switchyard/new.lua).
        let mut args = vec![
            "window",
            "new",
            "--focus=false",
            "-s",
            &session,
            slug,
            "-c",
            cwd,
            "--json",
            "--",
        ];
        args.extend(run);
        let window = rex_json(host, &args)?;
        let window_id = window["window_id"]
            .as_str()
            .ok_or("rex window new returned no window_id")?;
        return Ok((session, window_id.to_string(), block(&window)));
    }
    let mut args = vec![
        "new",
        project_name,
        "--window",
        slug,
        "-c",
        cwd,
        "--json",
        "--",
    ];
    args.extend(run);
    let created = rex_json(host, &args)?;
    let session = created["session_id"]
        .as_str()
        .ok_or("rex new returned no session_id")?;
    let window = &created["initial_windows"][0];
    let window_id = window["window_id"]
        .as_str()
        .ok_or("rex new returned no initial window")?;
    Ok((session.to_string(), window_id.to_string(), block(window)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            // macOS clocks tick in microseconds, so parallel tests can read the
            // same time; the counter keeps their directories distinct.
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "switchyard-folder-{}-{unique}-{seq}-it's a repo",
                std::process::id()
            ));
            std::fs::create_dir_all(path.join("nested folder")).unwrap();
            assert!(
                Command::new("git")
                    .args(["init", "--quiet"])
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success()
            );
            Self(path.canonicalize().unwrap())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn folder_and_subdirectory_resolve_to_primary_checkout() {
        let repo = Fixture::new();
        let host = crate::rex::local_label();
        for path in [&repo.0, &repo.0.join("nested folder")] {
            let project = folder_project(&host, path.to_str().unwrap(), &[]).unwrap();
            assert_eq!(project.path, repo.0.to_str().unwrap());
            assert_eq!(project.profile, "personal");
            assert_eq!(project.clone_url, "");
            assert_eq!(project.hosts, std::slice::from_ref(&host));
        }
    }

    #[test]
    fn catalog_subdirectory_preserves_work_profile() {
        let repo = Fixture::new();
        let configured = Project {
            profile: "work".into(),
            path: repo.0.to_str().unwrap().into(),
            clone_url: "not used".into(),
            name: "configured".into(),
            hosts: vec![],
            tracker: String::new(),
            worktree: true,
        };
        let project = folder_project(
            &crate::rex::local_label(),
            repo.0.join("nested folder").to_str().unwrap(),
            &[configured],
        )
        .unwrap();
        assert_eq!(project.profile, "work");
    }

    #[test]
    fn spawn_links_only_the_work_item_when_there_is_one() {
        let fizzy = Tracker::new("fizzy:6284043/b", "https://github.com/o/r");
        let prompt = "Let's work on https://app.fizzy.do/6284043/cards/1201\n\n\
                      e.g. amfaro/calc#4540 or #4528";
        let refs = |links: Vec<serde_json::Value>| -> Vec<String> {
            links
                .iter()
                .map(|l| format!("{}:{}", l["ref"].as_str().unwrap(), l["source"]))
                .collect()
        };
        assert_eq!(
            refs(spawn_links(Some("#1201"), prompt, &fizzy)),
            ["1201:\"spawn\""]
        );
        assert_eq!(refs(spawn_links(Some("ENG-12"), prompt, &fizzy)), [""; 0]);
        assert_eq!(
            refs(spawn_links(None, prompt, &fizzy)),
            [
                "1201:\"spawn\"",
                "amfaro/calc#4540:\"spawn\"",
                "4528:\"spawn\""
            ]
        );
    }

    #[test]
    fn work_item_leads_the_prompt() {
        let fizzy = Tracker::new("fizzy:6284043/board", "");
        let github = Tracker::new("", "https://github.com/o/r");
        assert_eq!(work_item_command("claude"), "/shepherd");
        assert_eq!(work_item_command("agy"), "/shepherd");
        assert_eq!(work_item_command("pi"), "/skill:shepherd");
        assert_eq!(work_item_command("pi:sonnet"), "/skill:shepherd");

        // Top-level launches hand the item to /shepherd (or /skill:shepherd on Pi).
        assert_eq!(
            work_item_prompt("claude", false, "ENG-12", None, &fizzy, ""),
            "/shepherd ENG-12",
        );
        assert_eq!(
            work_item_prompt("claude", false, "#7", None, &github, "keep it small"),
            "/shepherd https://github.com/o/r/issues/7\n\nkeep it small",
        );
        let personal = work_item_prompt("agy", false, "#1045", None, &fizzy, "");
        assert_eq!(
            personal,
            "/shepherd https://app.fizzy.do/6284043/cards/1045"
        );
        // The prompt's links pick the item up as a spawn link.
        assert_eq!(refs_in_text(&personal, &fizzy)[0]["ref"], "1045");
        // Its title leads, so the agent's session title says what the work is.
        let titled = work_item_prompt("claude", false, "#1052", Some("Spawn defaults"), &fizzy, "");
        assert_eq!(
            titled,
            "/shepherd \"Spawn defaults\": https://app.fizzy.do/6284043/cards/1052"
        );
        assert_eq!(refs_in_text(&titled, &fizzy)[0]["ref"], "1052");
        assert_eq!(
            work_item_prompt("pi", false, "#1052", Some("Spawn defaults"), &fizzy, "go",),
            "/skill:shepherd \"Spawn defaults\": https://app.fizzy.do/6284043/cards/1052\n\ngo"
        );

        // An explicit slash command stays first and skips /shepherd.
        assert_eq!(
            work_item_prompt(
                "claude",
                false,
                "ENG-12",
                None,
                &Tracker::default(),
                "/issue-plan fast"
            ),
            "/issue-plan fast\n\nLet's work on ENG-12"
        );

        // Child tasks with a parent keep the plain lead to avoid recursive shepherding.
        assert_eq!(
            work_item_prompt(
                "claude",
                true,
                "#1052",
                Some("Spawn defaults"),
                &fizzy,
                "implement it",
            ),
            "Let's work on \"Spawn defaults\": https://app.fizzy.do/6284043/cards/1052\n\nimplement it"
        );
        assert_eq!(
            work_item_prompt("pi", true, "#1045", None, &fizzy, ""),
            "Let's work on https://app.fizzy.do/6284043/cards/1045"
        );

        assert!(work_item_problem("ENG-12").is_none());
        assert!(work_item_problem("two refs").is_some());
    }

    #[test]
    fn requests_leave_only_an_empty_or_auto_harness_to_the_launch() {
        assert!(check_request("w", "", None, false).is_ok());
        assert!(check_request("w", "auto", None, false).is_ok());
        assert!(check_request("w", "auto", None, true).is_err());
        assert!(check_request("w", "auto:opus", None, false).is_err());
        assert!(check_request("w", "nope", None, false).is_err());
        assert!(check_request("w", "claude:opus", None, false).is_ok());
    }

    #[test]
    fn non_git_folder_and_auto_are_rejected() {
        let repo = Fixture::new();
        assert!(
            folder_project(AUTO, repo.0.to_str().unwrap(), &[])
                .err()
                .unwrap()
                .contains("own host")
        );
        let outside = repo.0.parent().unwrap().to_str().unwrap();
        assert!(
            folder_project(&crate::rex::local_label(), outside, &[])
                .err()
                .unwrap()
                .contains("Git working folder")
        );
    }

    #[test]
    fn linked_worktree_uses_first_checkout_not_nested_worktree() {
        // Git's first worktree record is the primary checkout. Simulate its
        // NUL-delimited output without creating or removing a live worktree.
        let script = format!(
            "git() {{ if [ \"$1\" = rev-parse ]; then printf true; else printf 'worktree /primary repo\\0HEAD abc\\0\\0worktree /linked\\0'; fi; }}\n{}",
            folder_script("/"),
        );
        let out = Command::new("bash").args(["-c", &script]).output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"/primary repo");
    }

    #[test]
    fn task_record_persists_rex_and_callback_parents() {
        let project = Project {
            profile: "personal".into(),
            path: "~/dev/p".into(),
            clone_url: String::new(),
            name: "p".into(),
            hosts: vec![],
            tracker: String::new(),
            worktree: true,
        };
        let mk = |placement| {
            task_record(
                &project,
                "omarchy",
                "s1",
                "w1",
                "/home/j/dev/p",
                "t",
                "feature/t",
                "t",
                "claude",
                None,
                "ag1",
                &[],
                placement,
            )
        };

        let rex = mk(Placement {
            parent: Some(Parent::Rex {
                host: "mac",
                session: "s0",
                window: "w0",
                notify: false,
            }),
            checkpoint: false,
        });
        assert_eq!(rex["parent_host"], "mac");
        assert_eq!(rex["parent_session"], "s0");
        assert_eq!(rex["parent_window"], "w0");
        assert_eq!(rex["notify_parent"], false);
        assert!(rex.get("parent_url").is_none());
        assert!(rex.get("checkpoint_hook").is_none());

        let cb = mk(Placement {
            parent: Some(Parent::Callback {
                url: "http://127.0.0.1:8080/cb",
                label: Some("Marvin #42"),
                notify: true,
            }),
            checkpoint: true,
        });
        assert_eq!(cb["parent_url"], "http://127.0.0.1:8080/cb");
        assert_eq!(cb["parent_label"], "Marvin #42");
        assert_eq!(cb["checkpoint_hook"], true);
        assert!(cb.get("parent_window").is_none());
        assert!(cb.get("parent_host").is_none());
        assert!(cb.get("parent_session").is_none());
        assert!(cb.get("notify_parent").is_none());

        let cb_quiet = mk(Placement {
            parent: Some(Parent::Callback {
                url: "http://127.0.0.1:8080/cb",
                label: None,
                notify: false,
            }),
            checkpoint: false,
        });
        assert_eq!(cb_quiet["parent_url"], "http://127.0.0.1:8080/cb");
        assert_eq!(cb_quiet["notify_parent"], false);
        assert!(cb_quiet.get("parent_label").is_none());
        assert!(cb_quiet.get("parent_window").is_none());
        assert!(cb_quiet.get("checkpoint_hook").is_none());

        // A relaunch recovers the placement the record was made with.
        for record in [&rex, &cb, &cb_quiet] {
            assert_eq!(&mk(recorded_placement(record)), record);
        }
        assert!(
            recorded_placement(&mk(Placement::default()))
                .parent
                .is_none()
        );
    }

    #[test]
    fn app_clients_are_connected_rex_apps() {
        let list = serde_json::json!({ "clients": [
            { "client_id": "mac", "info": { "kind": "app" }, "connection_state": "connected" },
            { "client_id": "cli", "info": { "kind": "cli" }, "connection_state": "connected" },
            { "client_id": "gone", "info": { "kind": "app" }, "connection_state": "disconnected" },
        ] });
        assert_eq!(app_clients(&list), ["mac"]);
    }

    #[test]
    fn in_place_project_records_cwd_without_branch_and_passes_flag() {
        let notes = Project {
            profile: "personal".into(),
            path: "~/notes".into(),
            clone_url: String::new(),
            name: "notes".into(),
            hosts: vec!["omarchy".into()],
            tracker: String::new(),
            worktree: false,
        };
        let args = task_run_args(&notes, "chat-1", "agy", "", "new", "hello", false);
        assert_eq!(
            args,
            [
                "switchyard",
                "task",
                "run",
                "--in-place",
                "personal",
                "~/notes",
                "chat-1",
                "agy",
                "",
                "",
                "new",
                "hello",
            ]
        );
        let cp_args = task_run_args(&notes, "chat-1", "agy", "", "new", "hello", true);
        assert_eq!(
            cp_args,
            [
                "switchyard",
                "task",
                "run",
                "--in-place",
                "--checkpoint",
                "personal",
                "~/notes",
                "chat-1",
                "agy",
                "",
                "",
                "new",
                "hello",
            ]
        );
        let rec = task_record(
            &notes,
            "omarchy",
            "s1",
            "w1",
            "/home/johna/notes",
            "chat-1",
            "",
            "chat-1",
            "agy",
            None,
            "",
            &[],
            Placement::default(),
        );
        assert_eq!(rec["in_place"], true);
        assert_eq!(rec["repo"], "/home/johna/notes");
        assert_eq!(rec["worktree"], "/home/johna/notes");
        assert_eq!(rec["branch"], "");
    }
}
