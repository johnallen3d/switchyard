"""Extractor for the "public-surfaces" projection (schema: api/v0).

Extracts Switchyard's external contract surfaces into Projections' api/v0 schema
so changes to agent-facing, client-facing, user-facing, or config-facing
contracts appear as structured API diffs:
  - mcp:  MCP tools and their typed parameter schemas (crates/server/src/mcp.rs)
  - rpc:  Control-plane HTTP /api/* and Unix socket commands (api.rs, socket.rs)
  - cli:  switchyard CLI user & plumbing subcommands (crates/cli/src/main.rs, task.rs)
  - nix:  Home Manager programs.switchyard.* options (nix/module.nix)
"""

from __future__ import annotations

import re
from pathlib import Path

from projections import request, result

ROOT = Path(request.root)


def read_text(rel: str) -> str | None:
    p = ROOT / rel
    if not p.is_file():
        return None
    return p.read_text(encoding="utf-8", errors="replace")


def strip_tests(src: str) -> str:
    m = re.search(r"(?m)^\s*#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+", src)
    return src[: m.start()] if m else src


def strip_comments(src: str) -> str:
    out: list[str] = []
    i = 0
    n = len(src)
    in_str = False
    while i < n:
        c = src[i]
        if in_str:
            out.append(c)
            if c == "\\" and i + 1 < n:
                out.append(src[i + 1])
                i += 2
                continue
            if c == '"':
                in_str = False
            i += 1
            continue
        if c == '"':
            in_str = True
            out.append(c)
            i += 1
            continue
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            while i < n and src[i] != "\n":
                i += 1
            continue
        if c == "/" and i + 1 < n and src[i + 1] == "*":
            i += 2
            depth = 1
            while i < n and depth > 0:
                if src[i : i + 2] == "/*":
                    depth += 1
                    i += 2
                elif src[i : i + 2] == "*/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            continue
        out.append(c)
        i += 1
    return "".join(out)


def find_matching(text: str, start: int, open_ch: str, close_ch: str) -> int:
    depth = 0
    i = start
    n = len(text)
    in_str = False
    while i < n:
        c = text[i]
        if in_str:
            if c == "\\" and i + 1 < n:
                i += 2
                continue
            if c == '"':
                in_str = False
            i += 1
            continue
        if c == '"':
            in_str = True
        elif c == open_ch:
            depth += 1
        elif c == close_ch:
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return -1


def parse_functions(src: str) -> dict[str, str]:
    fns: dict[str, str] = {}
    pat = re.compile(r"(?m)^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([a-zA-Z_][a-zA-Z0-9_]*)\b")
    for m in pat.finditer(src):
        name = m.group(1)
        brace = src.find("{", m.end())
        if brace == -1:
            continue
        end = find_matching(src, brace, "{", "}")
        if end == -1:
            continue
        fns[name] = src[brace + 1 : end]
    return fns


def extract_balanced_block_after(text: str, key: str) -> str | None:
    m = re.search(rf'"{re.escape(key)}"\s*:\s*\{{', text)
    if not m:
        return None
    brace = text.find("{", m.start())
    end = find_matching(text, brace, "{", "}")
    return text[brace + 1 : end] if end != -1 else None


def parse_top_level_entries(obj_body: str) -> list[tuple[str, str]]:
    """Return [(key, value_text)] for top-level entries in a Rust json!({...}) object."""
    entries: list[tuple[str, str]] = []
    i = 0
    n = len(obj_body)
    while i < n:
        while i < n and obj_body[i] in " \t\r\n,":
            i += 1
        if i >= n or obj_body[i] != '"':
            i += 1
            continue
        j = i + 1
        while j < n:
            if obj_body[j] == "\\" and j + 1 < n:
                j += 2
                continue
            if obj_body[j] == '"':
                break
            j += 1
        key = obj_body[i + 1 : j]
        k = j + 1
        while k < n and obj_body[k].isspace():
            k += 1
        if k >= n or obj_body[k] != ":":
            i = j + 1
            continue
        v_start = k + 1
        while v_start < n and obj_body[v_start].isspace():
            v_start += 1
        v_end = v_start
        depth = 0
        in_str = False
        while v_end < n:
            c = obj_body[v_end]
            if in_str:
                if c == "\\" and v_end + 1 < n:
                    v_end += 2
                    continue
                if c == '"':
                    in_str = False
                v_end += 1
                continue
            if c == '"':
                in_str = True
            elif c in "{[(":
                depth += 1
            elif c in "}])":
                depth -= 1
            elif c == "," and depth == 0:
                break
            v_end += 1
        entries.append((key, obj_body[v_start:v_end].strip()))
        i = v_end + 1
    return entries


def infer_param_type(val_text: str) -> str:
    """Infer a concise type expression from a JSON schema property snippet."""
    if val_text == "task":
        return "string"
    if val_text == "string_list":
        return "string[]"
    enum_m = re.search(r'"enum"\s*:\s*\[([^\]]+)\]', val_text)
    if enum_m:
        lits = re.findall(r'"([^"]+)"', enum_m.group(1))
        if lits:
            return " | ".join(f'"{lit}"' for lit in lits)
    if re.search(r'"enum"\s*:\s*HARNESSES', val_text):
        return '"claude" | "pi" | "agy"'
    type_m = re.search(r'"type"\s*:\s*"([^"]+)"', val_text)
    if not type_m:
        return "any"
    t = type_m.group(1)
    if t == "object":
        sub = extract_balanced_block_after(val_text, "properties")
        if sub:
            sub_keys = [k for k, _ in parse_top_level_entries(sub)]
            if sub_keys:
                return "{ " + ", ".join(sub_keys) + " }"
    if t == "array":
        items = extract_balanced_block_after(val_text, "items")
        if items:
            it_m = re.search(r'"type"\s*:\s*"([^"]+)"', items)
            if it_m:
                return f"{it_m.group(1)}[]"
    return t


def parse_mcp_surface(entities: dict[str, dict], relationships: list[dict]) -> None:
    raw = read_text("crates/server/src/mcp.rs")
    if not raw:
        return
    src = strip_comments(strip_tests(raw))
    fns = parse_functions(src)
    if "tools" not in fns:
        return

    mod_id = "module:mcp"
    entities[mod_id] = {
        "kind": "module",
        "label": "MCP Tools (POST /mcp)",
        "data": {
            "contract": {
                "declaration": "module",
                "term": "mcp-endpoint",
                "visibility": "public",
            }
        },
        "evidence": [{"kind": "file", "source": "crates/server/src/mcp.rs"}],
    }

    tool_blocks: list[str] = []
    tools_body = fns["tools"]
    arr_m = re.search(r"json!\s*\(\s*\[", tools_body)
    if arr_m:
        bracket = tools_body.find("[", arr_m.start())
        arr_end = find_matching(tools_body, bracket, "[", "]")
        if arr_end != -1:
            arr_content = tools_body[bracket + 1 : arr_end]
            i = 0
            n = len(arr_content)
            while i < n:
                if arr_content[i] == "{":
                    end = find_matching(arr_content, i, "{", "}")
                    if end != -1:
                        tool_blocks.append(arr_content[i : end + 1])
                        i = end + 1
                        continue
                hm = re.match(r"([a-zA-Z_][a-zA-Z0-9_]*_tool)\s*\(", arr_content[i:])
                if hm:
                    helper_name = hm.group(1)
                    if helper_name in fns:
                        tool_blocks.append(fns[helper_name])
                    i += hm.end()
                    continue
                i += 1

    seen: set[str] = set()
    for block in tool_blocks:
        nm = re.search(r'"name"\s*:\s*"([a-zA-Z0-9_-]+)"', block)
        if not nm:
            continue
        name = nm.group(1)
        if name in seen:
            continue
        seen.add(name)

        props_body = extract_balanced_block_after(block, "properties")
        prop_entries = parse_top_level_entries(props_body) if props_body else []
        req_m = re.search(r'"required"\s*:\s*\[([^\]]*)\]', block)
        required = set(re.findall(r'"([a-zA-Z0-9_-]+)"', req_m.group(1))) if req_m else set()

        read_only = bool(re.search(r'"readOnlyHint"\s*:\s*true', block))
        destructive = bool(re.search(r'"destructiveHint"\s*:\s*true', block))

        contract_params = []
        sig_parts = []
        for pname, pval in prop_entries:
            ptype = infer_param_type(pval)
            is_opt = pname not in required
            sig_parts.append(f"{pname}{'?' if is_opt else ''}: {ptype}")
            p_obj: dict = {
                "name": pname,
                "type": {"text": ptype},
                "optional": is_opt,
                "variadic": False,
                "passing": "value",
            }
            def_m = re.search(r'"default"\s*:\s*("[^"]*"|true|false|[A-Z0-9_]+)', pval)
            if def_m:
                p_obj["default"] = def_m.group(1)
            contract_params.append(p_obj)

        signature = f"{name}({', '.join(sig_parts)}) -> json"
        attrs = []
        if read_only:
            attrs.append("readOnly")
        if destructive:
            attrs.append("destructive")

        contract: dict = {
            "declaration": "function",
            "term": "mcp-tool",
            "visibility": "public",
            "signatures": [
                {
                    "parameters": contract_params,
                    "returns": {"text": "json"},
                }
            ],
        }
        if attrs:
            contract["attributes"] = attrs

        eid = f"mcp:{name}"
        entities[eid] = {
            "kind": "function",
            "label": name,
            "data": {
                "signature": signature,
                "contract": contract,
            },
            "evidence": [{"kind": "file", "source": "crates/server/src/mcp.rs"}],
        }
        relationships.append(
            {"id": f"contains:{mod_id}->{eid}", "kind": "contains", "from": mod_id, "to": eid}
        )


def parse_rpc_surface(entities: dict[str, dict], relationships: list[dict]) -> None:
    api_raw = read_text("crates/server/src/api.rs")
    sock_raw = read_text("crates/server/src/socket.rs")
    if not api_raw and not sock_raw:
        return

    mod_id = "module:rpc"
    entities[mod_id] = {
        "kind": "module",
        "label": "Server HTTP & Socket RPC",
        "data": {
            "contract": {
                "declaration": "module",
                "term": "control-plane-rpc",
                "visibility": "public",
            }
        },
        "evidence": [
            {"kind": "file", "source": "crates/server/src/api.rs" if api_raw else "crates/server/src/socket.rs"}
        ],
    }

    if api_raw:
        api_src = strip_comments(strip_tests(api_raw))
        api_fns = parse_functions(api_src)
        if "route_snapshot" in api_fns:
            eid = "rpc:GET /api/snapshot"
            entities[eid] = {
                "kind": "function",
                "label": "GET /api/snapshot",
                "data": {
                    "signature": "GET /api/snapshot -> Snapshot",
                    "contract": {
                        "declaration": "function",
                        "term": "http-route",
                        "visibility": "public",
                        "signatures": [{"parameters": [], "returns": {"text": "Snapshot"}}],
                    },
                },
                "evidence": [{"kind": "file", "source": "crates/server/src/api.rs"}],
            }
            relationships.append(
                {"id": f"contains:{mod_id}->{eid}", "kind": "contains", "from": mod_id, "to": eid}
            )
        if "subscribe" in api_fns:
            eid = "rpc:GET /api/subscribe"
            entities[eid] = {
                "kind": "function",
                "label": "GET /api/subscribe",
                "data": {
                    "signature": "GET /api/subscribe -> stream<Snapshot>",
                    "contract": {
                        "declaration": "function",
                        "term": "http-stream",
                        "visibility": "public",
                        "signatures": [{"parameters": [], "returns": {"text": "stream<Snapshot>"}}],
                    },
                },
                "evidence": [{"kind": "file", "source": "crates/server/src/api.rs"}],
            }
            relationships.append(
                {"id": f"contains:{mod_id}->{eid}", "kind": "contains", "from": mod_id, "to": eid}
            )
        if "dispatch" in api_fns:
            # Extract string arms from `match cmd { ... }`
            disp = api_fns["dispatch"]
            m = re.search(r"match\s+cmd\s*\{", disp)
            if m:
                brace = disp.find("{", m.start())
                end = find_matching(disp, brace, "{", "}")
                if end != -1:
                    inner = disp[brace + 1 : end]
                    for cmd in sorted(set(re.findall(r'"([a-z_]+)"\s*(?:\||=>)', inner))):
                        eid = f"rpc:POST /api/rpc#{cmd}"
                        entities[eid] = {
                            "kind": "function",
                            "label": f"POST /api/rpc ({cmd})",
                            "data": {
                                "signature": f'POST /api/rpc {{ cmd: "{cmd}" }} -> json',
                                "contract": {
                                    "declaration": "function",
                                    "term": "rpc-command",
                                    "visibility": "public",
                                    "signatures": [
                                        {
                                            "parameters": [
                                                {
                                                    "name": "cmd",
                                                    "type": {"text": f'"{cmd}"'},
                                                    "optional": False,
                                                    "variadic": False,
                                                    "passing": "value",
                                                }
                                            ],
                                            "returns": {"text": "json"},
                                        }
                                    ],
                                },
                            },
                            "evidence": [{"kind": "file", "source": "crates/server/src/api.rs"}],
                        }
                        relationships.append(
                            {
                                "id": f"contains:{mod_id}->{eid}",
                                "kind": "contains",
                                "from": mod_id,
                                "to": eid,
                            }
                        )

    if sock_raw:
        sock_src = strip_comments(strip_tests(sock_raw))
        sock_fns = parse_functions(sock_src)
        if "client" in sock_fns:
            body = sock_fns["client"]
            for cmd in sorted(set(re.findall(r'Some\("([a-z_]+)"\)\s*=>', body))):
                eid = f"socket:{cmd}"
                entities[eid] = {
                    "kind": "function",
                    "label": f"unix:{cmd}",
                    "data": {
                        "signature": f'unix {{ cmd: "{cmd}" }} -> json',
                        "contract": {
                            "declaration": "function",
                            "term": "socket-command",
                            "visibility": "public",
                            "signatures": [
                                {
                                    "parameters": [
                                        {
                                            "name": "cmd",
                                            "type": {"text": f'"{cmd}"'},
                                            "optional": False,
                                            "variadic": False,
                                            "passing": "value",
                                        }
                                    ],
                                    "returns": {"text": "json"},
                                }
                            ],
                        },
                    },
                    "evidence": [{"kind": "file", "source": "crates/server/src/socket.rs"}],
                }
                relationships.append(
                    {"id": f"contains:{mod_id}->{eid}", "kind": "contains", "from": mod_id, "to": eid}
                )


def parse_usage_lines(src: str, const_name: str) -> list[str]:
    """Extract `switchyard ...` usage synopsis lines from a Rust USAGE string constant."""
    m = re.search(rf'const\s+{re.escape(const_name)}\s*:\s*&str\s*=\s*"((?:[^"\\]|\\.)*)"', src, re.DOTALL)
    if not m:
        return []
    text = m.group(1)
    lines: list[str] = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if line.startswith("usage:"):
            line = line[len("usage:") :].strip()
        if line.startswith("switchyard"):
            lines.append(line)
        elif lines and not line:
            break
    return lines


def parse_cli_surface(entities: dict[str, dict], relationships: list[dict]) -> None:
    main_raw = read_text("crates/cli/src/main.rs")
    task_raw = read_text("crates/cli/src/task.rs")
    if not main_raw:
        return

    mod_id = "module:cli"
    entities[mod_id] = {
        "kind": "module",
        "label": "CLI Subcommands (switchyard)",
        "data": {
            "contract": {
                "declaration": "module",
                "term": "cli-binary",
                "visibility": "public",
            }
        },
        "evidence": [{"kind": "file", "source": "crates/cli/src/main.rs"}],
    }

    entries: list[tuple[str, str, str, str]] = []  # (id_key, label, sig, source)
    for line in parse_usage_lines(main_raw, "USAGE"):
        parts = line.split()
        if len(parts) >= 2 and not parts[1].startswith("[") and not parts[1].startswith("-"):
            sub = parts[1]
            key = f"cli:{sub}"
            label = f"switchyard {sub}"
        elif "--version" in line:
            key = "cli:--version"
            label = "switchyard --version"
        else:
            key = "cli:picker"
            label = "switchyard (picker)"
        entries.append((key, label, line, "crates/cli/src/main.rs"))

    for line in parse_usage_lines(main_raw, "FLOAT_USAGE"):
        parts = line.split()
        sub = " ".join(parts[1:3]) if len(parts) >= 3 else "float"
        entries.append((f"cli:{sub}", f"switchyard {sub}", line, "crates/cli/src/main.rs"))

    if task_raw:
        act_sigs: list[str] = []
        for line in parse_usage_lines(task_raw, "USAGE"):
            parts = line.split()
            if len(parts) >= 3 and parts[1] == "task":
                sub = parts[2]
                if sub == "act":
                    act_sigs.append(line)
                else:
                    entries.append(
                        (f"cli:task {sub}", f"switchyard task {sub}", line, "crates/cli/src/task.rs")
                    )
        if act_sigs:
            # Group `switchyard task act ...` variants cleanly under one entity or per action
            for sig in act_sigs:
                parts = sig.split()
                act_kind = parts[3] if len(parts) >= 4 else "act"
                entries.append(
                    (
                        f"cli:task act {act_kind}",
                        f"switchyard task act {act_kind}",
                        sig,
                        "crates/cli/src/task.rs",
                    )
                )

    seen: set[str] = set()
    for eid, label, sig, src_file in entries:
        if eid in seen:
            continue
        seen.add(eid)
        entities[eid] = {
            "kind": "function",
            "label": label,
            "data": {
                "signature": sig,
                "contract": {
                    "declaration": "function",
                    "term": "cli-command",
                    "visibility": "public",
                    "signatures": [{"parameters": [], "returns": {"text": "ExitCode"}}],
                },
            },
            "evidence": [{"kind": "file", "source": src_file}],
        }
        relationships.append(
            {"id": f"contains:{mod_id}->{eid}", "kind": "contains", "from": mod_id, "to": eid}
        )


def parse_nix_options_block(body: str, prefix: str, out: list[tuple[str, str, str | None]]) -> None:
    """Recursively extract `name = mkOption { ... }` and `mkEnableOption` declarations."""
    i = 0
    n = len(body)
    while i < n:
        # Skip whitespace and # comments
        if body[i].isspace():
            i += 1
            continue
        if body[i] == "#":
            while i < n and body[i] != "\n":
                i += 1
            continue

        m = re.match(r"([a-zA-Z_][a-zA-Z0-9_-]*)\s*=\s*", body[i:])
        if not m:
            i += 1
            continue
        name = m.group(1)
        rhs = i + m.end()
        full_name = f"{prefix}.{name}" if prefix else name

        if body.startswith("mkEnableOption", rhs):
            semi = body.find(";", rhs)
            out.append((full_name, "bool", "false"))
            i = semi + 1 if semi != -1 else rhs + 14
            continue

        if body.startswith("mkOption", rhs):
            brace = body.find("{", rhs)
            if brace == -1:
                i = rhs + 8
                continue
            end = find_matching(body, brace, "{", "}")
            if end == -1:
                break
            opt_body = body[brace + 1 : end]

            # Check for nested `options = { ... }` inside `types.submodule`
            nested_m = re.search(r"\boptions\s*=\s*\{", opt_body)
            if nested_m:
                n_brace = opt_body.find("{", nested_m.start())
                n_end = find_matching(opt_body, n_brace, "{", "}")
                if n_end != -1:
                    sub_prefix = f"{full_name}[]" if "types.listOf" in opt_body[: nested_m.start()] else full_name
                    parse_nix_options_block(opt_body[n_brace + 1 : n_end], sub_prefix, out)
                    i = end + 1
                    continue

            tm = re.search(r"(?m)^\s*type\s*=\s*([^;]+);", opt_body)
            dm = re.search(r"(?m)^\s*default\s*=\s*([^;]+);", opt_body)
            nix_type = re.sub(r"\s+", " ", tm.group(1)).strip() if tm else "any"
            default_val = re.sub(r"\s+", " ", dm.group(1)).strip() if dm else None
            out.append((full_name, nix_type, default_val))
            i = end + 1
            continue

        if rhs < n and body[rhs] == "{":
            end = find_matching(body, rhs, "{", "}")
            if end == -1:
                break
            parse_nix_options_block(body[rhs + 1 : end], full_name, out)
            i = end + 1
            continue

        semi = body.find(";", rhs)
        i = semi + 1 if semi != -1 else rhs + 1


def parse_nix_surface(entities: dict[str, dict], relationships: list[dict]) -> None:
    raw = read_text("nix/module.nix")
    if not raw:
        return
    m = re.search(r"options\.programs\.switchyard\s*=\s*\{", raw)
    if not m:
        return
    brace = raw.find("{", m.start())
    end = find_matching(raw, brace, "{", "}")
    if end == -1:
        return

    mod_id = "module:nix"
    entities[mod_id] = {
        "kind": "module",
        "label": "Home Manager Options (programs.switchyard)",
        "data": {
            "contract": {
                "declaration": "module",
                "term": "nix-module",
                "visibility": "public",
            }
        },
        "evidence": [{"kind": "file", "source": "nix/module.nix"}],
    }

    opts: list[tuple[str, str, str | None]] = []
    parse_nix_options_block(raw[brace + 1 : end], "programs.switchyard", opts)

    for opt_name, nix_type, default_val in opts:
        short = opt_name.removeprefix("programs.switchyard.")
        sig = f"{short}: {nix_type}" + (f" = {default_val}" if default_val is not None else "")
        eid = f"nix:{opt_name}"
        entities[eid] = {
            "kind": "property",
            "label": short,
            "data": {
                "signature": sig,
                "contract": {
                    "declaration": "property",
                    "term": "nix-option",
                    "visibility": "public",
                    "optional": default_val is not None,
                    "type": {"text": nix_type},
                },
            },
            "evidence": [{"kind": "file", "source": "nix/module.nix"}],
        }
        relationships.append(
            {"id": f"contains:{mod_id}->{eid}", "kind": "contains", "from": mod_id, "to": eid}
        )


def main() -> None:
    entities: dict[str, dict] = {}
    relationships: list[dict] = []

    parse_mcp_surface(entities, relationships)
    parse_rpc_surface(entities, relationships)
    parse_cli_surface(entities, relationships)
    parse_nix_surface(entities, relationships)

    result(schema="api/v0", entities=entities, relationships=relationships)


if __name__ == "__main__":
    main()
