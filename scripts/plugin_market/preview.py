"""Preview a pinned share or exact offline bytes with the engine author tool."""

from dataclasses import asdict
from importlib import import_module
from pathlib import Path
import sys

# Isolated script mode excludes the checkout. Resolve only these fixed repo modules.
ROOT = Path(__file__).resolve().parents[2]
if __name__ == "__main__":
    sys.path.insert(0, str(ROOT))

from scripts.plugin_market.catalog import Account, Catalog

author = import_module("tools.engine-package.author")
FIREFLY = ROOT / "tools/engine-package/firefly.json"
FIREFLY_SHA256 = "0158f62eb1f3a003d5d24c978be691bff8c136e31328135272aff00ba3f43e81"
DEMO = {"build": "/demo/build", "model": "/demo/model.gguf", "format": "gguf",
        "port": 9300, "context": 2048, "gpu_layers": 0}


def preview(catalog: Catalog, source: str | bytes, profile: dict, *, expected=None):
    view, _ = resolve_preview(catalog, source, profile, expected=expected)
    return view


def resolve_preview(catalog: Catalog, source: str | bytes, profile: dict, *, expected=None):
    """Resolve once. Only immutable bytes checked by the catalog reach the author."""
    if isinstance(source, str):
        if expected is not None:
            raise ValueError("share uses the catalog digest")
        entry, raw = catalog.fetch(source)
    else:
        if not isinstance(expected, str):
            raise ValueError("offline preview requires an independent SHA-256")
        raw = source
        if len(raw) > author.LIMIT:
            raise ValueError("package exceeds 16 KiB")
        entry = catalog.offline(raw, expected)
    parameters = author.preview(author.decode(raw), profile)
    view = {"package": asdict(entry), "preview": parameters}
    if catalog.catalog_id is not None:
        view["catalog_id"] = catalog.catalog_id
    return view, raw


def demo_catalog():
    alice = Account("alice")
    market = Catalog([alice])
    with FIREFLY.open("rb") as sample:
        market.submit(alice, sample.read(author.LIMIT + 1), FIREFLY_SHA256)
    return market


def main(args):
    usage = "usage: preview.py (AUTHOR/ID@VERSION | - SHA256) [PROFILE_JSON]"
    offline = args[:1] == ["-"]
    required = 2 if offline else 1
    if len(args) not in (required, required + 1):
        raise ValueError(usage)
    profile = author.decode(args[required].encode()) if len(args) > required else DEMO
    market = demo_catalog()
    if offline:
        return preview(market, sys.stdin.buffer.read(author.LIMIT + 1), profile,
                       expected=args[1].lower())
    return preview(market, args[0], profile)


if __name__ == "__main__":
    try:
        sys.stdout.buffer.write(author.encode(main(sys.argv[1:])) + b"\n")
    except (OSError, UnicodeError):
        sys.exit("invalid text or I/O error")
    except ValueError as error:
        sys.exit(str(error))
