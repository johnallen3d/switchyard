"""Extractor for the "workspace-modules" projection.

Maps Switchyard's multi-crate Rust workspace, internal modules, Rex Lua modules,
and Nix packaging/Home Manager boundary:
  - Crates (from crates/*/Cargo.toml) and their internal dependencies
  - Rust modules (crates/*/src/*.rs) and cross-crate module imports
  - Rex Lua modules (lua/switchyard/*.lua), Lua require() edges, and Rust include_str! embeds
  - Nix package & Home Manager module outputs

Uses only files under request.root (filtered via git ls-files when in-place so
ignored build artifacts like target/ are never scanned).
"""

from __future__ import annotations

import os
import re
import subprocess
from pathlib import Path

from projections import request, result

ROOT = Path(request.root)


def strip_tests(src: str) -> str:
    m = re.search(r"(?m)^\s*#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+", src)
    return src[: m.start()] if m else src


def strip_comments(src: str) -> str:
    return re.sub(r"(?m)//.*$", "", src)


def parse_toml_package_name(text: str) -> str | None:
    in_pkg = False
    for line in text.splitlines():
        s = line.strip()
        if s.startswith("["):
            in_pkg = s == "[package]"
            continue
        if in_pkg:
            m = re.match(r'^name\s*=\s*"([^"]+)"', s)
            if m:
                return m.group(1)
    return None


def parse_toml_deps(text: str) -> list[str]:
    deps: list[str] = []
    in_deps = False
    for line in text.splitlines():
        s = line.strip()
        if s.startswith("["):
            in_deps = s == "[dependencies]"
            continue
        if in_deps and "=" in s and not s.startswith("#"):
            dep = s.split("=", 1)[0].strip().strip('"')
            if dep:
                deps.append(dep)
    return deps


def list_repo_files() -> list[str]:
    """List tracked + untracked non-ignored files in request.root."""
    try:
        out = subprocess.check_output(
            ["git", "-C", str(ROOT), "ls-files", "--cached", "--others", "--exclude-standard"],
            stderr=subprocess.DEVNULL,
            text=True,
        )
        files = [line.strip() for line in out.splitlines() if line.strip()]
        if files:
            return sorted(set(files))
    except (subprocess.CalledProcessError, FileNotFoundError):
        pass

    # Fallback when request.root is an exported snapshot without .git
    collected: list[str] = []
    for base in ("crates", "lua", "nix"):
        bpath = ROOT / base
        if not bpath.is_dir():
            continue
        for dirpath, dirnames, filenames in os.walk(bpath):
            dirnames[:] = [d for d in dirnames if d not in ("target", ".git", "node_modules")]
            for fn in filenames:
                rel = os.path.relpath(os.path.join(dirpath, fn), ROOT)
                collected.append(rel.replace(os.sep, "/"))
    return sorted(set(collected))


def parse_cross_crate_uses(src: str, crate_ident_to_name: dict[str, str]) -> list[tuple[str, str | None]]:
    """Return (target_crate_name, target_module_or_None) referenced via `use` statements."""
    refs: list[tuple[str, str | None]] = []
    clean = strip_comments(strip_tests(src))
    for ident, crate_name in crate_ident_to_name.items():
        # use switchyard_core::foo::...; or use switchyard_core::{a, b};
        for m in re.finditer(rf"use\s+{re.escape(ident)}::([^;]+);", clean, re.DOTALL):
            body = m.group(1).strip()
            if body.startswith("{") and body.endswith("}"):
                for item in body[1:-1].split(","):
                    item = item.strip()
                    if not item:
                        continue
                    mod = item.split("::", 1)[0].split(" as ", 1)[0].strip()
                    if mod and mod[0].islower():
                        refs.append((crate_name, mod))
                    else:
                        refs.append((crate_name, None))
            else:
                mod = body.split("::", 1)[0].split(" as ", 1)[0].strip()
                if mod and mod[0].islower():
                    refs.append((crate_name, mod))
                else:
                    refs.append((crate_name, None))
        # Direct qualified paths `switchyard_core::foo::bar`
        for m in re.finditer(rf"\b{re.escape(ident)}::([a-z][a-z0-9_]*)::", clean):
            refs.append((crate_name, m.group(1)))
    return refs


def main() -> None:
    files = list_repo_files()
    entities: dict[str, dict] = {}
    relationships: list[dict] = []
    rel_seen: set[str] = set()

    def add_rel(kind: str, src_id: str, dst_id: str) -> None:
        if src_id == dst_id:
            return
        rid = f"{kind}:{src_id}->{dst_id}"
        if rid in rel_seen:
            return
        rel_seen.add(rid)
        relationships.append({"id": rid, "kind": kind, "from": src_id, "to": dst_id})

    # 1. Discover Cargo workspace crates
    crate_dirs: dict[str, str] = {}  # crates/<dir> -> package name
    crate_deps: dict[str, list[str]] = {}
    crate_ident_to_name: dict[str, str] = {}

    for rel in files:
        m = re.match(r"^(crates/[^/]+)/Cargo\.toml$", rel)
        if not m:
            continue
        cdir = m.group(1)
        text = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        pkg = parse_toml_package_name(text) or cdir.split("/", 1)[1]
        deps = parse_toml_deps(text)
        crate_dirs[cdir] = pkg
        crate_deps[pkg] = deps
        crate_ident_to_name[pkg.replace("-", "_")] = pkg

        kind = "binary-crate" if (ROOT / cdir / "src" / "main.rs").is_file() else "crate"
        entities[f"crate:{pkg}"] = {
            "kind": kind,
            "label": pkg,
            "data": {"path": cdir},
            "evidence": [{"kind": "file", "source": rel}],
        }

    # Crate -> Crate workspace dependency edges
    workspace_crate_names = set(crate_dirs.values())
    for pkg, deps in sorted(crate_deps.items()):
        for dep in deps:
            if dep in workspace_crate_names:
                add_rel("depends-on", f"crate:{pkg}", f"crate:{dep}")

    # 2. Discover Rust modules inside each crate
    known_mods: set[str] = set()
    mod_files: list[tuple[str, str, str]] = []  # (crate_pkg, mod_name, rel_path)
    for rel in files:
        m = re.match(r"^(crates/[^/]+)/src/([a-zA-Z0-9_]+)\.rs$", rel)
        if not m:
            continue
        cdir, stem = m.group(1), m.group(2)
        if cdir not in crate_dirs:
            continue
        pkg = crate_dirs[cdir]
        if stem in ("lib", "main"):
            mod_files.append((pkg, stem, rel))
            continue
        mid = f"mod:{pkg}::{stem}"
        known_mods.add(mid)
        entities[mid] = {
            "kind": "module",
            "label": f"{pkg.removeprefix('switchyard-')}::{stem}",
            "data": {"crate": pkg},
            "evidence": [{"kind": "file", "source": rel}],
        }
        add_rel("contains", f"crate:{pkg}", mid)
        mod_files.append((pkg, stem, rel))

    # 3. Discover Rex Lua modules
    lua_mods: dict[str, str] = {}  # stem -> rel_path
    for rel in files:
        m = re.match(r"^lua/switchyard/([^/]+)\.lua$", rel)
        if not m:
            continue
        stem = m.group(1)
        lua_mods[stem] = rel
        lid = f"lua:{stem}"
        entities[lid] = {
            "kind": "lua-module",
            "label": f"lua/{stem}.lua",
            "data": {"runtime": "rex"},
            "evidence": [{"kind": "file", "source": rel}],
        }

    # Lua require("switchyard.<mod>") and CLI invocations
    for stem, rel in sorted(lua_mods.items()):
        text = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        src_id = f"lua:{stem}"
        for rm in re.finditer(r'require\s*\(\s*"switchyard\.([^"]+)"\s*\)', text):
            target = rm.group(1)
            if target in lua_mods:
                add_rel("requires", src_id, f"lua:{target}")
        if "crate:switchyard" in entities and re.search(r'"switchyard\b|\bswitchyard\s+(?:float|task|new)\b', text):
            add_rel("invokes", src_id, "crate:switchyard")

    # 4. Cross-crate module imports and embedded Lua (`include_str!`)
    for pkg, stem, rel in mod_files:
        text = (ROOT / rel).read_text(encoding="utf-8", errors="replace")
        src_id = f"crate:{pkg}" if stem in ("lib", "main") else f"mod:{pkg}::{stem}"

        # Embedded Lua files
        for im in re.finditer(r'include_str!\s*\(\s*"[^"]*lua/switchyard/([^"/]+)\.lua"\s*\)', text):
            lua_stem = im.group(1)
            if lua_stem in lua_mods:
                add_rel("embeds", src_id, f"lua:{lua_stem}")

        # Cross-crate module imports (skip crate-to-crate edges when a specific target module exists)
        for target_crate, target_mod in parse_cross_crate_uses(text, crate_ident_to_name):
            if target_crate == pkg:
                continue
            if target_mod:
                target_mid = f"mod:{target_crate}::{target_mod}"
                if target_mid in known_mods:
                    add_rel("uses", src_id, target_mid)
                    continue
            if f"crate:{target_crate}" in entities and stem not in ("lib", "main"):
                add_rel("uses", src_id, f"crate:{target_crate}")

    # 5. Nix package & Home Manager module
    if "nix/package.nix" in files:
        entities["nix:package"] = {
            "kind": "nix-module",
            "label": "nix/package.nix",
            "data": {"role": "package"},
            "evidence": [{"kind": "file", "source": "nix/package.nix"}],
        }
        if "crate:switchyard" in entities:
            add_rel("builds", "nix:package", "crate:switchyard")

    if "nix/module.nix" in files:
        entities["nix:home-manager"] = {
            "kind": "nix-module",
            "label": "nix/module.nix (Home Manager)",
            "data": {"role": "home-manager"},
            "evidence": [{"kind": "file", "source": "nix/module.nix"}],
        }
        if "nix:package" in entities:
            add_rel("packages", "nix:home-manager", "nix:package")
        if "lua:init" in entities:
            add_rel("installs", "nix:home-manager", "lua:init")
        if "crate:switchyard-server" in entities:
            add_rel("configures", "nix:home-manager", "crate:switchyard-server")

    result(schema="graph/v0", entities=entities, relationships=relationships)


if __name__ == "__main__":
    main()
