"""Offline engine package authoring. One JSON value on stdin and stdout."""

from hashlib import sha256
import json
import re
import sys
from pathlib import Path

LIMIT = 16 * 1024
FORMATS = ("gguf", "strata_pack", "basalt_pack", "sherpa_onnx")
# Portable authoring subset of contract/custom.rs. Only typed values cross hosts.
FLAGS = {
    "model": ("-m", "--model", "--model-path"),
    "port": ("--port", "--server-port"),
    "loopback": ("--host", "--bind"),
    "context": ("-c", "--ctx-size"),
    "gpu_layers": ("-ngl", "--gpu-layers", "--n-gpu-layers"),
}
SLOTS = {flag: "{" + key + "}" for key, flags in FLAGS.items() for flag in flags}


class Invalid(ValueError):
    pass


def require(ok, message):
    if not ok:
        raise Invalid(message)


def unique(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate JSON field")
        result[key] = value
    return result


def decode(raw):
    require(len(raw) <= LIMIT, "input exceeds 16 KiB")
    try:
        return json.loads(raw.decode("utf-8"), object_pairs_hook=unique,
                          parse_constant=reject_constant)
    except Invalid:
        raise
    except (ValueError, RecursionError):
        raise Invalid("expected UTF-8 JSON") from None


def reject_constant(_):
    raise Invalid("invalid JSON number")


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"),
                      allow_nan=False).encode("utf-8")


def fields(obj, names):
    require(type(obj) is dict and obj.keys() == set(names.split()),
            "missing or unexpected fields")


def text(value, pattern):
    return isinstance(value, str) and re.fullmatch(pattern, value)


def portable(path):
    require(isinstance(path, str) and len(path.encode()) <= 1024,
            "expected build-relative executable")
    for part in path.split("/"):
        stem = part.partition(".")[0].rstrip(" ").upper()
        require(part and len(part.encode()) <= 255 and part[0] not in "- "
                and part[-1] not in ". "
                and all(c.isalnum() or c in " ._-+" for c in part)
                and not re.fullmatch(r"CON|PRN|AUX|NUL|(?:COM|LPT)[0-9¹²³]", stem),
                "use a portable build-relative executable")


def validate(package):
    fields(package, "id version name kind schemaVersion engine")
    require(package["kind"] == "engine" and type(package["schemaVersion"]) is int
            and package["schemaVersion"] == 1, "expected engine package v1")
    require(text(package["id"], r"[a-z0-9][a-z0-9_.-]{0,31}"), "invalid engine id")
    require(text(package["version"], r"(?:0|[1-9][0-9]{0,8})(?:\.(?:0|[1-9][0-9]{0,8})){2}"),
            "use a numeric major.minor.patch package version")
    name = package["name"]
    require(isinstance(name, str) and 1 <= len(name) <= 80 and name == name.strip()
            and all(c.isalnum() or c in " ._-+" for c in name), "invalid public name")
    engine = package["engine"]
    fields(engine, "schema contract engine_id executable args formats")
    require(type(engine["schema"]) is int and engine["schema"] == 1
            and engine["contract"] == "plinth.engine/v1"
            and engine["engine_id"] == package["id"], "check PEC version and matching id")
    portable(engine["executable"])
    formats = engine["formats"]
    require(isinstance(formats, list) and all(f in FORMATS for f in formats)
            and len(set(formats)) == len(formats), "invalid or duplicate PEC format")
    args = engine["args"]
    require(isinstance(args, list) and all(isinstance(a, str) for a in args)
            and len(args) % 2 == 0, "expected flag and placeholder pairs")
    slots = args[1::2]
    require(len(set(slots)) == len(slots) and {"{model}", "{port}"} <= set(slots)
            and all(SLOTS.get(flag) == slot for flag, slot in zip(args[::2], slots)),
            "use distinct typed PEC slots including model and port")
    require(len(encode(package)) <= LIMIT, "package exceeds 16 KiB")
    return engine


def preview(package, profile):
    engine = validate(package)
    args = engine["args"]
    keys = [slot[1:-1] for slot in args[1::2]]
    fields(profile, "build format " + " ".join(k for k in keys if k != "loopback"))
    require(profile["format"] in FORMATS, "unknown PEC format")
    for key in ("build", "model"):
        path = profile[key]
        require(isinstance(path, str) and path.strip() and path.isprintable(),
                "expected local build and model paths")
    for key in ("port", "context", "gpu_layers"):
        if key in profile:
            number = profile[key]
            require(type(number) is int and number >= (0 if key == "gpu_layers" else 1)
                    and (key != "port" or number <= 65535), "invalid local numeric value")
    # Map slots without opening paths, interpreting shell syntax or creating a command.
    values = dict(profile, loopback="127.0.0.1")
    return {"id": package["id"], "build": profile["build"],
            "relativeExecutable": engine["executable"],
            "parameters": [{"flag": flag, "slot": key, "value": values[key]}
                           for flag, key in zip(args[::2], keys)],
            "format": profile["format"], "declared": profile["format"] in engine["formats"],
            "support": "unknown", "trust": "external"}


def export_package(obj):
    # A draft has one private compartment. Never merge it into public fields.
    fields(obj, "package local")
    require(type(obj["local"]) is dict, "expected a local settings object")
    validate(obj["package"])
    return obj["package"]


WINDOWS_RESERVED = frozenset(
    ("CON", "PRN", "AUX", "NUL")
    + tuple(f"COM{index}" for index in range(1, 10))
    + tuple(f"LPT{index}" for index in range(1, 10)))


def export_filename(package):
    name = f"{package['id']}-{package['version']}.json"
    if name.split(".", 1)[0].upper() in WINDOWS_RESERVED:
        name = "engine-" + name
    return name


def export_preview(package):
    raw = encode(package)
    return {"filename": export_filename(package),
            "bytes": len(raw), "sha256": sha256(raw).hexdigest(),
            "package": package}


def run(action, raw):
    if action == "template":
        with Path(__file__).with_name("firefly.json").open("rb") as sample:
            package = decode(sample.read(LIMIT + 1))
        validate(package)
        return package
    obj = decode(raw)
    if action == "preview":
        fields(obj, "package profile")
        return preview(obj["package"], obj["profile"])
    if action == "export":
        return export_package(obj)
    if action == "export-preview":
        return export_preview(export_package(obj))
    if action == "pec":
        return validate(obj)
    if action == "check":
        validate(obj)
        return {"valid": True}
    raise Invalid("unknown action")


if __name__ == "__main__":
    try:
        require(len(sys.argv) == 2 and sys.argv[1] in
                ("template", "check", "export", "export-preview", "preview", "pec"),
                "usage: author.py template|check|export|export-preview|preview|pec")
        mode = sys.argv[1]
        data = b"" if mode == "template" else sys.stdin.buffer.read(LIMIT + 1)
        sys.stdout.buffer.write(encode(run(mode, data)))
    except (Invalid, OSError, UnicodeError) as error:
        print(str(error) if isinstance(error, Invalid) else "invalid text or I/O error",
              file=sys.stderr)
        sys.exit(2)
