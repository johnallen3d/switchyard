# Switchyard

Rex pickers for switching tabs, managing agent tasks, and starting sessions.
One Rust binary (`switchyard`), Lua actions, and a Home Manager module.

| Key           | Opens                                       |
| ------------- | ------------------------------------------- |
| `cmd+i`       | Tab picker tab: Inbox, Work, Usage, Archive |
| `cmd+k`       | Quick jump float: tabs and agents           |
| `cmd+shift+n` | New session                                 |
| `ctrl+cmd+n`  | New agent task in a project worktree        |

cmd+i shows the tab picker's own tab, the bare `switchyard` picker in the
Mac's `agents` session. Without one it opens the tab there, creating the
session if needed; on that tab already, it does nothing. No key quits the
picker; close its tab like any other (cmd+w).

cmd+k opens a quick jump float over the current tab: Inbox's list alone,
searchable, with that tab highlighted. Enter jumps to the highlighted tab
and Escape closes the float; cmd+k again closes it too. Over a session on
another host, the Mac feeds the float its tabs and tasks and makes the jump.

[docs/keys.md](docs/keys.md) tables every tab picker key by view and pane.

From a terminal on the Mac:

```bash
switchyard                  # tab picker: agents, archive
switchyard --quick          # quick jump: Enter jumps and quits
switchyard new              # new agent task (--session: plain session)
switchyard link [REF...]    # link the current branch to work items
switchyard usage            # usage view (--json, --local: print JSON)
switchyard server           # data server (normally the service)
```

## Develop

Start `pi` or `claude` in `~/dev/src/playground/switchyard` and describe the
change. Ask for the checkout path and commands to try it locally.

### Try uncommitted changes

With Cargo/Rust installed, run from the checkout containing the change:

```bash
cargo build --locked --workspace
./target/debug/switchyard
./target/debug/switchyard new --session
./target/debug/switchyard new
./target/debug/switchyard server         # foreground; Ctrl-C stops it
```

Run these in an interactive terminal. They use your existing Rex setup, runtime
config, and PATH tools (`rex`, SSH, `wt`, zoxide, and the agent harness).
Paths assume Cargo's default `target/` directory.

**These are real actions, not a sandbox.** Task loading can update registry
state; selections act on live tabs and worktrees. Use a disposable task for
action checks. Close the picker's tab to quit it; force-archive can discard changes.

### Build against your Mac config

Pass the task worktree, not the unchanged main checkout:

```bash
cd ~/dev/src/system-config
mise run switchyard-dev \
  "$HOME/dev/src/playground/switchyard/.worktrees/<task>"
```

**Build only:** this does not install anything, reload Rex, or change what the
keybindings launch. A supported pre-push activation workflow is still missing.
For now, use the standalone binaries to try changes before pushing.

## Deploy

1. Commit the Switchyard change, integrate it into `main`, and push to GitHub.
2. In the system-config checkout for the deployment, update the pin:
   `nix flake lock --update-input switchyard`.
3. Follow system-config's deployment instructions to apply it to Mac, Omarchy,
   Miller, and Drummer. The deployment command is
   `mise exec -- system-config-deploy "$PWD" --switch-only`.
4. For Lua changes, check and reload Rex on the Mac:
   `rex config check` and `rex config reload`.

A push alone does not update the installed tools. Settings-only changes need
only a system-config deployment; README changes need no activation.

## Changelog

The changelog is the repository's
[GitHub Releases](https://github.com/johnallen3d/switchyard/releases). After CI
passes on a push to `main`, the Release workflow publishes a release named like
`switchyard --version` names the build, such as `2026-11-14 17:22 UTC
(4e909b4)`, and tagged `2026.11.14-1722-4e909b4`. Its notes are
[git-cliff](https://git-cliff.org)'s list of changes since the previous
release, generated from the conventional commit subjects (see `cliff.toml`):
`feat` is Added, `fix` is Fixed, and `refactor` and `perf` are Changed. Other
types are omitted. Nothing is generated or committed locally; write a clear
conventional subject and the release notes follow.

## Configuration

Home Manager's `programs.switchyard` installs the binaries, writes
`~/.config/switchyard/config.toml` (or under `$XDG_CONFIG_HOME`), and links the
Rex Lua on macOS. Rex loads it with `require("switchyard")`.

Settings live in system-config's
`modules/home-manager/packages/switchyard-config.nix`; the project catalog is
`modules/home-manager/agent-projects/projects.toml`. Edit those sources, not the
generated config. The Mac owns the task registry; standalone Linux pickers show
tabs only.

`harnesses_off.personal = ["pi"];` stops new personal work from using Pi;
existing Pi tasks still resume and archive.

## Server

`switchyard server` keeps the pickers' data current on the Mac: one
`rex do --all` watcher per Rex server refreshes tab rows on Rex events, and the
task registry is checked against the hosts in the background. The pickers
ask it over a Unix socket and fall back to querying the hosts directly
when it doesn't answer, so it is optional: it only makes them faster.

`programs.switchyard.server.enable` (default on macOS) runs it as the launchd
agent `org.nix-community.home.switchyard-server`, restarted if it exits. On
Linux the same option adds a `switchyard-server` systemd user unit (off by
default). The service gets a PATH with `~/.local/bin`, the Home Manager
profile, and the system directories, so it finds `rex`, `ssh`, `git`, and
`bash`.

```bash
switchyard server             # run in the foreground (stop the service first)
switchyard server snapshot    # the running server's rows, tasks, errors (JSON)
switchyard server subscribe   # a snapshot per change, until interrupted
launchctl kickstart -k "gui/$(id -u)/org.nix-community.home.switchyard-server"
```

- Socket: `/tmp/switchyard-$UID/server.sock`, or
  `$XDG_RUNTIME_DIR/switchyard/server.sock` when that is set (Linux).
- Logs: `~/Library/Logs/switchyard-server.log` on macOS;
  `journalctl --user -u switchyard-server` on Linux.

### MCP endpoint

Only the Mac can spawn tasks, and nothing else can reach it, so the server
also gives agents on the tailnet an MCP endpoint (Streamable HTTP, plain
JSON replies). It listens on loopback and the Mac's Tailscale address, port
7391, and answers only loopback and tailnet peers. There is no token: the
tailnet is the boundary, unless `[access]` narrows it (below). Requests from browsers (with an `Origin` header)
are refused.

| Tool             | Does                                                     |
| ---------------- | -------------------------------------------------------- |
| `list_tasks`     | Open tasks with live agent status                        |
| `list_projects`  | Catalog projects that `spawn_task` accepts, grouped by profile, with defaults and recents |
| `list_work_items`| A project's open cards or issues                         |
| `spawn_task`     | Start a task: catalog project, name, prompt, harness     |
| `read_task`      | Status, fast triage `status_tags`, and transcript entries (`entries: 0` for summary only) |
| `message_task`   | Type text into the agent's tab (not while it's blocked)  |
| `message_parent` | From a spawned task: send text to its spawner (Rex tab or callback URL) |
| `stop_task`      | Archive (refused with uncommitted changes; optional `handoff`) |

Launch UIs (the spawn picker, Marvin's launch sheet) follow one order:
**project → work item (optional) → prompt → host/harness/model → spawn**.
`list_projects` gives the projects (`groups` by profile, `recent` first),
each with its `hosts` and its profile's `default_harness` (a pool's current
turn, peeked; `rotating` when it changes per spawn) and
`available_harnesses` (those its profile allows); `list_work_items` gives the work items; `spawn_task` launches.

Tasks are named `PROJECT/NAME`. `spawn_task` records the calling agent as
the new task's parent when it knows how to reach it:

- **Rex callers**: from `parent_session` and `parent_block` arguments, else
  from the `X-Rex-Session` and `X-Rex-Block` request headers. The registry
  records `parent_window`, `parent_host`, and `parent_session`, and the tab
  picker's Inbox nests the task under the agent's row. In Rex the task is a
  pane rather than a tab: the open tasks from one top-level task share a
  muted tab per project session, four to a tab. When `parent_window`
  matches another open task, `list_tasks` and `read_task` summaries include
  `parent_task` as that parent's `PROJECT/NAME` (omitted when the parent is
  missing, ended, or not an open task). A client config sends the headers from
  the agent's environment, so agents needn't pass anything. Empty values and
  unexpanded placeholders (such as a literal `${REX_BLOCK}`) are ignored.
- **Non-Rex callers** (such as services or chat bots): from `parent_url`
  (else `X-Parent-Url`) and optional `parent_label` (else `X-Parent-Label`).
  `parent_url` must be `http://` targeting loopback or the tailnet (or a DNS
  hostname resolving exclusively to loopback/tailnet IPs). Passing both an
  explicit `parent_block` and `parent_url` is rejected; when `parent_url` is
  set, Rex headers are ignored and `parent_window` stays unset so the task
  stays top-level in the Inbox. When set, `parent_label` is included in
  `list_tasks` and `read_task` summaries (and `parent_task` is omitted).

The server tells the parent when a child settles, so it needn't poll or set
a timer: each time the child's agent stops working (idle, done, or waiting
on a prompt), it either types a short notice into a Rex parent's tab or
`POST`s a JSON payload (`Content-Type: application/json`) to `parent_url`:

- Settle/blocked notice: `{ "event": "settled", "task", "project", "name",
  "host", "state", "status_msg", "last_message", "summary" }`
  (`last_message` capped at 2000 chars; retried with short backoff on
  connect/network/5xx errors, never on 4xx).
- Mid-work message (`message_parent`): `{ "event": "message", "task",
  "project", "name", "host", "message", "summary" }`. When sent as a 70%
  pre-verification checkpoint (`kind: "checkpoint"` and/or structured
  `checkpoint` with `bullets`, `screenshot`, `mermaid`, and `next_checks`),
  `event` stays `"message"` for backward compatibility, `kind: "checkpoint"`
  and `checkpoint` are attached, and the latest checkpoint is recorded on the
  task for `list_tasks` and `read_task`.

A child with a timer or background job pending will resume by itself and
gets no notice until it settles for good. Pass `notify_parent: false` to
`spawn_task` to turn settle notices off, or `checkpoint: false` to opt out
of the 70% pre-verification checkpoint prompt (enabled by default for
worktree tasks spawned with a notifiable parent). A child can also write to
its parent mid-work with `message_parent`, which finds the child's task from
its Rex block and delivers transparently to either a Rex parent tab or
`parent_url`.

To add it to Claude Code on another host:

```bash
claude mcp add --transport http switchyard \
  http://johns-macbook-pro.taila14c2.ts.net:7391/mcp \
  --header 'X-Rex-Session: ${REX_SESSION}' \
  --header 'X-Rex-Block: ${REX_BLOCK}'
```

To add it to the Antigravity CLI (`agy`):

```bash
agy mcp add switchyard http://johns-macbook-pro.taila14c2.ts.net:7391/mcp
```

Antigravity sends header values as written, without expanding variables, so
it can't send its Rex location. Spawned `agy` tasks are told their session
and block in their first message, and pass them to `message_parent` and
`spawn_task` themselves.

`[mcp]` in the config sets `enabled` (default: on macOS only) and `port`.

### Limiting which devices can connect

By default any tailnet device can use the port. `[access]` narrows that to
chosen Tailscale devices, on every route (`/mcp` and `/api/*`):

```toml
[access]
mode = "log" # off (default), log or enforce

[access.devices] # name = stable device ID
macbook = "nAbCdEf12CNTRL"
```

- `log` answers everyone and logs who `enforce` would refuse, once an hour
  per device, route and reason:
  `access: would refuse nas (nXyz, 100.64.0.3) on /mcp: not in the device list`.
- `enforce` logs the same way and answers 403. It also refuses a caller
  Tailscale can't identify, which `log` lets through.
- The server's own machine always passes, over loopback or its Tailscale
  address. The names are only labels; the ID is what counts, and it changes
  if a device is removed from the tailnet and added again.
- `tailscale whois --json ADDRESS | jq -r .Node.StableID` gives an ID. The
  server asks tailscaled's Linux socket (`/run/tailscale/tailscaled.sock`),
  so on macOS every other device counts as unidentified. Don't use
  `enforce` on a macOS server: it would refuse every other device.
- A caller that arrives through a proxy or SSH tunnel on the server's machine
  counts as that machine, so it always passes.
- If the config file is there but can't be read or parsed, the server acts as
  `enforce` with an empty list, and says so in its log. A missing file means
  `off`.

The server reads this when it starts. If `enforce` shuts out a device it
shouldn't, go back to logging from a shell on the server's machine, without
a deployment:

```bash
systemctl --user set-environment SWITCHYARD_ACCESS_MODE=log
systemctl --user restart switchyard-server
```

That overrides `mode` until the user manager restarts (a reboot, usually), so
fix the config too, then run `systemctl --user unset-environment
SWITCHYARD_ACCESS_MODE`.

### Workers AI triage & complexity routing

When `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN` are present in the
server environment, Switchyard enhances its deterministic rules with Cloudflare
Workers AI System 1 models (and falls back cleanly to deterministic heuristics
whenever credentials are absent or the API is unreachable):

- **Inbox / `read_task` triage (`@cf/cloudflare/clef-flash`):** Classifies
  settled/idle transcripts into `{ready_to_wrap, needs_human_decision,
  stuck_in_loop, blocked_on_prompt}` and attaches calibrated probabilities as
  `triage` (`label`, `top_prob`, `confidence`, `probabilities`, `threshold`,
  `confident`, `model`) on `read_task`, settled callbacks, and persisted tasks
  (surfaced in `cmd+i`). Verdicts are gated on calibrated `top_prob` (default
  `>= 0.75`), never on Clef's normalized-entropy `confidence` field, and never
  override hard deterministic failures (`failing-checks`, `blocked-on-auth`,
  `stuck-in-clippy`) into `ready-to-wrap`.
- **Task complexity routing (`@cf/cloudflare/clef-flash`):** Scores incoming
  `spawn_task` prompts on a `0..3` complexity/ambiguity rubric to route
  straightforward tasks to lighter models (`claude:haiku`) and moderate tasks
  to mid-tier models (`claude:sonnet`), while reserving the configured default
  (`opus`) for complex, ambiguous, or uncertain work. Explicit `model`
  overrides skip auto-routing, and missing credentials or API errors fail open
  to the configured default.

Secrets are never stored in `config.toml`; inject them from Doppler
(`notes`/`prd`) into the `switchyard server` environment, e.g.:

```bash
doppler run --project notes --config prd --only-secrets CLOUDFLARE_ACCOUNT_ID,CLOUDFLARE_API_TOKEN -- \
  switchyard server
```

Optional non-secret tuning lives under `[workers_ai]` in `config.toml`:
`enabled` (default `true`), `route_complexity` (default `true`),
`triage_threshold` (default `0.75`), `timeout_secs` (default `10`), and
`api_base` (defaults to `https://api.cloudflare.com/client/v4`, or
`CLOUDFLARE_API_BASE`).

Development conventions and the source map are in [AGENTS.md](AGENTS.md).
