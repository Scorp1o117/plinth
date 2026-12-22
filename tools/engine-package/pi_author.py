"""Local author entry for a Pi caller: list templates/formats, summarize changes, adapt, preview, export, or cancel.

Reuses the existing author and binding preview functions. It never imports,
binds, starts, uploads, or persists an authorization, and every normal response
says so explicitly.
"""

from hashlib import sha256
from importlib import import_module
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
if __name__ == "__main__":
    sys.path.insert(0, str(ROOT))

author = import_module("tools.engine-package.author")
binding = import_module("tools.engine-package.binding")

ACTIONS = ("describe", "templates", "changes", "preview", "pec", "export", "export-preview", "verify", "cancel")
OVERRIDES = {"id", "version", "name", "executable", "args", "formats"}
BOUNDARY = {"writes_nothing": True, "authorized": False, "executed": False}


def adaptation(overrides):
    """Start from the fixed template and apply only public author fields."""
    author.require(type(overrides) is dict and set(overrides) <= OVERRIDES,
                   "unexpected override field")
    package = author.run("template", b"")
    if "id" in overrides:
        package["id"] = overrides["id"]
        package["engine"]["engine_id"] = overrides["id"]
    for key in ("version", "name"):
        if key in overrides:
            package[key] = overrides[key]
    for key in ("executable", "args", "formats"):
        if key in overrides:
            package["engine"][key] = overrides[key]
    author.validate(package)
    return package


def described(package):
    raw = author.encode(package)
    description = package["engine"]
    return {"package": package, "description": description,
            "package_sha256": sha256(raw).hexdigest(),
            "description_sha256": sha256(author.encode(description)).hexdigest()}


def public_fields(package):
    engine = package["engine"]
    return {"id": package["id"], "version": package["version"],
            "name": package["name"], "executable": engine["executable"],
            "args": engine["args"], "formats": engine["formats"]}


def describe(request):
    author.require(type(request) is dict and set(request) <= {"overrides"},
                   "missing or unexpected fields")
    package = adaptation(request.get("overrides", {}))
    return dict(BOUNDARY, action="describe", **described(package))


def templates(request):
    author.require(type(request) is dict and not request,
                   "missing or unexpected fields")
    package = author.run("template", b"")
    formats = list(author.FORMATS)
    engine = package["engine"]
    slots = [slot[1:-1] for slot in engine["args"][1::2]]
    profile_fields = ["build"] + [key for key in slots if key != "loopback"] + ["format"]
    overrides = public_fields(package)
    entry = {
        "id": package["id"],
        "version": package["version"],
        "name": package["name"],
        "overrides": overrides,
        "formats": formats,
        "declared_formats": list(engine["formats"]),
        "profile_fields": profile_fields,
    }
    result = dict(BOUNDARY, action="templates", templates=[entry], formats=formats)
    author.require(len(author.encode(result)) <= author.LIMIT,
                   "templates exceed 16 KiB")
    return result


def changes(request):
    author.require(type(request) is dict and set(request) <= {"overrides"},
                   "missing or unexpected fields")
    before = public_fields(author.run("template", b""))
    after = public_fields(adaptation(request.get("overrides", {})))
    fields = ("id", "version", "name", "executable", "args", "formats")
    changed_fields = [field for field in fields if before[field] != after[field]]
    format_additions = [fmt for fmt in after["formats"] if fmt not in before["formats"]]
    format_removals = [fmt for fmt in before["formats"] if fmt not in after["formats"]]
    result = dict(BOUNDARY, action="changes", changed_fields=changed_fields,
                  format_additions=format_additions,
                  format_removals=format_removals)
    author.require(len(author.encode(result)) <= author.LIMIT,
                   "changes exceed 16 KiB")
    return result


def pec(request):
    author.require(type(request) is dict and set(request) <= {"overrides"},
                   "missing or unexpected fields")
    package = adaptation(request.get("overrides", {}))
    text = author.encode(package["engine"]).decode("utf-8")
    raw = text.encode("utf-8")
    author.require(len(raw) <= author.LIMIT, "description exceeds 16 KiB")
    return dict(BOUNDARY, action="pec", text=text, bytes=len(raw))


def export(request):
    author.require(type(request) is dict and set(request) <= {"overrides"},
                   "missing or unexpected fields")
    package = adaptation(request.get("overrides", {}))
    # Reuse author.py export: only the validated public package is serialized;
    # local settings are always empty and never accepted from this entry.
    exported = author.run("export", author.encode({"package": package, "local": {}}))
    text = author.encode(exported).decode("utf-8")
    raw = text.encode("utf-8")
    author.require(len(raw) <= author.LIMIT, "package exceeds 16 KiB")
    return dict(BOUNDARY, action="export", text=text, bytes=len(raw))


def export_preview(request):
    author.require(type(request) is dict and set(request) <= {"overrides"},
                   "missing or unexpected fields")
    package = adaptation(request.get("overrides", {}))
    preview = author.run("export-preview", author.encode({"package": package, "local": {}}))
    return dict(BOUNDARY, action="export-preview", **preview)


def verify(request):
    author.fields(request, "package_text")
    author.require(isinstance(request["package_text"], str), "expected package text")
    raw = request["package_text"].encode("utf-8")
    author.require(len(raw) <= author.LIMIT, "input exceeds 16 KiB")
    package = author.decode(raw)
    pec = author.encode(author.validate(package))
    author.require(len(pec) <= author.LIMIT, "PEC description exceeds 16 KiB")
    return dict(BOUNDARY, action="verify", text=pec.decode("utf-8"),
                bytes=len(pec))


def preview(request):
    allowed = {"overrides", "profile", "private_profile", "selected_file"}
    author.require(type(request) is dict and "profile" in request
                   and set(request) <= allowed, "missing or unexpected fields")
    package = adaptation(request.get("overrides", {}))
    view = author.preview(package, request["profile"])
    result = dict(BOUNDARY, action="preview", cancelled=False,
                  preview=view, **described(package))
    paired = ("private_profile" in request) == ("selected_file" in request)
    author.require(paired, "provide both private_profile and selected_file")
    if "private_profile" in request:
        profile, selected = request["private_profile"], request["selected_file"]
        author.require(isinstance(profile, str) and profile
                       and isinstance(selected, str) and selected,
                       "expected private profile and selected file paths")
        # binding.plan resolves the existing private profile directory and
        # reads/hashes only the caller-selected absolute regular file, without
        # opening the store or writing anything.
        result["binding"] = binding.plan(profile, author.encode(package),
                                         result["package_sha256"], selected)
    return result


def cancel():
    return dict(BOUNDARY, action="cancel", cancelled=True)


def run(action, raw):
    author.require(action in ACTIONS, "usage: pi_author.py describe|templates|changes|preview|pec|export|export-preview|verify|cancel")
    if action == "cancel":
        return cancel()
    author.require(len(raw) <= author.LIMIT, "input exceeds 16 KiB")
    request = {} if action in ("describe", "templates", "changes", "pec", "export", "export-preview") and not raw.strip() else author.decode(raw)
    if action == "describe":
        return describe(request)
    if action == "templates":
        return templates(request)
    if action == "changes":
        return changes(request)
    if action == "pec":
        return pec(request)
    if action == "export":
        return export(request)
    if action == "export-preview":
        return export_preview(request)
    if action == "verify":
        return verify(request)
    return preview(request)


if __name__ == "__main__":
    try:
        author.require(len(sys.argv) == 2, "usage: pi_author.py describe|templates|changes|preview|pec|export|export-preview|verify|cancel")
        mode = sys.argv[1]
        data = b"" if mode == "cancel" else sys.stdin.buffer.read(author.LIMIT + 1)
        sys.stdout.buffer.write(author.encode(run(mode, data)) + b"\n")
    except author.Invalid as error:
        print(str(error), file=sys.stderr)
        sys.exit(2)
    except (OSError, UnicodeError, RuntimeError, ValueError, TypeError):
        print("check the local file and private profile", file=sys.stderr)
        sys.exit(2)
