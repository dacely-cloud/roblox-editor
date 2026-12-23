#!/usr/bin/env python3
"""Generates crates/roblox-editor-core/src/api_stubs.rs from api-dump.json: every member a script
may reach (Security None, LocalUserSecurity or RobloxScriptSecurity;
properties by their read security) with a typed default, so a member
Roblox editor doesn't implement yet still exists — reads give the default, writes
are kept, calls return the typed empty value, events are connectable signals
nothing fires. The runtime only consults this table after its own lookups
and its security check (security.rs index_hook) pass, so real
implementations always win (src/stubs.rs) and a game script still meets
"lacking capability" on a CoreScript member.

Left out: members tagged NotScriptable, RobloxSecurity and
NotAccessibleSecurity members, and the classes only plugins or Studio
itself reach (names containing Plugin or Studio, and the editor services
below).

    python3 tools/gen_stubs.py            # rewrites crates/roblox-editor-core/src/api_stubs.rs
    python3 tools/gen_stubs.py Full-API-Dump.json
        # first rewrites tools/api-defaults.json from the "Default" values
        # of the Client Tracker's dump (its branch "roblox")
"""
import json
import os
import re
import sys

APP = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DUMP = os.path.join(APP, "api-dump.json")
DEFAULTS = os.path.join(APP, "tools", "api-defaults.json")
OUT = os.path.join(APP, "crates", "roblox-editor-core", "src", "api_stubs.rs")

EDITOR_ONLY = {
    "Selection", "ChangeHistoryService", "ScriptEditorService", "DraggerService",
    "ScriptDocument", "ScriptDebugger", "DebuggerManager", "DebuggerBreakpoint",
    "DebuggerWatch", "MultipleDocumentInterfaceInstance", "Toolbar", "DockWidgetPluginGui",
    "QWidgetPluginGui", "ScriptRegistrationService", "PackageUIService", "TestService",
}

# Typed empty values (Luau expressions Roblox editor's runtime evaluates; "" =
# nothing returned; "@signal" = a connectable signal).
DATATYPE = {
    "Vector3": "Vector3.new()", "Vector2": "Vector2.new()", "CFrame": "CFrame.new()",
    "Color3": "Color3.new()", "UDim": "UDim.new()", "UDim2": "UDim2.new()",
    "BrickColor": 'BrickColor.new("Medium stone grey")', "Rect": "Rect.new()",
    "NumberRange": "NumberRange.new(0)", "NumberSequence": "NumberSequence.new(0)",
    "ColorSequence": "ColorSequence.new(Color3.new())", "Content": "Content.none", "ContentId": '""',
    "Font": 'Font.new("rbxasset://fonts/families/SourceSansPro.json")',
    "Ray": "Ray.new(Vector3.new(), Vector3.new())",
    "Region3": "Region3.new(Vector3.new(), Vector3.new())",
    "PhysicalProperties": "PhysicalProperties.new(Enum.Material.Plastic)",
    "Faces": "Faces.new()", "Axes": "Axes.new()", "Vector3int16": "Vector3int16.new()",
    "Vector2int16": "Vector2int16.new()", "DateTime": "DateTime.now()",
    "RBXScriptSignal": "@signal", "Array": "{}", "Dictionary": "{}", "Map": "{}",
    "Objects": "{}", "Tuple": "", "Variant": "nil", "Function": "nil",
}
PRIMITIVE = {
    "bool": "false", "int": "0", "int64": "0", "float": "0", "double": "0",
    "string": '""', "void": "", "null": "nil",
}


def first_items(dump):
    out = {}
    for e in dump["Enums"]:
        items = e.get("Items") or []
        if not items:
            continue
        zero = next((i for i in items if i.get("Value") == 0), items[0])
        out[e["Name"]] = zero["Name"]
    return out


def default(t, enums):
    if not t:
        return ""
    if isinstance(t, list):  # several return values: the first one's empty value
        return default(t[0], enums) if t else ""
    cat, name = t.get("Category"), t.get("Name")
    if cat == "Primitive":
        return PRIMITIVE.get(name, "nil")
    if cat == "Enum":
        item = enums.get(name)
        return f"Enum.{name}.{item}" if item else "nil"
    if cat == "Class":
        return "nil"
    return DATATYPE.get(name, "nil")


def reachable_class(name):
    return "Plugin" not in name and "Studio" not in name and name not in EDITOR_ONLY


# What game scripts (None) and CoreScripts (LocalUser, RobloxScript) reach.
SCRIPT_SECURITY = {"None", "LocalUserSecurity", "RobloxScriptSecurity"}

# The defaults the Client Tracker's dump cannot say or does not have: the
# Detail & Warp textures a new ParticleEmitter reads (REE
# particle_detail_warp, Studio 0.749 with its beta; the 2D emitter's: the same
# is an estimate).
DETAIL = 'Content.fromUri("rbxassetid://122825750317644")'
WARP = 'Content.fromUri("rbxassetid://109051681185542")'
KNOWN_DEFAULTS = {
    "ParticleEmitter.DetailContent": DETAIL,
    "ParticleEmitter.WarpContent": WARP,
    "ParticleEmitter2D.DetailContent": DETAIL,
    "ParticleEmitter2D.WarpContent": WARP,
}


def sequence(name, numbers, size, value):
    """NumberSequence / ColorSequence of keypoints of `size` numbers, the
    time first and the envelope last."""
    keys = [numbers[i:i + size] for i in range(0, len(numbers), size)]
    if all(k[1:] == keys[0][1:] and k[-1] == "0" for k in keys):
        return f"{name}.new({value(keys[0][1:-1])})"
    tail = (lambda k: f", {k[-1]}") if name == "NumberSequence" else (lambda k: "")
    points = ", ".join(f"{name}Keypoint.new({k[0]}, {value(k[1:-1])}{tail(k)})" for k in keys)
    return f"{name}.new({{ {points} }})"


def published(value_type, text):
    """The Luau expression of a "Default" of the Client Tracker's dump; None
    for the types it is not needed for and what it could not read."""
    cat, name = value_type["Category"], value_type["Name"]
    if text.startswith("__api_dump"):
        return None
    if cat == "Enum":
        return f"Enum.{name}.{text}"
    if name == "string":
        return json.dumps(text, ensure_ascii=False) if text.isprintable() else None
    if name == "bool":
        return text
    if name == "CFrame" and text == "0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1":
        return None
    n = [{"inf": "math.huge", "-inf": "-math.huge"}.get(x.lower(), x) for x in re.split(r"[\s,{}]+", text) if x]
    if name in ("int", "int64", "float", "double"):
        return n[0]
    if name == "NumberSequence":
        return sequence(name, n, 3, lambda k: k[0])
    if name == "ColorSequence":
        return sequence(name, n, 5, lambda k: f"Color3.new({', '.join(k)})")
    if name in ("NumberRange", "Vector2", "Vector3", "Color3", "CFrame", "UDim", "UDim2"):
        return f"{name}.new({', '.join(n)})"
    return None


def read_defaults(path):
    """Rewrites DEFAULTS: every writable property whose published default is
    not its type's empty value."""
    dump = json.load(open(path))
    enums = first_items(dump)
    out = {}
    for c in dump["Classes"]:
        for m in c["Members"]:
            if m["MemberType"] != "Property" or "Default" not in m or "ReadOnly" in (m.get("Tags") or []):
                continue
            d = published(m["ValueType"], m["Default"])
            if d is None or re.fullmatch(r"\w+\.new\((-?0(, )?)*\)", d) or d == default(m["ValueType"], enums):
                continue
            out[f"{c['Name']}.{m['Name']}"] = d
    json.dump(out, open(DEFAULTS, "w"), indent=0, sort_keys=True, ensure_ascii=False)
    print(f"wrote {DEFAULTS}: {len(out)} defaults")


def main():
    if len(sys.argv) > 1:
        read_defaults(sys.argv[1])
    known = {**json.load(open(DEFAULTS)), **KNOWN_DEFAULTS}
    dump = json.load(open(DUMP))
    enums = first_items(dump)
    rows = []
    for c in dump["Classes"]:
        if not reachable_class(c["Name"]):
            continue
        for m in c["Members"]:
            tags = [t for t in (m.get("Tags") or []) if isinstance(t, str)]
            if "NotScriptable" in tags:
                continue
            sec = m["Security"]
            kind = m["MemberType"]
            if kind == "Property":
                if sec["Read"] not in SCRIPT_SECURITY:
                    continue
                read_only = "ReadOnly" in tags or sec["Write"] not in SCRIPT_SECURITY
                d = known.get(f"{c['Name']}.{m['Name']}") or default(m["ValueType"], enums)
            elif kind in ("Function", "Event", "Callback"):
                if sec not in SCRIPT_SECURITY:
                    continue
                read_only = False
                d = default(m.get("ReturnType"), enums) if kind == "Function" else ""
            else:
                continue
            k = {"Property": "Property", "Function": "Function", "Event": "Event", "Callback": "Callback"}[kind]
            rows.append((c["Name"], m["Name"], k, read_only, d))
    lines = [
        "//! GENERATED by tools/gen_stubs.py from api-dump.json — do not edit by hand.",
        "//! Every member a script may reach (Security None, LocalUser, RobloxScript) with a typed",
        "//! default; consulted by crates/roblox-editor-engine/src/stubs.rs only after the runtime's own",
        "//! lookups fail. Each is a stub: it exists, it has no behaviour.",
        "",
        "use crate::api::Kind;",
        "",
        "pub struct Stub {",
        "    pub class: &'static str,",
        "    pub member: &'static str,",
        "    pub kind: Kind,",
        "    pub read_only: bool,",
        "    /// Luau expression of the default / return value (\"\" = none,",
        "    /// \"@signal\" = a connectable signal).",
        "    pub default: &'static str,",
        "}",
        "",
        f"pub static STUBS: [Stub; {len(rows)}] = [",
    ]
    for cls, mem, k, ro, d in rows:
        lines.append(
            f"    Stub {{ class: {json.dumps(cls)}, member: {json.dumps(mem)}, kind: Kind::{k}, "
            f"read_only: {'true' if ro else 'false'}, default: {json.dumps(d)} }},"
        )
    lines.append("];")
    open(OUT, "w").write("\n".join(lines) + "\n")
    counts = {}
    for r in rows:
        counts[r[2]] = counts.get(r[2], 0) + 1
    print(f"wrote {OUT}: {len(rows)} members {counts}")


if __name__ == "__main__":
    main()
