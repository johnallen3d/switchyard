//! Child tasks' panes. A task another agent spawned opens as a pane of a tab
//! it shares with its siblings (see `launch`), and its record's `window_id`
//! is then that pane's block ID (`block:...`) rather than a tab's
//! (`window:...`): the task's *place*, which is what every `window` argument
//! naming a task takes. Block IDs are unique across servers and stay with a
//! pane that is moved, so nothing records which tab a pane is in.

use std::collections::HashSet;
use std::fmt::Write as _;

use serde_json::Value;

use crate::rex::{rex, rex_json};
use crate::tasks::{TabStatus, parse_window_status};

/// The most siblings in one tab. Rex splits a pane however small it gets,
/// but an agent's prompts can't be read off a screen of a few lines.
const PER_TAB: usize = 4;

/// Whether a task's place is one pane rather than a whole tab.
#[must_use]
pub fn is_pane(place: &str) -> bool {
    place.starts_with("block:")
}

/// The open tasks' panes.
fn open_panes(tasks: &[Value]) -> HashSet<&str> {
    tasks
        .iter()
        .filter(|t| t["ended_at"].is_null())
        .filter_map(|t| t["window_id"].as_str())
        .filter(|p| is_pane(p))
        .collect()
}

/// The place of the agent in pane `block` of tab `window`: the pane when it
/// is a task's own, else the tab.
#[must_use]
pub fn place_of<'a>(tasks: &[Value], block: &'a str, window: &'a str) -> &'a str {
    let own = tasks.iter().any(|t| t["window_id"].as_str() == Some(block));
    if own { block } else { window }
}

/// One pane of a tab, with its most urgent agent status.
#[derive(Clone, Debug, PartialEq)]
pub struct Pane {
    pub session: String,
    pub window: String,
    pub block: String,
    /// In the tab's layout rather than floating over it.
    pub tiled: bool,
    pub status: TabStatus,
}

/// A `SESSION_ID<TAB>WINDOW_ID<TAB>LAYER<TAB>BLOCK_ID<TAB>STATE<TAB>UPDATED_AT<TAB>MSG`
/// line, as `host_rows.lua`'s and `tasks`' P rows carry them after the P.
#[must_use]
pub fn parse_pane(line: &str) -> Option<Pane> {
    let mut f = line.splitn(4, '\t');
    let (session, window, layer) = (f.next()?, f.next()?, f.next()?);
    let (block, status) = parse_window_status(f.next()?);
    Some(Pane {
        session: session.into(),
        window: window.into(),
        block,
        tiled: layer == "tiled",
        status,
    })
}

/// `host_rows.lua`'s rows `text` with a T row for each open task's pane, after
/// its tab's, so a picker shows the pane as it does a tab. A tab with nothing
/// else in it has no row of its own.
#[must_use]
pub fn split_rows(text: &str, panes: &[Pane], tasks: &[Value]) -> String {
    let open = open_panes(tasks);
    let mut out = String::new();
    for line in text.lines() {
        let window = line.strip_prefix("T\t").and_then(|t| t.split('\t').next());
        let (mine, others): (Vec<&Pane>, Vec<&Pane>) = panes
            .iter()
            .filter(|p| Some(p.window.as_str()) == window)
            .partition(|p| open.contains(p.block.as_str()));
        if mine.is_empty() || others.iter().any(|p| p.tiled) {
            out.push_str(line);
            out.push('\n');
        }
        for pane in mine {
            let task = tasks
                .iter()
                .find(|t| t["ended_at"].is_null() && t["window_id"].as_str() == Some(&pane.block));
            let field = |k: &str| task.and_then(|t| t[k].as_str()).unwrap_or("");
            let (state, name, dir) = (&pane.status.state, field("name"), field("worktree"));
            let _ = writeln!(out, "T\t{}\t{state}\t{name}\t{dir}", pane.block);
        }
    }
    out
}

/// The tab pane `block` is in now, as its session and window.
///
/// # Errors
///
/// Fails when the pane is gone or its host's Rex server can't be asked.
pub fn tab_of(host: &str, block: &str) -> Result<(String, String), String> {
    let info = rex_json(host, &["block", "inspect", block, "--json"])?;
    let window = info["block"]["window_id"]
        .as_str()
        .filter(|w| !w.is_empty())
        .ok_or("the pane isn't in a tab")?;
    let session = info["session_id"].as_str().unwrap_or_default();
    Ok((session.to_string(), window.to_string()))
}

/// Close a task's place. Best effort, as one that is already gone is fine.
pub(crate) fn close(host: &str, session: &str, place: &str) {
    // A child's pane dragged into a top-level task's tab closes with the tab.
    let kind = if is_pane(place) { "block" } else { "window" };
    let _ = rex(host, &[kind, "close", "-s", session, place]);
}

/// The top-level ancestor of the agent at `place`, by the tasks'
/// `parent_window`: the first place up that no task with a parent has.
fn root<'a>(tasks: &'a [Value], place: &'a str) -> &'a str {
    let mut at = place;
    let mut seen = HashSet::new();
    while seen.insert(at) {
        let up = tasks
            .iter()
            .rev()
            .find(|t| t["window_id"].as_str() == Some(at))
            .and_then(|t| t["parent_window"].as_str())
            .filter(|p| !p.is_empty());
        match up {
            Some(up) => at = up,
            None => break,
        }
    }
    at
}

/// A pane to split, and the side the new one goes on.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Slot {
    block: String,
    side: &'static str,
}

/// Where a new child of `parent` can go in a session, as `rex window ls`
/// lists it: a pane to split in each tab its open relatives share, if that
/// has room. Their top-level ancestor's own tab isn't one: Rex mutes only
/// whole tabs, and child tasks are muted.
pub(crate) fn slots(tasks: &[Value], parent: &str, list: &Value) -> Vec<Slot> {
    let top = root(tasks, parent);
    let family: HashSet<&str> = open_panes(tasks)
        .into_iter()
        .filter(|p| root(tasks, p) == top)
        .collect();
    list["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w["window_id"].as_str() != Some(top))
        .filter_map(|w| {
            let mut panes = Vec::new();
            for layer in w["layers"].as_array().into_iter().flatten() {
                sizes(&layer["layout"], &mut panes);
            }
            panes.retain(|(block, _, _)| family.contains(*block));
            (panes.len() < PER_TAB).then(|| largest(&panes)).flatten()
        })
        .collect()
}

/// Each pane under layout node `node` with its share of the tab's width and
/// height.
fn sizes<'a>(node: &'a Value, out: &mut Vec<(&'a str, f64, f64)>) {
    if let Some(block) = node["block_id"].as_str() {
        let side = |i: usize| node["rect"][i].as_f64().unwrap_or(0.0);
        out.push((block, side(2), side(3)));
    }
    for part in ["before", "after"] {
        if let Some(part) = node["split"].get(part) {
            sizes(part, out);
        }
    }
}

/// The largest of `panes` (the first of equals), to be halved across its
/// longer side. From one pane this makes a 2x2 grid.
fn largest(panes: &[(&str, f64, f64)]) -> Option<Slot> {
    let &(block, width, height) = panes.iter().reduce(|best, p| {
        if p.1 * p.2 > best.1 * best.2 + 0.001 {
            p
        } else {
            best
        }
    })?;
    Some(Slot {
        block: block.to_string(),
        side: if height > width + 0.001 {
            "below"
        } else {
            "right"
        },
    })
}

/// Run `run` in a new pane in `slot`, leaving focus alone: its block ID.
pub(crate) fn split(
    host: &str,
    session: &str,
    slot: &Slot,
    label: &str,
    cwd: &str,
    run: &[&str],
) -> Result<String, String> {
    let mut args = vec!["split", "-s", session, "-b", &slot.block];
    args.extend(["--split", slot.side, "--focus=false", "--label", label]);
    args.extend(["-c", cwd, "--json", "--"]);
    args.extend(run);
    rex_json(host, &args)?["block_ids"][0]
        .as_str()
        .map(String::from)
        .ok_or_else(|| "rex split returned no block".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn task(place: &str, parent: &str) -> Value {
        json!({"host": "h", "window_id": place, "parent_window": parent, "name": place,
               "worktree": format!("/w/{place}"), "ended_at": null})
    }

    fn ended(mut task: Value) -> Value {
        task["ended_at"] = 5.into();
        task
    }

    /// A `rex window ls` window with these tiled panes (block, width, height).
    fn window(id: &str, panes: &[(&str, f64, f64)]) -> Value {
        let mut layout = json!({});
        for (block, w, h) in panes.iter().rev() {
            let leaf = json!({"block_id": block, "rect": [0, 0, w, h]});
            layout = json!({"split": {"before": leaf, "after": layout}});
        }
        let blocks: Vec<Value> = panes.iter().map(|p| json!({"block_id": p.0})).collect();
        json!({"window_id": id, "layers": [{"kind": "tiled", "layout": layout, "blocks": blocks}]})
    }

    fn slot(block: &str, side: &'static str) -> Slot {
        Slot {
            block: block.into(),
            side,
        }
    }

    /// Where a child of `block:a` goes beside these siblings.
    fn slots_beside(panes: &[(&str, f64, f64)]) -> Vec<Slot> {
        let tasks: Vec<Value> = panes.iter().map(|p| task(p.0, "window:top")).collect();
        slots(
            &tasks,
            "block:a",
            &json!({"windows": [window("window:kids", panes)]}),
        )
    }

    #[test]
    fn four_siblings_fill_a_grid() {
        let mut panes = vec![("block:a", 1.0, 1.0)];
        assert_eq!(slots_beside(&panes), [slot("block:a", "right")]);
        panes = vec![("block:a", 0.5, 1.0), ("block:b", 0.5, 1.0)];
        assert_eq!(slots_beside(&panes), [slot("block:a", "below")]);
        panes[0].2 = 0.5;
        panes.insert(1, ("block:c", 0.5, 0.5));
        assert_eq!(slots_beside(&panes), [slot("block:b", "below")]);
        panes[2].2 = 0.5;
        panes.push(("block:d", 0.5, 0.5));
        assert_eq!(slots_beside(&panes), []);
    }

    #[test]
    fn a_freed_slot_halves_the_largest_pane() {
        let panes = [("block:c", 0.5, 0.5), ("block:a", 1.0, 0.5)];
        assert_eq!(slots_beside(&panes), [slot("block:a", "right")]);
    }

    #[test]
    fn a_grandchild_joins_its_own_family_only() {
        let tasks = [
            task("block:a", "window:top"),
            task("block:x", "window:other"),
        ];
        let list = json!({"windows": [
            window("window:x", &[("block:x", 1.0, 1.0)]),
            window("window:kids", &[("block:a", 1.0, 1.0)]),
        ]});
        assert_eq!(slots(&tasks, "block:a", &list), [slot("block:a", "right")]);
    }

    #[test]
    fn the_top_level_tab_and_ended_siblings_offer_no_slot() {
        let tasks = [
            task("window:top", ""),
            task("block:a", "window:top"),
            ended(task("block:b", "window:top")),
        ];
        let list = json!({"windows": [
            window("window:top", &[("block:t", 0.5, 1.0), ("block:a", 0.5, 1.0)]),
            window("window:k", &[("block:b", 1.0, 1.0)]),
        ]});
        assert_eq!(slots(&tasks, "window:top", &list), []);
        // Parents in a loop end the walk.
        let looped = [task("block:a", "block:b"), task("block:b", "block:a")];
        assert!(is_pane(root(&looped, "block:a")));
    }

    #[test]
    fn each_open_tasks_pane_gets_a_row() {
        let text = "S\t-\tlocal\ts\tp\nT\twindow:t\tdone\ttop\t~\nT\twindow:k\tidle\tkids\t~\n";
        let mut panes: Vec<Pane> = [
            "s\twindow:t\ttiled\tblock:t\tdone\t\t",
            "s\twindow:k\ttiled\tblock:a\tblocked\t\t",
            "s\twindow:k\ttiled\tblock:b\tidle\t\t",
            "s\twindow:k\tfloating\tblock:f\t\t\t",
        ]
        .iter()
        .filter_map(|l| parse_pane(l))
        .collect();
        let tasks = [task("block:a", "window:t"), task("block:b", "window:t")];
        let kids = "T\tblock:a\tblocked\tblock:a\t/w/block:a\n\
                    T\tblock:b\tidle\tblock:b\t/w/block:b\n";
        let top = "S\t-\tlocal\ts\tp\nT\twindow:t\tdone\ttop\t~\n";
        assert_eq!(split_rows(text, &panes, &tasks), format!("{top}{kids}"));
        // A shell split off in their tab keeps the tab's row.
        panes[3].tiled = true;
        assert_eq!(split_rows(text, &panes, &tasks), format!("{text}{kids}"));
        assert_eq!(split_rows(text, &panes, &[]), text);
    }
}
