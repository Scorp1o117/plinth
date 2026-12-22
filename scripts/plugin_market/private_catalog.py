"""Explicit, local test catalog. Each command opens one private directory."""

from contextlib import contextmanager
from dataclasses import asdict
from hashlib import sha256
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from scripts.plugin_market import link
from scripts.plugin_market.catalog import Account, Catalog

author, binding = link.author, link.binding
CONFLICT = "private catalog conflict or corruption; preserve the directory for inspection"


def identity(path, directory=False):
    result = binding.owned_id(path, directory=directory)
    if os.name == "posix":
        author.require(not path.lstat().st_mode & 0o077, CONFLICT)
    return result


@contextmanager
def locked(root):
    # The marker never moves. Closing its handle releases the OS lock on errors too.
    marker = root / "owner"
    root_id = identity(root, directory=True)
    marker_id = identity(marker)
    with marker.open("r+b") as handle:
        if os.name == "nt":
            import msvcrt
            try:
                msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
            except PermissionError as error:
                # The Windows CRT reports a contested nonblocking lock as EACCES.
                raise BlockingIOError from error
        else:
            import fcntl
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        nonce = handle.read(33)
        author.require(len(nonce) == 32 and identity(marker) == marker_id, CONFLICT)
        yield sha256(author.encode(["plinth.catalog/v1", root_id, marker_id, nonce.hex()])).hexdigest()


def checksum(catalog_id, path, data):
    return sha256(author.encode([catalog_id, identity(path)]) + data).digest()


def file_id(stream):
    info = os.fstat(stream.fileno())
    return info.st_dev, info.st_ino


def save(path, catalog_id, events, *, created=None):
    data = author.encode(events)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as out:
        stage = Path(out.name)
        if created is not None:
            created[stage] = file_id(out)
        out.write(checksum(catalog_id, stage, data) + data)
        out.flush()
        os.fsync(out.fileno())
    # Never publish a partial write. Unexpected leftovers block further access.
    if created is None:
        author.require(events, CONFLICT)
        os.replace(stage, path)
        return
    # A competing snapshot name must survive even inside the private stage.
    author.require(identity(stage) == created[stage], CONFLICT)
    os.link(stage, path)
    created[path] = created[stage]
    check_entries(created)
    stage.unlink()
    del created[stage]


def restore(path, catalog_id, actor, *, history=None):
    author.require(set(path.parent.iterdir()) == {path, path.parent / "owner"}, CONFLICT)
    identity(path)
    saved = path.read_bytes()
    author.require(saved[:32] == checksum(catalog_id, path, saved[32:]), CONFLICT)
    events = json.loads(saved[32:].decode("utf-8"))
    # Rebuild ownership, exact package bytes and tombstones via the original rules.
    names = {event[1] for event in events}
    if actor is not None:
        names.add(actor)
    accounts = {name: Account(name) for name in names}
    market = Catalog(list(accounts.values()), catalog_id=catalog_id)
    for action, name, value, digest in events:
        if action == "submit":
            item = market.submit(accounts[name], value.encode(), digest)
            if history is not None:
                history[item.share] = dict(asdict(item), share=item.share, withdrawn=False)
        else:
            author.require(action == "withdraw" and digest is None, CONFLICT)
            market.withdraw(accounts[name], value)
            if history is not None:
                history[value]["withdrawn"] = True
    return market, accounts.get(actor), events


def check_entries(created):
    # A failed unlink can leave two names for the same snapshot.
    for path, expected in created.items():
        info = path.lstat()
        author.require((info.st_dev, info.st_ino) == expected
                       and info.st_nlink == list(created.values()).count(expected), CONFLICT)


def discard_stage(stage, stage_id, created):
    # Never sweep a directory or adopt a prior attempt.
    while created:
        author.require(identity(stage, directory=True) == stage_id
                       and set(stage.iterdir()) == set(created), CONFLICT)
        check_entries(created)
        path = next(iter(created))
        path.unlink()
        del created[path]
    author.require(identity(stage, directory=True) == stage_id, CONFLICT)
    stage.rmdir()


def initialize(root):
    try:
        binding.check_creation_access()
    except author.Invalid as error:
        raise author.Invalid("cannot create private catalog in this session") from error
    author.require(not os.path.lexists(root), CONFLICT)
    stage = root.with_name(".plinth-catalog-init-" + os.urandom(16).hex())
    stage.mkdir(mode=0o700)
    stage_id = identity(stage, directory=True)
    created = {}
    try:
        owner = stage / "owner"
        fd = os.open(owner, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        with os.fdopen(fd, "wb") as marker:
            created[owner] = file_id(marker)
            marker.write(os.urandom(32))
        snapshot = stage / "catalog"
        with locked(stage) as catalog_id:
            save(snapshot, catalog_id, [], created=created)
            _, _, events = restore(snapshot, catalog_id, None)
            author.require(not events, CONFLICT)
        # Release handles before a Windows rename. Only an exclusive directory
        # rename may commit. Even an empty competing destination must survive.
        author.require(identity(stage, directory=True) == stage_id
                       and set(stage.iterdir()) == set(created)
                       and all(identity(p) == key for p, key in created.items()), CONFLICT)
        binding.publish(stage, root)
    except Exception:
        discard_stage(stage, stage_id, created)
        raise
    return {"catalog_id": catalog_id}


def change_kind(current_id, current_version, current_sha256, target):
    if current_id != target["id"]:
        return "different-id"
    if current_sha256 == target["sha256"]:
        return "same-package"
    if current_version == target["version"]:
        return "same-version-different-digest"
    return "different-version"


def compare(history, catalog_id, profile, engine, digest, share):
    """Describe either direction without guessing version order or issuing consent."""
    author.require(author.text(digest, "[0-9a-fA-F]{64}"), "expected a SHA-256 digest")
    author.require(share in history, "unknown target share")
    current = binding.check(profile, digest.lower(), engine)
    target = history[share]
    # The binding records bytes, not where they were obtained. Even an exact
    # match in this catalog cannot establish the original publisher.
    match = next((item for item in history.values() if item["sha256"] == current["sha256"]), None)
    change = change_kind(current["id"], current["version"], current["sha256"], target)
    return {"catalog_id": catalog_id, "change": change,
            "current": dict(current, source="unknown", catalog_match=match),
            "target": target, "author_authenticated": False,
            "old_binding_retained": True}


def submission_confirmation(catalog_id, actor, digest, item):
    return sha256(author.encode([
        "plinth.catalog-submit/v1",
        catalog_id,
        actor.name,
        digest,
        item.share,
        item.id,
        item.version,
        item.name,
        item.sha256,
        item.source,
        item.digest_checked,
        item.verified,
    ])).hexdigest()


def main(args):
    usage = ("private_catalog.py DIR (init | submit-preview AUTHOR SHA256 | "
             "submit AUTHOR SHA256 [--confirm TOKEN] | withdraw AUTHOR SHARE | "
             "search [QUERY] | fetch SHARE | compare PROFILE FILE SHA256 SHARE | "
             "preview ... | import ...)")
    author.require(len(args) >= 2, usage)
    directory, action, *rest = args
    root = Path(directory)
    author.require(root.is_absolute(), "choose an absolute private catalog directory")
    path = root / "catalog"
    if action == "init":
        author.require(not rest, usage)
        return initialize(root)

    change = action in ("submit", "submit-preview", "withdraw")
    confirmation = None
    if action == "submit-preview":
        author.require(len(rest) == 2, usage)
    elif action == "submit":
        if len(rest) == 4 and rest[2] == "--confirm":
            author.require(bool(rest[3]), "confirm the submission preview first")
            confirmation = rest[3]
        else:
            author.require(len(rest) == 2, usage)
    elif change:
        author.require(len(rest) == 2, usage)
    if action in ("submit", "submit-preview"):
        raw = sys.stdin.buffer.read(author.LIMIT + 1)
        digest = rest[1].lower()
        binding.inspect_package(raw, digest)
    # Hold one lock from the fresh read through binding commit or catalog update.
    with locked(root) as catalog_id:
        history = {} if action == "compare" else None
        market, actor, events = restore(path, catalog_id, rest[0] if change else None,
                                        history=history)
        if action == "search" and len(rest) <= 1:
            return [dict(asdict(item), share=item.share) for item in market.search(*rest)]
        if action == "fetch" and len(rest) == 1:
            return market.fetch(rest[0])[1]
        if action in ("preview", "import", "compare") and len(rest) >= 3:
            for choice in rest[:2]:
                author.require(not Path(choice).resolve().is_relative_to(root.resolve()),
                               "keep profiles and selected files outside the catalog")
            if action == "compare":
                author.require(len(rest) == 4, usage)
                return compare(history, catalog_id, *rest)
            return link.main([action, *rest], market=market)
        if action == "submit-preview":
            item = market.submit(actor, raw, digest)
            token = submission_confirmation(catalog_id, actor, digest, item)
            return dict(asdict(item), share=item.share, status="submission-preview",
                        catalog_id=catalog_id, catalog_written=False, confirmation=token)
        if action == "submit":
            item = market.submit(actor, raw, digest)
            if confirmation is not None:
                expected = submission_confirmation(catalog_id, actor, digest, item)
                author.require(confirmation == expected,
                               "submission preview changed; preview and confirm again")
            events.append([action, actor.name, raw.decode(), digest])
            result = dict(asdict(item), share=item.share)
        elif action == "withdraw":
            market.withdraw(actor, rest[1])
            events.append([action, actor.name, rest[1], None])
            result = {"withdrawn": rest[1]}
        else:
            raise ValueError(usage)
        save(path, catalog_id, events)
        return result


if __name__ == "__main__":
    try:
        result = main(sys.argv[1:])
        sys.stdout.buffer.write(result if isinstance(result, bytes) else author.encode(result) + b"\n")
    except BlockingIOError:
        sys.exit("catalog busy; retry the command")
    except (OSError, UnicodeError, sqlite3.Error, RuntimeError):
        sys.exit(CONFLICT)
    except ValueError as error:
        sys.exit(str(error))
