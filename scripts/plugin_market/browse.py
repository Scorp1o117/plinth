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
USAGE = ("usage: browse.py DIR PROFILE FILE [PARAMS_JSON] [--query QUERY] [--format FORMAT] "
         "[--page N] [--page-size N] [--versions | --compare-old OLD_SHARE [--format-diff]] [--json] or "
         "browse.py DIR [PROFILE FILE [PARAMS_JSON]] [--query QUERY] [--format FORMAT] "
         "[--page N] [--page-size N] [--versions | --compare-old OLD_SHARE [--format-diff]] [--json] or "
         "browse.py DIR [PROFILE FILE [PARAMS_JSON]] [--query QUERY] [--format FORMAT] "
         "[--page N] [--page-size N] --pec")


class Unavailable(ValueError):
    """The local catalog, choice, profile or selected file cannot be previewed."""


def entries(market, query=""):
    return [dict(asdict(item), share=item.share) for item in market.search(query)]


def choose(available, line, *, start=1):
    text = (line or "").strip()
    if not text or text.casefold() in ("q", "quit", "cancel"):
        return None
    if text.isdigit():
        index = int(text)
        if not start <= index < start + len(available):
            raise ValueError("package number is not in the available list")
        return available[index - start]["share"]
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


DECLARATION_FIELDS = ("schema", "contract", "engine_id", "executable", "args", "formats")


def public_entry(entry, *, withdrawn=False):
    keys = ("share", "source", "author", "id", "name", "version", "sha256",
            "digest_checked", "verified")
    result = {key: entry.get(key) for key in keys}
    result["withdrawn"] = bool(entry.get("withdrawn", withdrawn))
    return result


def versions_selection(selected, available):
    versions = [public_entry(item) for item in available
                if item.get("author") == selected.get("author")
                and item.get("id") == selected.get("id")]
    return {
        "status": "versions",
        "selection": {
            "share": selected["share"],
            "author": selected["author"],
            "id": selected["id"],
            "name": selected["name"],
            "version": selected["version"],
        },
        "versions": versions,
        "binding_written": False,
    }


def package_bytes(market, record, events):
    if not record.get("withdrawn"):
        return market.fetch(record["share"])[1]
    for action, actor, value, digest in events:
        if action != "submit" or actor != record["author"] or digest != record["sha256"]:
            continue
        raw = value.encode()
        package = author.decode(raw)
        if (package.get("id") == record["id"]
                and package.get("version") == record["version"]
                and package.get("name") == record["name"]):
            return raw
    raise Unavailable("old share package is unavailable for declaration comparison")


def compare_selection(listed_catalog_id, catalog_id, selected, old_listed, old_share,
                      history, events, market):
    author.require(catalog_id == listed_catalog_id,
                   "catalog changed since it was listed; refresh and choose again")
    old = history.get(old_share)
    if old is None:
        raise Unavailable("unknown old share")
    if any(old.get(field) != old_listed.get(field) for field in ENTRY_FIELDS):
        raise Unavailable("old version changed since it was listed; refresh and choose again")
    raw_new = market.fetch(selected["share"])[1]
    raw_old = package_bytes(market, old, events)
    new_pec = author.run("pec", raw_new)
    old_pec = author.run("pec", raw_old)
    changed = {}
    for field in DECLARATION_FIELDS:
        if old_pec.get(field) != new_pec.get(field):
            changed[field] = {"old": old_pec.get(field), "new": new_pec.get(field)}
    return {
        "status": "compared",
        "catalog_id": catalog_id,
        "change": catalog.change_kind(selected["id"], selected["version"],
                                      selected["sha256"], old),
        "old": public_entry(old),
        "new": public_entry(selected, withdrawn=False),
        "declarations": {"old": old_pec, "new": new_pec, "changed": changed},
        "author_authenticated": False,
        "binding_written": False,
        "old_binding_retained": True,
    }


def format_diff(result):
    old_decl = result["declarations"]["old"]
    new_decl = result["declarations"]["new"]
    old_formats = list(old_decl.get("formats", []))
    new_formats = list(new_decl.get("formats", []))
    added = [value for value in new_formats if value not in old_formats]
    removed = [value for value in old_formats if value not in new_formats]
    return {
        "direction": "old->new",
        "old_share": result["old"]["share"],
        "new_share": result["new"]["share"],
        "old_formats": old_formats,
        "new_formats": new_formats,
        "added": added,
        "removed": removed,
        "changed": bool(added or removed),
        "old_unknown": not old_formats,
        "new_unknown": not new_formats,
        "declaration_only": True,
        "runtime_tested": False,
        "unlisted_unknown": True,
    }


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


def render_versions(result):
    selection = result["selection"]
    lines = [
        f"Selected: {selection['share']} ({selection['name']})",
        "Active versions with the same author and plugin id "
        f"(use an exact share with --compare-old):",
    ]
    for item in result["versions"]:
        lines.append(f"  version {item['version']}: {item['share']} "
                     f"(source: {item['source']})")
    lines.append("Listing only: no version was auto-selected for comparison; "
                 "no binding, comparison or consent token was written.")
    return "\n".join(lines) + "\n"


def render_format_diff(diff):
    return [
        "Format declarations (old -> new; declaration only, not runtime-tested):",
        f"  old ({diff['old_share']}): {diff['old_formats']!r} "
        f"(empty declaration unknown: {'yes' if diff['old_unknown'] else 'no'})",
        f"  new ({diff['new_share']}): {diff['new_formats']!r} "
        f"(empty declaration unknown: {'yes' if diff['new_unknown'] else 'no'})",
        f"  added: {diff['added']!r}",
        f"  removed: {diff['removed']!r}",
        f"  changed: {'yes' if diff['changed'] else 'no'}",
        "  note: unlisted or empty declarations remain unknown; "
        "declarations do not prove runtime support.",
    ]


def render_compare(result):
    old = result["old"]
    new = result["new"]
    declarations = result["declarations"]
    lines = [
        f"Comparison: {result['change']}",
        f"Old: {old['share']} (source: {old['source']}, version: {old['version']}, "
        f"withdrawn: {'yes' if old['withdrawn'] else 'no'})",
        f"New: {new['share']} (source: {new['source']}, version: {new['version']})",
        "Declarations:",
    ]
    if declarations["changed"]:
        for field, values in declarations["changed"].items():
            lines.append(f"  {field}: {values['old']!r} -> {values['new']!r}")
    else:
        lines.append("  (no public declaration changes)")
    if "format_diff" in result:
        lines.extend(render_format_diff(result["format_diff"]))
    lines.append("No binding, authorization, installation, rollback, or consent token was issued.")
    return "\n".join(lines) + "\n"


def split_compare(args):
    compare_old = None
    rest = []
    index = 0
    while index < len(args):
        arg = args[index]
        matched = False
        for prefix in ("--compare-old", "--compare"):
            if arg == prefix:
                if index + 1 >= len(args):
                    raise Unavailable(f"expected an old share after {prefix}")
                value = args[index + 1]
                step = 2
                matched = True
                break
            if arg.startswith(prefix + "="):
                value = arg[len(prefix) + 1:]
                step = 1
                matched = True
                break
        if not matched:
            rest.append(arg)
            index += 1
            continue
        if compare_old is not None:
            raise Unavailable("use --compare-old once")
        if not value:
            raise Unavailable(f"expected an old share after {prefix}")
        compare_old = value
        index += step
    return compare_old, rest


def filter_declared_format(market, available, wanted):
    needle = wanted.casefold()
    matched = []
    for item in available:
        _, raw = market.fetch(item["share"])
        declared = author.run("pec", raw).get("formats", [])
        if any(value.casefold() == needle for value in declared):
            matched.append(item)
    return matched


def split_format(args):
    format_filter = None
    rest = []
    index = 0
    while index < len(args):
        arg = args[index]
        matched = False
        if arg == "--format":
            if index + 1 >= len(args):
                raise Unavailable("expected a declared format after --format")
            value = args[index + 1]
            step = 2
            matched = True
        elif arg.startswith("--format="):
            value = arg[len("--format="):]
            step = 1
            matched = True
        if not matched:
            rest.append(arg)
            index += 1
            continue
        if format_filter is not None:
            raise Unavailable("use --format once")
        if not value:
            raise Unavailable("expected a declared format after --format")
        format_filter = value
        index += step
    return format_filter, rest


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


def split_page(args):
    page = None
    page_size = None
    rest = []
    index = 0
    while index < len(args):
        arg = args[index]
        matched = False
        for prefix in ("--page-size", "--page"):
            if arg == prefix:
                if index + 1 >= len(args):
                    raise Unavailable(f"expected a number after {prefix}")
                value = args[index + 1]
                step = 2
                matched = True
                break
            if arg.startswith(prefix + "="):
                value = arg[len(prefix) + 1:]
                step = 1
                matched = True
                break
        if not matched:
            rest.append(arg)
            index += 1
            continue
        if not (value.isascii() and value.isdigit()) or int(value) < 1:
            name = "page size" if prefix == "--page-size" else "page"
            raise Unavailable(f"{name} must be a positive integer")
        if prefix == "--page-size":
            if page_size is not None:
                raise Unavailable("use --page-size once")
            page_size = int(value)
        else:
            if page is not None:
                raise Unavailable("use --page once")
            page = int(value)
        index += step
    if page is not None and page_size is None:
        raise Unavailable("--page requires --page-size")
    if page is None:
        page = 1
    return page, page_size, rest


def main(args, *, input_stream=None, output_stream=None, error_stream=None):
    args = list(args)
    as_json = "--json" in args
    as_pec = "--pec" in args
    as_versions = "--versions" in args
    as_format_diff = "--format-diff" in args
    args = [arg for arg in args
            if arg not in ("--json", "--pec", "--versions", "--format-diff")]
    query, args = split_query(args)
    format_filter, args = split_format(args)
    page, page_size, args = split_page(args)
    compare_old, args = split_compare(args)
    author.require(not (as_json and as_pec), "choose --json or --pec, not both")
    if as_versions and as_pec:
        raise Unavailable("choose --versions or --pec, not both")
    if as_versions and compare_old is not None:
        raise Unavailable("choose --versions or --compare-old, not both")
    if as_pec and compare_old is not None:
        raise Unavailable("choose --pec or --compare-old, not both")
    if as_format_diff and compare_old is None:
        raise Unavailable("--format-diff requires --compare-old")
    if as_versions or as_pec or compare_old is not None:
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
            history = {} if compare_old is not None else None
            market, _, _ = catalog.restore(root / "catalog", listed_catalog_id, None,
                                           history=history)
            available = entries(market, query)
            if format_filter is not None:
                available = filter_declared_format(market, available, format_filter)
            old_listed = history.get(compare_old) if compare_old is not None else None
            if compare_old is not None and old_listed is None:
                raise Unavailable("unknown old share")
        total = len(available)
        if page_size is None:
            displayed = available
            start_number = 1
            page_line = None
        else:
            pages = max(1, (total + page_size - 1) // page_size)
            if page < 1 or page > pages:
                raise Unavailable(f"page {page} is outside 1-{pages}")
            offset = (page - 1) * page_size
            displayed = available[offset:offset + page_size]
            start_number = offset + 1
            if total:
                end_number = start_number + len(displayed) - 1
                page_line = (f"  page: {page}/{pages} "
                             f"(packages {start_number}-{end_number} of {total})")
            else:
                page_line = "  page: 1/1 (no packages)"
        prompt = err if (as_json or as_pec) else out
        print("Available packages:", file=prompt, flush=True)
        if query.strip():
            print(f"  filter: {query.strip()!r}", file=prompt, flush=True)
        if format_filter is not None:
            print(f"  filter: declared format {format_filter!r} "
                  "(declaration only; unlisted remains unknown, not rejected)",
                  file=prompt, flush=True)
        if page_line is not None:
            print(page_line, file=prompt, flush=True)
        if not displayed:
            print("  (none)", file=prompt, flush=True)
        for index, item in enumerate(displayed, start_number):
            print(f"  {index}. {item['share']} - {item['name']} "
                  f"(source: {item['source']})", file=prompt, flush=True)
        print("Select a package number or share (blank line cancels): ",
              end="", file=prompt, flush=True)
        line = inp.readline()
        choice = choose(displayed, line, start=start_number)
        if choice is None:
            if as_pec:
                return {"status": "cancelled", "binding_written": False}
            result = {"status": "cancelled", "binding_written": False}
        else:
            listed = next(item for item in displayed if item["share"] == choice)
            with catalog.locked(root) as catalog_id:
                history = {}
                market, _, events = catalog.restore(root / "catalog", catalog_id, None,
                                                    history=history)
                current_entries = entries(market)
                selected = revalidate(listed_catalog_id, catalog_id, listed, history,
                                      current_entries)
                if as_pec:
                    if profile is not None:
                        preview_selection(market, choice, profile, engine, params)
                    pec_bytes = public_pec(market, choice)
                elif as_versions:
                    if profile is not None:
                        preview_selection(market, choice, profile, engine, params)
                    result = versions_selection(selected, current_entries)
                elif compare_old is not None:
                    if profile is not None:
                        preview_selection(market, choice, profile, engine, params)
                    result = compare_selection(listed_catalog_id, catalog_id, selected,
                                               old_listed, compare_old, history, events, market)
                    if as_format_diff:
                        result["format_diff"] = format_diff(result)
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
    elif as_versions and result.get("status") == "versions":
        out.write(render_versions(result))
    elif compare_old is not None and result.get("status") == "compared":
        out.write(render_compare(result))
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
