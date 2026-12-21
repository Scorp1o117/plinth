"""Read-only interactive browser and pre-import preview for a local private catalog."""

from dataclasses import asdict
from pathlib import Path
import sqlite3
import sys

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from scripts.plugin_market import link, private_catalog as catalog
from scripts.plugin_market.preview import DEMO

author = catalog.author
USAGE = ("usage: browse.py DIR PROFILE FILE [PARAMS_JSON] [--query QUERY] [--json] or "
         "browse.py DIR [PROFILE FILE [PARAMS_JSON]] [--query QUERY] --pec")


class Unavailable(ValueError):
    """The local catalog, choice, profile or selected file cannot be previewed."""


def entries(market, query=""):
    return [dict(asdict(item), share=item.share) for item in market.search(query)]


def choose(available, line):
    text = (line or "").strip()
    if not text or text.casefold() in ("q", "quit", "cancel"):
        return None
    if text.isdigit():
        index = int(text)
        if not 1 <= index <= len(available):
            raise ValueError("package number is not in the available list")
        return available[index - 1]["share"]
    if not any(item["share"] == text for item in available):
        raise ValueError("package is unknown or unavailable in this catalog")
    return text


ENTRY_FIELDS = ("author", "id", "version", "name", "sha256", "source",
                "digest_checked", "verified", "share")


def revalidate(listed_catalog_id, catalog_id, listed, history, available):
    if catalog_id != listed_catalog_id:
        raise Unavailable("catalog changed since it was listed; refresh and choose again")
    share = listed["share"]
    record = history.get(share)
    if record is None:
        raise Unavailable("selection is no longer available; refresh and choose again")
    if record.get("withdrawn"):
        raise Unavailable("selection was withdrawn since it was listed; refresh and choose again")
    current = next((item for item in available if item["share"] == share), None)
    if current is None:
        raise Unavailable("selection is no longer available; refresh and choose again")
    if any(current.get(field) != listed.get(field) for field in ENTRY_FIELDS):
        raise Unavailable("selection changed since it was listed; refresh and choose again")
    return current


def public_pec(market, share):
    _, raw = market.fetch(share)
    encoded = author.encode(author.run("pec", raw))
    author.require(len(encoded) <= author.LIMIT, "PEC description exceeds 16 KiB")
    return encoded


def write_bytes(stream, data):
    buffer = getattr(stream, "buffer", None)
    if buffer is not None:
        buffer.write(data)
        buffer.flush()
    else:
        stream.write(data.decode("utf-8"))


def preview_selection(market, share, profile, engine, params):
    plan = link.plan(market, share, profile, engine, params=params)
    package = plan["package"]
    preview = plan["preview"]
    return {
        "status": "selected",
        "selection": {
            "share": share,
            "author": package["author"],
            "id": package["id"],
            "name": package["name"],
            "version": package["version"],
        },
        "source": package["source"],
        "version": package["version"],
        "permissions": {
            "trust": preview["trust"],
            "verified": package["verified"],
            "digest_checked": package["digest_checked"],
            "execution_authorized": False,
            "installation_authorized": False,
            "network_access": False,
            "trust_written": False,
            "filesystem_permissions_changed": False,
            "binding_written": False,
            "import_requires_separate_confirmation": True,
        },
        "preview": plan,
        "binding_written": False,
    }


def render(result):
    if result["status"] == "cancelled":
        return "Cancelled. No preview was shown; no binding was written.\n"
    plan = result["preview"]
    package = plan["package"]
    preview = plan["preview"]
    permissions = result["permissions"]
    local = plan["local"]
    lines = [
        f"Selected: {result['selection']['share']} ({result['selection']['name']})",
        f"Source: {result['source']}",
        f"Version: {result['version']}",
        "Permissions:",
        f"  trust: {permissions['trust']}",
        f"  verified: {'yes' if permissions['verified'] else 'no'}",
        f"  digest checked: {'yes' if permissions['digest_checked'] else 'no'}",
        f"  execution: {'authorized' if permissions['execution_authorized'] else 'not authorized'}",
        f"  installation: {'authorized' if permissions['installation_authorized'] else 'not performed'}",
        f"  network: {'used' if permissions['network_access'] else 'not used'}",
        f"  trust write: {'yes' if permissions['trust_written'] else 'no'}",
        f"  permission change: {'yes' if permissions['filesystem_permissions_changed'] else 'no'}",
        "Preview before import:",
        f"  package sha256: {package['sha256']}",
        f"  executable: {preview['relativeExecutable']}",
        f"  format: {preview['format']} (declared: {'yes' if preview['declared'] else 'no'})",
        f"  support: {preview['support']}",
    ]
    for parameter in preview["parameters"]:
        lines.append(f"  {parameter['flag']}: {parameter['value']} ({parameter['slot']})")
    lines.extend([
        f"  profile: {plan['profile']}",
        f"  file: {local['path']}",
        f"  file sha256: {local['sha256']}",
        f"  import confirmation: {plan['confirmation']}",
        "No binding was written; a separate explicit confirmation is required before import.",
    ])
    return "\n".join(lines) + "\n"


def split_query(args):
    query = ""
    found = False
    rest = []
    index = 0
    while index < len(args):
        arg = args[index]
        if arg == "--query":
            author.require(index + 1 < len(args), "expected a query after --query")
            author.require(not found, "use --query once")
            query = args[index + 1]
            found = True
            index += 2
        elif arg.startswith("--query="):
            author.require(not found, "use --query once")
            query = arg[len("--query="):]
            found = True
            index += 1
        else:
            rest.append(arg)
            index += 1
    return query, rest


def main(args, *, input_stream=None, output_stream=None, error_stream=None):
    args = list(args)
    as_json = "--json" in args
    as_pec = "--pec" in args
    args = [arg for arg in args if arg not in ("--json", "--pec")]
    query, args = split_query(args)
    author.require(not (as_json and as_pec), "choose --json or --pec, not both")
    if as_pec:
        author.require(len(args) in (1, 3, 4), USAGE)
    else:
        author.require(len(args) in (3, 4), USAGE)
    directory = args[0]
    if len(args) == 1:
        profile = engine = params = None
    else:
        profile, engine = args[1], args[2]
        params = author.decode(args[3].encode()) if len(args) == 4 else DEMO
    root = Path(directory)
    author.require(root.is_absolute(), "choose an absolute private catalog directory")
    inp = input_stream if input_stream is not None else sys.stdin
    out = output_stream if output_stream is not None else sys.stdout
    err = error_stream if error_stream is not None else sys.stderr
    try:
        root_resolved = root.resolve()
        for choice in (profile, engine):
            if choice is not None:
                author.require(not Path(choice).resolve().is_relative_to(root_resolved),
                               "keep profiles and selected files outside the catalog")
        with catalog.locked(root) as listed_catalog_id:
            market, _, _ = catalog.restore(root / "catalog", listed_catalog_id, None)
            available = entries(market, query)
        prompt = err if (as_json or as_pec) else out
        print("Available packages:", file=prompt, flush=True)
        if query.strip():
            print(f"  filter: {query.strip()!r}", file=prompt, flush=True)
        if not available:
            print("  (none)", file=prompt, flush=True)
        for index, item in enumerate(available, 1):
            print(f"  {index}. {item['share']} - {item['name']} "
                  f"(source: {item['source']})", file=prompt, flush=True)
        print("Select a package number or share (blank line cancels): ",
              end="", file=prompt, flush=True)
        line = inp.readline()
        choice = choose(available, line)
        if choice is None:
            if as_pec:
                return {"status": "cancelled", "binding_written": False}
            result = {"status": "cancelled", "binding_written": False}
        else:
            listed = next(item for item in available if item["share"] == choice)
            with catalog.locked(root) as catalog_id:
                history = {}
                market, _, _ = catalog.restore(root / "catalog", catalog_id, None,
                                                history=history)
                revalidate(listed_catalog_id, catalog_id, listed, history, entries(market))
                if as_pec:
                    if profile is not None:
                        preview_selection(market, choice, profile, engine, params)
                    pec_bytes = public_pec(market, choice)
                else:
                    result = preview_selection(market, choice, profile, engine, params)
    except Unavailable:
        raise
    except BlockingIOError:
        raise Unavailable("catalog busy; retry the command") from None
    except ValueError as error:
        raise Unavailable(str(error)) from None
    except (OSError, sqlite3.Error, RuntimeError):
        raise Unavailable("check the local catalog, private profile and selected file") from None
    if as_pec:
        write_bytes(out, pec_bytes)
        return pec_bytes
    if as_json:
        out.write(author.encode(result).decode("utf-8") + "\n")
    else:
        out.write(render(result))
    return result


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except Unavailable as error:
        print(f"unavailable: {error}", file=sys.stderr)
        sys.exit(1)
    except (ValueError, OSError, sqlite3.Error, RuntimeError):
        print("unavailable: check arguments and local inputs", file=sys.stderr)
        sys.exit(1)
