"""Extractor for the "control-plane" projection.

Maps Switchyard's server control plane:
  - Transports (MCP HTTP, Control-Plane HTTP API, Unix Socket)
  - Exposed endpoints, MCP tools, HTTP RPC commands, and Unix socket commands
  - Domain services (switchyard_core modules and server internals) invoked by each handler

Derived purely by static analysis of crates/server/src/{mcp,api,socket}.rs and
crates/core/src/lib.rs. Deterministic, fast, and tolerant of older revisions
where parts of the control plane did not yet exist.
"""

from __future__ import annotations

import os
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
    """Drop the #[cfg(test)] mod tests tail so test fixtures never leak in."""
    m = re.search(r"(?m)^\s*#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+", src)
    return src[: m.start()] if m else src


def strip_comments(src: str) -> str:
    """Strip line and block comments while keeping string literals intact."""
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
    """Return index of matching close_ch for open_ch at start, or -1."""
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
    """Extract top-level Rust function bodies keyed by function name."""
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


def parse_core_imports(src: str) -> dict[str, str]:
    """Map imported symbol/module identifiers in a file to their switchyard_core module."""
    mapping: dict[str, str] = {}
    # Match `use switchyard_core::...;` possibly spanning multiple lines.
    for m in re.finditer(r"use\s+switchyard_core::([^;]+);", src, re.DOTALL):
        body = m.group(1).strip()
        if body.startswith("{") and body.endswith("}"):
            # use switchyard_core::{actions, changes, transcript};
            for item in body[1:-1].split(","):
                item = item.strip()
                if not item:
                    continue
                if " as " in item:
                    mod, alias = [p.strip() for p in item.split(" as ", 1)]
                    mapping[alias] = mod
                else:
                    mapping[item] = item
        elif "::" in body:
            mod, rest = body.split("::", 1)
            mod = mod.strip()
            rest = rest.strip()
            if rest.startswith("{") and rest.endswith("}"):
                for item in rest[1:-1].split(","):
                    item = item.strip()
                    if not item:
                        continue
                    if item == "self":
                        mapping[mod] = mod
                    elif " as " in item:
                        _, alias = [p.strip() for p in item.split(" as ", 1)]
                        mapping[alias] = mod
                    else:
                        mapping[item] = mod
            else:
                if " as " in rest:
                    _, alias = [p.strip() for p in rest.split(" as ", 1)]
                    mapping[alias] = mod
                else:
                    mapping[rest] = mod
        else:
            if " as " in body:
                mod, alias = [p.strip() for p in body.split(" as ", 1)]
                mapping[alias] = mod
            else:
                mapping[body] = body
    return mapping


def parse_core_modules() -> set[str]:
    src = read_text("crates/core/src/lib.rs")
    if not src:
        return set()
    return set(re.findall(r"(?m)^\s*pub\s+mod\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*;", strip_comments(src)))


def detect_services(
    body: str,
    fns: dict[str, str],
    core_imports: dict[str, str],
    core_mods: set[str],
    depth: int = 2,
    seen: set[str] | None = None,
) -> set[str]:
    """Identify core/server domain services called directly or via local helpers."""
    if seen is None:
        seen = set()
    services: set[str] = set()

    # Direct `switchyard_core::<mod>::` references (skip clock/label utility `rex`)
    for m in re.finditer(r"\bswitchyard_core::([a-zA-Z_][a-zA-Z0-9_]*)\b", body):
        mod = m.group(1)
        if mod != "rex" and (not core_mods or mod in core_mods):
            services.add(f"core::{mod}")

    # Module-qualified calls `<mod>::<ident>` where `<mod>` is an imported core module
    for m in re.finditer(r"\b([a-zA-Z_][a-zA-Z0-9_]*)::[a-zA-Z_][a-zA-Z0-9_]*", body):
        ident = m.group(1)
        if ident in core_imports:
            mod = core_imports[ident]
            if mod != "rex" and (not core_mods or mod in core_mods):
                services.add(f"core::{mod}")
        elif ident == "notices":
            services.add("server::notices")

    # Bare calls to imported core functions (e.g., `launch_text(`, `load_tasks(`, `catalog(`)
    for ident, mod in core_imports.items():
        if ident == mod or mod == "rex":
            continue
        if re.search(rf"\b{re.escape(ident)}\b", body):
            if not core_mods or mod in core_mods:
                services.add(f"core::{mod}")

    # Server internals
    if re.search(r"\.shared\b|\bshared\.lock\b|\bshared\.update\b|\bopen_tasks\b|\ball_tasks\b", body):
        services.add("server::state")
    if re.search(r"\.asks\b|\basks\.", body):
        services.add("server::asks")
    if re.search(r"\bnotices::", body):
        services.add("server::notices")

    # Follow local helper function calls up to `depth` hops
    if depth > 0:
        for m in re.finditer(r"\b([a-zA-Z_][a-zA-Z0-9_]*)\s*\(", body):
            callee = m.group(1)
            if callee in fns and callee not in seen:
                seen.add(callee)
                services.update(
                    detect_services(fns[callee], fns, core_imports, core_mods, depth - 1, seen)
                )
    return services


def extract_balanced_block_after(text: str, key: str) -> str | None:
    m = re.search(rf'"{re.escape(key)}"\s*:\s*\{{', text)
    if not m:
        return None
    brace = text.find("{", m.start())
    end = find_matching(text, brace, "{", "}")
    return text[brace + 1 : end] if end != -1 else None


def extract_top_level_keys(obj_body: str) -> list[str]:
    """Extract top-level JSON object keys from a Rust json!({...}) body."""
    keys: list[str] = []
    depth = 0
    i = 0
    n = len(obj_body)
    while i < n:
        c = obj_body[i]
        if c in "{[(":
            depth += 1
            i += 1
        elif c in "}])":
            depth -= 1
            i += 1
        elif c == '"' and depth == 0:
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
            if k < n and obj_body[k] == ":":
                keys.append(key)
            i = j + 1
        else:
            i += 1
    return keys


def parse_mcp_tools(mcp_src: str) -> list[dict]:
    """Parse MCP tool definitions from `fn tools()` and `fn *_tool(...)` helpers."""
    fns = parse_functions(mcp_src)
    if "tools" not in fns:
        return []

    tool_blocks: list[str] = []

    # Collect inline `{ ... }` objects from the top-level json!([ ... ]) array in tools()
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
                # Check helper function call like `stop_task_tool(&task)`
                hm = re.match(r"([a-zA-Z_][a-zA-Z0-9_]*_tool)\s*\(", arr_content[i:])
                if hm:
                    helper_name = hm.group(1)
                    if helper_name in fns:
                        tool_blocks.append(fns[helper_name])
                    i += hm.end()
                    continue
                i += 1

    tools: list[dict] = []
    seen_names: set[str] = set()
    for block in tool_blocks:
        nm = re.search(r'"name"\s*:\s*"([a-zA-Z0-9_-]+)"', block)
        if not nm:
            continue
        name = nm.group(1)
        if name in seen_names:
            continue
        seen_names.add(name)

        props_body = extract_balanced_block_after(block, "properties")
        params = extract_top_level_keys(props_body) if props_body else []

        req_m = re.search(r'"required"\s*:\s*\[([^\]]*)\]', block)
        required = set(re.findall(r'"([a-zA-Z0-9_-]+)"', req_m.group(1))) if req_m else set()

        read_only = bool(re.search(r'"readOnlyHint"\s*:\s*true', block))
        destructive = bool(re.search(r'"destructiveHint"\s*:\s*true', block))
        access = "read-only" if read_only else ("destructive" if destructive else "mutating")

        sig_parts = [f"{p}" if p in required else f"{p}?" for p in params]
        signature = f"{name}({', '.join(sig_parts)})"

        tools.append(
            {
                "name": name,
                "access": access,
                "signature": signature,
            }
        )
    return tools


def parse_match_arms(body: str, match_expr_pattern: str) -> list[tuple[list[str], str]]:
    """Parse string-literal match arms inside a `match <expr> { ... }` block."""
    m = re.search(match_expr_pattern, body)
    if not m:
        return []
    brace = body.find("{", m.end())
    if brace == -1:
        return []
    end = find_matching(body, brace, "{", "}")
    if end == -1:
        return []
    inner = body[brace + 1 : end]

    arms: list[tuple[list[str], str]] = []
    # Walk top-level arms separated by `=>`
    depth = 0
    i = 0
    n = len(inner)
    arm_start = 0
    while i < n:
        c = inner[i]
        if c == '"':
            i += 1
            while i < n:
                if inner[i] == "\\" and i + 1 < n:
                    i += 2
                    continue
                if inner[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        if c in "{[(":
            depth += 1
            i += 1
        elif c in "}])":
            depth -= 1
            i += 1
        elif depth == 0 and inner[i : i + 2] == "=>":
            pat_text = inner[arm_start:i].strip()
            j = i + 2
            while j < n and inner[j].isspace():
                j += 1
            # Arm expression ends at a balanced `}` (if block) or top-level `,`
            if j < n and inner[j] == "{":
                b_end = find_matching(inner, j, "{", "}")
                if b_end == -1:
                    break
                expr_text = inner[j : b_end + 1]
                k = b_end + 1
                if k < n and inner[k] == ",":
                    k += 1
            else:
                k = j
                edepth = 0
                while k < n:
                    ec = inner[k]
                    if ec == '"':
                        k += 1
                        while k < n:
                            if inner[k] == "\\" and k + 1 < n:
                                k += 2
                                continue
                            if inner[k] == '"':
                                k += 1
                                break
                            k += 1
                        continue
                    if ec in "{[(":
                        edepth += 1
                    elif ec in "}])":
                        edepth -= 1
                    elif ec == "," and edepth == 0:
                        break
                    k += 1
                expr_text = inner[j:k].strip()
                if k < n and inner[k] == ",":
                    k += 1
            keys = re.findall(r'"([a-zA-Z0-9_/-]+)"', pat_text)
            if keys:
                arms.append((keys, expr_text))
            arm_start = k
            i = k
        else:
            i += 1
    return arms


SERVICE_LABELS = {
    "server::state": "Server State (Snapshot & Subscribers)",
    "server::asks": "Background Workers (Refresh & Folders)",
    "server::notices": "Parent Notices (Rex & HTTP Callbacks)",
}


def service_label(svc: str) -> str:
    if svc in SERVICE_LABELS:
        return SERVICE_LABELS[svc]
    if svc.startswith("core::"):
        mod = svc.split("::", 1)[1]
        return f"core::{mod}"
    return svc


def service_evidence(svc: str) -> list[dict]:
    if svc.startswith("core::"):
        mod = svc.split("::", 1)[1]
        rel = f"crates/core/src/{mod}.rs"
        if (ROOT / rel).is_file():
            return [{"kind": "file", "source": rel}]
        return [{"kind": "file", "source": "crates/core/src/lib.rs"}]
    if svc == "server::state":
        return [{"kind": "file", "source": "crates/server/src/state.rs"}]
    if svc == "server::asks":
        return [{"kind": "file", "source": "crates/server/src/socket.rs"}]
    if svc == "server::notices":
        return [{"kind": "file", "source": "crates/server/src/notices.rs"}]
    return []


def main() -> None:
    entities: dict[str, dict] = {}
    relationships: list[dict] = []
    rel_seen: set[str] = set()

    def add_rel(kind: str, src_id: str, dst_id: str, label: str | None = None) -> None:
        rid = f"{kind}:{src_id}->{dst_id}"
        if rid in rel_seen:
            return
        rel_seen.add(rid)
        rel = {"id": rid, "kind": kind, "from": src_id, "to": dst_id}
        if label:
            rel["label"] = label
        relationships.append(rel)

    def ensure_service(svc: str) -> str:
        sid = f"service:{svc}"
        if sid not in entities:
            layer = "server" if svc.startswith("server::") else "core"
            ent = {
                "kind": "service",
                "label": service_label(svc),
                "data": {"layer": layer},
            }
            ev = service_evidence(svc)
            if ev:
                ent["evidence"] = ev
            entities[sid] = ent
        return sid

    core_mods = parse_core_modules()

    # 1. MCP transport & tools (crates/server/src/mcp.rs)
    mcp_raw = read_text("crates/server/src/mcp.rs")
    if mcp_raw:
        mcp_src = strip_comments(strip_tests(mcp_raw))
        mcp_fns = parse_functions(mcp_src)
        mcp_imports = parse_core_imports(mcp_src)

        entities["transport:mcp"] = {
            "kind": "transport",
            "label": "MCP Streamable HTTP (POST /mcp)",
            "data": {"protocol": "json-rpc", "boundary": "loopback+tailnet"},
            "evidence": [{"kind": "file", "source": "crates/server/src/mcp.rs"}],
        }

        call_arms: dict[str, str] = {}
        if "call" in mcp_fns:
            for keys, expr in parse_match_arms(mcp_fns["call"], r"match\s+name\b"):
                for k in keys:
                    call_arms[k] = expr

        for tool in parse_mcp_tools(mcp_src):
            tid = f"mcp:{tool['name']}"
            entities[tid] = {
                "kind": "mcp-tool",
                "label": tool["name"],
                "data": {
                    "access": tool["access"],
                    "signature": tool["signature"],
                },
                "evidence": [{"kind": "file", "source": "crates/server/src/mcp.rs"}],
            }
            add_rel("exposes", "transport:mcp", tid)

            if tool["name"] in call_arms:
                svcs = detect_services(
                    call_arms[tool["name"]], mcp_fns, mcp_imports, core_mods, depth=2
                )
                for svc in sorted(svcs):
                    sid = ensure_service(svc)
                    add_rel("calls", tid, sid)

    # 2. Remote control-plane HTTP API (crates/server/src/api.rs)
    api_raw = read_text("crates/server/src/api.rs")
    if api_raw:
        api_src = strip_comments(strip_tests(api_raw))
        api_fns = parse_functions(api_src)
        api_imports = parse_core_imports(api_src)

        entities["transport:http-api"] = {
            "kind": "transport",
            "label": "Remote Control-Plane HTTP API",
            "data": {"protocol": "http+ndjson", "boundary": "loopback+tailnet"},
            "evidence": [{"kind": "file", "source": "crates/server/src/api.rs"}],
        }

        if "route_snapshot" in api_fns:
            eid = "http:GET /api/snapshot"
            entities[eid] = {
                "kind": "http-endpoint",
                "label": "GET /api/snapshot",
                "data": {"method": "GET", "path": "/api/snapshot"},
                "evidence": [{"kind": "file", "source": "crates/server/src/api.rs"}],
            }
            add_rel("exposes", "transport:http-api", eid)
            for svc in sorted(
                detect_services(api_fns["route_snapshot"], api_fns, api_imports, core_mods)
            ):
                add_rel("calls", eid, ensure_service(svc))

        if "subscribe" in api_fns:
            eid = "http:GET /api/subscribe"
            entities[eid] = {
                "kind": "http-endpoint",
                "label": "GET /api/subscribe",
                "data": {"method": "GET", "path": "/api/subscribe", "streaming": "ndjson"},
                "evidence": [{"kind": "file", "source": "crates/server/src/api.rs"}],
            }
            add_rel("exposes", "transport:http-api", eid)
            for svc in sorted(
                detect_services(api_fns["subscribe"], api_fns, api_imports, core_mods)
            ):
                add_rel("calls", eid, ensure_service(svc))

        if "route_rpc" in api_fns and "dispatch" in api_fns:
            rpc_ep = "http:POST /api/rpc"
            entities[rpc_ep] = {
                "kind": "http-endpoint",
                "label": "POST /api/rpc",
                "data": {"method": "POST", "path": "/api/rpc"},
                "evidence": [{"kind": "file", "source": "crates/server/src/api.rs"}],
            }
            add_rel("exposes", "transport:http-api", rpc_ep)

            # Parse sub-arms in rpc_action so grouped commands get accurate per-command services
            action_arms: dict[str, str] = {}
            if "rpc_action" in api_fns:
                for keys, expr in parse_match_arms(api_fns["rpc_action"], r"match\s+cmd\b"):
                    for k in keys:
                        action_arms[k] = expr

            for keys, expr in parse_match_arms(api_fns["dispatch"], r"match\s+cmd\b"):
                for cmd in keys:
                    cid = f"rpc:{cmd}"
                    entities[cid] = {
                        "kind": "rpc-command",
                        "label": f"rpc:{cmd}",
                        "data": {"command": cmd},
                        "evidence": [{"kind": "file", "source": "crates/server/src/api.rs"}],
                    }
                    add_rel("dispatches", rpc_ep, cid)
                    target_body = action_arms.get(cmd, expr)
                    svcs = detect_services(target_body, api_fns, api_imports, core_mods, depth=2)
                    for svc in sorted(svcs):
                        add_rel("calls", cid, ensure_service(svc))

    # 3. Local Unix Socket server (crates/server/src/socket.rs)
    sock_raw = read_text("crates/server/src/socket.rs")
    if sock_raw:
        sock_src = strip_comments(strip_tests(sock_raw))
        sock_fns = parse_functions(sock_src)
        sock_imports = parse_core_imports(sock_src)

        entities["transport:unix-socket"] = {
            "kind": "transport",
            "label": "Local Unix Socket",
            "data": {"protocol": "ndjson-unix", "boundary": "local-user"},
            "evidence": [{"kind": "file", "source": "crates/server/src/socket.rs"}],
        }

        if "client" in sock_fns:
            for keys, expr in parse_match_arms(sock_fns["client"], r'match\s+req\["cmd"\]\.as_str\(\)'):
                for cmd in keys:
                    sid = f"socket:{cmd}"
                    entities[sid] = {
                        "kind": "socket-command",
                        "label": f"socket:{cmd}",
                        "data": {"command": cmd},
                        "evidence": [{"kind": "file", "source": "crates/server/src/socket.rs"}],
                    }
                    add_rel("exposes", "transport:unix-socket", sid)
                    svcs = detect_services(expr, sock_fns, sock_imports, core_mods, depth=1)
                    for svc in sorted(svcs):
                        add_rel("calls", sid, ensure_service(svc))

    result(schema="architecture/v0", entities=entities, relationships=relationships)


if __name__ == "__main__":
    main()
