//! What changed between two snapshots, for subscribers that ask for it (see
//! `server`): the server diffs, the client library applies, and both keep
//! the last snapshot. Applying `diff(old, new)` to `old` gives exactly `new`.
//!
//! A delta is one JSON object, told from a full snapshot by its only key:
//!
//! ```json
//! {"delta": {
//!   "from": 41,
//!   "fields": {"seq": 42, "tasks_age_ms": 12, "alert": null},
//!   "host_ages": [5, null],
//!   "hosts": {"changed": [[0, {"host": "local"}]]},
//!   "tasks": {"gone": [7], "added": [[1416, {}]], "changed": [[3, {}]]}
//! }}
//! ```
//!
//! - `from`: the `seq` of the snapshot it applies to.
//! - `fields`: every other top-level field, small enough to send each time.
//!   It also carries `hosts` or `tasks` whole when edits can't say what
//!   changed (tasks became null or readable, or the order changed).
//! - `host_ages`: each host's `age_ms`, in order. Ages move on every read, so
//!   they alone don't make a host changed.
//! - `hosts`, `tasks`: edits to those lists, left out when there are none.
//!   Take away the `gone` indexes of the old list, insert each `added` item
//!   at its index in the new list, in order, then replace the `changed` ones
//!   at theirs. An item is sent whole.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::tasks::task_key;

/// Task fields the pickers don't read, nearly half of a snapshot: what an
/// agent wrote as it finished. Others do read them (Marvin's archive search
/// takes `handoff` from `/api/snapshot`), so they're left out only for a
/// client that asks for `lean`.
const UNREAD: [&str; 3] = ["handoff", "brief", "checkpoint"];

/// The snapshot's lists that are sent as edits.
const LISTS: [&str; 2] = ["hosts", "tasks"];

fn host_key(host: &Value) -> String {
    host["host"].to_string()
}

/// Whether two entries for one host differ only in the rows' age.
fn same_host(a: &Value, b: &Value) -> bool {
    let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else {
        return a == b;
    };
    a.len() == b.len() && a.iter().all(|(k, v)| k == "age_ms" || b.get(k) == Some(v))
}

/// The edits that make `new` of `old`, an empty object when nothing changed.
/// None when `key` doesn't tell the items apart or the ones in both lists
/// changed order.
fn list_edits(
    old: &[Value],
    new: &[Value],
    key: fn(&Value) -> String,
    same: fn(&Value, &Value) -> bool,
) -> Option<Map<String, Value>> {
    let was: HashMap<String, usize> = old.iter().enumerate().map(|(i, v)| (key(v), i)).collect();
    if was.len() != old.len() {
        return None;
    }
    let mut kept = HashSet::new();
    let mut last = None;
    let (mut added, mut changed) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    for (i, item) in new.iter().enumerate() {
        let key = key(item);
        if let Some(&at) = was.get(&key) {
            // Also catches a key that comes twice.
            if last.is_some_and(|last| at <= last) {
                return None;
            }
            last = Some(at);
            kept.insert(at);
            if !same(&old[at], item) {
                changed.push(json!([i, item]));
            }
        } else if seen.insert(key) {
            added.push(json!([i, item]));
        } else {
            return None;
        }
    }
    let gone: Vec<Value> = (0..old.len())
        .filter(|i| !kept.contains(i))
        .map(Value::from)
        .collect();
    let edits = [("gone", gone), ("added", added), ("changed", changed)];
    Some(
        edits
            .into_iter()
            .filter(|(_, items)| !items.is_empty())
            .map(|(k, items)| (k.to_string(), Value::Array(items)))
            .collect(),
    )
}

/// The delta that makes snapshot `new` of snapshot `old`.
#[must_use]
pub fn diff(old: &Value, new: &Value) -> Value {
    let mut fields: Map<String, Value> = new
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| !LISTS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut delta = Map::new();
    for list in LISTS {
        let edits = match (old[list].as_array(), new[list].as_array()) {
            (Some(old), Some(new)) if list == "hosts" => list_edits(old, new, host_key, same_host),
            (Some(old), Some(new)) => list_edits(old, new, task_key, |a, b| a == b),
            _ if old[list] == new[list] => continue,
            _ => None,
        };
        match edits {
            Some(edits) if edits.is_empty() => {}
            Some(edits) => {
                delta.insert(list.into(), edits.into());
            }
            None => {
                fields.insert(list.into(), new[list].clone());
            }
        }
    }
    let ages: Vec<&Value> = new["hosts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|h| &h["age_ms"])
        .collect();
    delta.insert("host_ages".into(), json!(ages));
    delta.insert("from".into(), old["seq"].clone());
    delta.insert("fields".into(), fields.into());
    json!({ "delta": delta })
}

/// Whether `delta` (from `diff`) changes a host or task, rather than only
/// the fields and ages every delta carries.
#[must_use]
pub fn changes_lists(delta: &Value) -> bool {
    let delta = &delta["delta"];
    LISTS
        .iter()
        .any(|list| delta.get(list).is_some() || delta["fields"].get(list).is_some())
}

/// Take the fields the pickers don't read out of a message, a snapshot or a
/// delta. A lean delta applied to a lean snapshot gives the next lean one.
pub fn make_lean(msg: &mut Value) {
    fn trim(task: &mut Value) {
        if let Some(task) = task.as_object_mut() {
            for field in UNREAD {
                task.remove(field);
            }
        }
    }
    for list in ["/tasks", "/delta/fields/tasks"] {
        let tasks = msg.pointer_mut(list).and_then(Value::as_array_mut);
        tasks.into_iter().flatten().for_each(trim);
    }
    for edits in ["/delta/tasks/added", "/delta/tasks/changed"] {
        let pairs = msg.pointer_mut(edits).and_then(Value::as_array_mut);
        for pair in pairs.into_iter().flatten() {
            if let Some(task) = pair.get_mut(1) {
                trim(task);
            }
        }
    }
}

/// `snap` with only the open tasks: all the cmd+k float lists. Ended ones are
/// nearly the whole registry.
#[must_use]
pub fn open_only(snap: &Value) -> Value {
    let open = |tasks: &Value| match tasks.as_array() {
        Some(tasks) => tasks
            .iter()
            .filter(|t| t["ended_at"].is_null())
            .cloned()
            .collect(),
        None => tasks.clone(),
    };
    snap.as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.clone(), if k == "tasks" { open(v) } else { v.clone() }))
        .collect()
}

fn index(v: &Value) -> Option<usize> {
    usize::try_from(v.as_u64()?).ok()
}

/// The `[index, item]` pairs of one kind of edit.
fn items<'a>(
    edits: &'a mut Value,
    kind: &str,
) -> impl Iterator<Item = Option<(usize, Value)>> + 'a {
    edits
        .get_mut(kind)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .map(|pair| Some((index(&pair[0])?, pair.get_mut(1)?.take())))
}

/// Make `edits` to `list`; None when they don't fit it.
fn edit_list(list: &mut Vec<Value>, edits: &mut Value) -> Option<()> {
    if let Some(gone) = edits["gone"].as_array() {
        let gone: HashSet<usize> = gone.iter().map(index).collect::<Option<_>>()?;
        if gone.iter().any(|&i| i >= list.len()) {
            return None;
        }
        let mut at = 0;
        list.retain(|_| {
            at += 1;
            !gone.contains(&(at - 1))
        });
    }
    for item in items(edits, "added") {
        let (i, item) = item?;
        if i > list.len() {
            return None;
        }
        list.insert(i, item);
    }
    for item in items(edits, "changed") {
        let (i, item) = item?;
        *list.get_mut(i)? = item;
    }
    Some(())
}

/// Bring `snap` up to date with `delta`, the value of a message's `delta`
/// key.
///
/// # Errors
///
/// Fails when `delta` isn't for `snap` (an update was missed) or doesn't fit
/// it. `snap` may be half changed then: get a full snapshot.
pub fn apply(snap: &mut Value, mut delta: Value) -> Result<(), String> {
    if delta["from"] != snap["seq"] {
        return Err(format!(
            "missed an update: have {}, got changes from {}",
            snap["seq"], delta["from"]
        ));
    }
    let misfit = || "changes don't fit the last snapshot".to_string();
    let top = snap.as_object_mut().ok_or_else(misfit)?;
    if let Value::Object(fields) = delta["fields"].take() {
        top.extend(fields);
    }
    for list in LISTS {
        if let Some(edits) = delta.get_mut(list) {
            top.get_mut(list)
                .and_then(Value::as_array_mut)
                .and_then(|list| edit_list(list, edits))
                .ok_or_else(misfit)?;
        }
    }
    let hosts = top
        .get_mut("hosts")
        .and_then(Value::as_array_mut)
        .ok_or_else(misfit)?;
    let ages = delta["host_ages"].as_array().ok_or_else(misfit)?;
    if ages.len() != hosts.len() {
        return Err(misfit());
    }
    for (host, age) in hosts.iter_mut().zip(ages) {
        *host
            .as_object_mut()
            .ok_or_else(misfit)?
            .entry("age_ms")
            .or_insert(Value::Null) = age.clone();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(window: &str, status: &str) -> Value {
        json!({ "host": "miller", "window_id": window, "created_at": 1, "status": status })
    }

    fn snap(seq: u64, age: u64, rows: &str, tasks: &Value) -> Value {
        json!({
            "seq": seq,
            "hosts": [
                { "host": "local", "rows": rows, "age_ms": age, "error": null },
                { "host": "miller", "rows": "M", "age_ms": null, "error": null },
            ],
            "tasks": tasks,
            "tasks_age_ms": age,
            "alert": null,
        })
    }

    /// `diff`'s delta, having checked that it makes `new` of `old`.
    fn round_trip(old: &Value, new: &Value) -> Value {
        let delta = diff(old, new);
        let mut got = old.clone();
        apply(&mut got, delta["delta"].clone()).unwrap();
        assert_eq!(&got, new);
        delta["delta"].clone()
    }

    #[test]
    fn deltas_rebuild_the_snapshot_and_carry_only_changes() {
        let old = snap(1, 5, "A", &json!([task("a", "idle"), task("b", "idle")]));
        // Only ages moved.
        let new = snap(2, 9, "A", &old["tasks"]);
        let delta = round_trip(&old, &new);
        assert!(!changes_lists(&json!({ "delta": delta })));
        // One host and one task.
        let new = snap(2, 9, "B", &json!([task("a", "idle"), task("b", "done")]));
        let delta = round_trip(&old, &new);
        assert_eq!(delta["hosts"], json!({ "changed": [[0, new["hosts"][0]]] }));
        assert_eq!(
            delta["tasks"],
            json!({ "changed": [[1, task("b", "done")]] })
        );
    }

    #[test]
    fn deltas_add_and_remove_tasks_in_place() {
        let list = |names: &str| -> Value {
            names
                .chars()
                .map(|c| {
                    task(
                        &c.to_lowercase().to_string(),
                        if c.is_uppercase() { "done" } else { "idle" },
                    )
                })
                .collect()
        };
        let old = snap(1, 5, "A", &list("abcd"));
        let delta = round_trip(&old, &snap(2, 5, "A", &list("acd")));
        assert_eq!(delta["tasks"], json!({ "gone": [1] }));
        round_trip(&old, &snap(2, 5, "A", &list("xbyDz")));
        round_trip(&old, &snap(2, 5, "A", &list("")));
        // What edits can't say goes whole: a new order, a repeat, no list.
        for tasks in [list("bacd"), list("abcdxx"), Value::Null] {
            let new = snap(2, 5, "A", &tasks);
            assert_eq!(round_trip(&old, &new)["fields"]["tasks"], tasks);
            round_trip(&new, &old.clone());
        }
    }

    #[test]
    fn lean_deltas_rebuild_the_lean_snapshot() {
        let full = |name: &str, status: &str| {
            let mut t = task(name, status);
            for field in UNREAD {
                t[field] = json!("long");
            }
            t
        };
        let lean = |snap: &Value| {
            let mut snap = snap.clone();
            make_lean(&mut snap);
            snap
        };
        let old = snap(1, 5, "A", &json!([full("a", "idle"), full("b", "idle")]));
        assert_eq!(lean(&old)["tasks"][0], task("a", "idle"));
        for tasks in [
            json!([full("a", "done"), full("b", "idle"), full("c", "idle")]),
            json!([full("b", "idle"), full("a", "idle")]),
        ] {
            let new = snap(2, 5, "A", &tasks);
            let delta = lean(&diff(&old, &new));
            assert!(!delta.to_string().contains("long"), "{delta}");
            let mut got = lean(&old);
            apply(&mut got, delta["delta"].clone()).unwrap();
            assert_eq!(got, lean(&new));
        }
    }

    #[test]
    fn deltas_for_another_snapshot_are_refused() {
        let tasks = json!([task("a", "idle")]);
        let delta = diff(&snap(2, 5, "A", &tasks), &snap(3, 5, "B", &tasks));
        let mut have = snap(1, 5, "A", &tasks);
        let err = apply(&mut have, delta["delta"].clone()).unwrap_err();
        assert!(err.contains("missed an update"), "{err}");
        // The right seq, but fewer tasks than it changes.
        let more = json!([task("a", "idle"), task("b", "idle")]);
        let done = json!([task("a", "idle"), task("b", "done")]);
        let delta = diff(&snap(1, 5, "A", &more), &snap(2, 5, "A", &done));
        assert!(apply(&mut have, delta["delta"].clone()).is_err());
    }
}
