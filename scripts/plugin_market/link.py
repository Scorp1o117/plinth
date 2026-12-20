"""Confirm or revoke a private file reference. Never run the selected file."""

from hashlib import sha256
from importlib import import_module
from pathlib import Path
import sqlite3
import sys

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from scripts.plugin_market.preview import DEMO, author, demo_catalog, resolve_preview

binding = import_module("tools.engine-package.binding")


def _confirmation(view, selection):
    # Keep the binding tool's receipt so bind() rechecks the file once, without
    # a second full read on import. Also pin the acquisition route and parameters.
    digest = sha256(author.encode([view, selection])).hexdigest()
    return f"{selection}.{digest}"


def plan(market, source, profile, engine, *, expected=None, params=DEMO):
    view, raw = resolve_preview(market, source, params, expected=expected)
    choice = binding.plan(profile, raw, view["package"]["sha256"], engine)
    return {**view, "profile": choice["profile"], "local": choice["local"],
            "confirmation": _confirmation(view, choice["confirmation"])}


def confirm_import(market, source, profile, engine, *, confirmation, expected=None, params=DEMO):
    author.require(isinstance(confirmation, str) and confirmation, "confirm the preview first")
    # Resolve again against the live catalog, including offline withdrawal checks.
    view, raw = resolve_preview(market, source, params, expected=expected)
    selection = confirmation.partition(".")[0]
    author.require(confirmation == _confirmation(view, selection),
                   "preview changed, review and confirm again")
    result = binding.bind(profile, raw, view["package"]["sha256"], engine, selection)
    return {**result, "package": view["package"]}


def revoke(profile, digest, *, confirmed=False):
    author.require(confirmed is True, "confirm removal of the local reference")
    author.require(author.text(digest, "[0-9a-fA-F]{64}"), "expected 64 hexadecimal SHA-256 digits")
    return binding.revoke(profile, digest.lower())


def main(args, *, market=None):
    usage = ("usage: link.py (preview|import) PROFILE FILE (SHARE|- SHA256) "
             "[PARAMS_JSON] [--confirm TOKEN] or link.py revoke PROFILE SHA256 --confirm")
    author.require(len(args) >= 4, usage)
    action, profile, engine, source, *rest = args
    if action == "revoke":
        author.require(not rest and source == "--confirm", usage)
        return revoke(profile, engine, confirmed=True)
    author.require(action in ("preview", "import"), usage)
    if action == "import":
        author.require(rest[-2:-1] == ["--confirm"], usage)
        token = rest[-1]
        rest = rest[:-2]
    expected = None
    if source == "-":
        author.require(rest, usage)
        expected = rest.pop(0).lower()
        source = sys.stdin.buffer.read(author.LIMIT + 1)
    author.require(len(rest) <= 1, usage)
    params = author.decode(rest[0].encode()) if rest else DEMO
    if market is None:
        market = demo_catalog()
    if action == "preview":
        return plan(market, source, profile, engine, expected=expected, params=params)
    return confirm_import(market, source, profile, engine, expected=expected, params=params,
                          confirmation=token)


if __name__ == "__main__":
    try:
        sys.stdout.buffer.write(author.encode(main(sys.argv[1:])) + b"\n")
    except (OSError, UnicodeError, sqlite3.Error, RuntimeError):
        sys.exit("check the local file and private profile")
    except ValueError as error:
        sys.exit(str(error))
