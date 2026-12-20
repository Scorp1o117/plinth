"""Local-only references for author-validated packages. No engine loader."""

from contextlib import closing, contextmanager
from hashlib import sha256
import os
from pathlib import Path
import sqlite3
import stat
import sys
import threading

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import author
else:
    from . import author


def inspect_package(raw, expected):
    author.require(type(raw) is bytes and len(raw) <= author.LIMIT
                   and sha256(raw).hexdigest() == expected, "package digest mismatch")
    package = author.decode(raw)
    author.validate(package)
    return package


def stamp(info):
    return (info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns)


def selection_stamp(info):
    # Windows path and handle APIs can report creation and change times
    # respectively as ctime. Compare birth times when available across APIs.
    if os.name == "nt":
        return (*stamp(info)[:4], getattr(info, "st_birthtime_ns", None))
    return stamp(info)


def regular_file(info):
    return (stat.S_ISREG(info.st_mode) and info.st_ino != 0
            and not (getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT))


def reference(engine):
    # Only the user's explicit file choice can initiate a read. Neither a package
    # nor a stored record can redirect this tool to another file.
    path = Path(engine)
    first = path.lstat()
    author.require(path.is_absolute() and regular_file(first),
                   "choose an absolute regular file without a link")
    digest = sha256()
    flags = os.O_RDONLY | getattr(os, "O_BINARY", 0) | getattr(os, "O_NOFOLLOW", 0)
    with os.fdopen(os.open(path, flags | getattr(os, "O_NONBLOCK", 0)), "rb") as stream:
        before = os.fstat(stream.fileno())
        author.require(regular_file(before) and selection_stamp(first) == selection_stamp(before),
                       "engine changed during selection")
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
        # Within each API keep the full stamp, including ctime.
        last = path.lstat()
        author.require(regular_file(last) and stamp(last) == stamp(first)
                       and stamp(os.fstat(stream.fileno())) == stamp(before),
                       "engine changed during hashing")
    return {"path": str(path), "identity": stamp(before), "sha256": digest.hexdigest()}


def location(profile):
    root = Path(profile).resolve(strict=True)
    author.require(root.is_dir(), "choose a private profile directory")
    return root / ".plinth-engine-bindings-v1" / "engine-bindings-v1.sqlite3"


def plan(profile, raw, expected, engine):
    package = inspect_package(raw, expected)
    db = location(profile)
    author.require(db.parent not in Path(engine).resolve(strict=True).parents,
                   "choose a file outside binding storage")
    selected = reference(engine)
    view = {"profile": str(db.parent.parent), "id": package["id"], "version": package["version"],
            "name": package["name"], "sha256": expected, "engine": package["engine"],
            "local": selected, "trust": "external", "support": "unknown"}
    return dict(view, confirmation=sha256(author.encode(view)).hexdigest())


CONFLICT = "binding storage conflict or incomplete transaction; preserve the profile and inspect it"


def owned_id(path, *, directory=False):
    info = path.lstat()
    kind = stat.S_ISDIR(info.st_mode) if directory else (
        stat.S_ISREG(info.st_mode) and info.st_nlink == 1)
    reparse = getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    author.require(kind and not reparse and info.st_ino != 0, CONFLICT)
    if hasattr(os, "getuid"):
        author.require(info.st_uid == os.getuid() and not info.st_mode & 0o022, CONFLICT)
    return info.st_dev, info.st_ino


def prepare_store(db, allow_create):
    # SQLite can recover or remove sidecars even before the first SQL statement.
    # Never point it at the user-facing directory or adopt an existing folder.
    store = db.parent
    marker = store / "owner"
    if os.path.lexists(store.parent / db.name):
        raise author.Invalid(CONFLICT)  # No implicit migration of an earlier DB.
    create = allow_create and not os.path.lexists(store)
    if create:
        store.mkdir(mode=0o700)
        os.close(os.open(db, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600))
    identity = author.encode(["plinth.engine-bindings/v1", str(store),
                              owned_id(store, directory=True), owned_id(db)])
    if create:
        fd = os.open(marker, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        with os.fdopen(fd, "wb") as stream:
            stream.write(identity)
    # Reject *all* extra entries, including dangling links, hot journals and WAL.
    # No cleanup, recovery or SQLite open on ambiguous ownership.
    author.require(set(store.iterdir()) == {db, marker}, CONFLICT)
    owned_id(marker)
    with marker.open("rb") as stream:
        author.require(stream.read(len(identity) + 1) == identity, CONFLICT)
    if not create:
        # Only our rollback-format database may reach SQLite. Opening a WAL
        # database can create auxiliary files even for an initial metadata query.
        with db.open("rb") as stream:
            header = stream.read(72)
        author.require(header.startswith(b"SQLite format 3\0") and header[18:20] == b"\1\1"
                       and header[68:72] == b"PEC1", CONFLICT)
    return create


# Closing a separate header reader can release SQLite's POSIX locks held by
# another thread in this process. Serialize preflight through connection close.
_store_lock = threading.Lock()


@contextmanager
def database(db, mode):
    with _store_lock, transaction(db, mode) as conn:
        yield conn


@contextmanager
def transaction(db, mode):
    create = prepare_store(db, mode == "import")
    access = "ro" if mode == "check" else "rw"
    with closing(sqlite3.connect(db.as_uri() + "?mode=" + access, uri=True)) as conn, conn:
        conn.execute("PRAGMA trusted_schema=OFF")
        if not create:
            author.require(conn.execute("PRAGMA application_id").fetchone() == (0x50454331,),
                           "unrecognized profile database")
        if mode != "check":
            conn.execute("BEGIN IMMEDIATE")
        if create:
            conn.execute("PRAGMA application_id=0x50454331")
            conn.execute("CREATE TABLE packages "
                         "(digest TEXT PRIMARY KEY, raw BLOB NOT NULL, binding BLOB)")
        yield conn


def record(view):
    # Bind even an otherwise identical file choice to this profile and package.
    return author.encode({"local": view["local"], "confirmation": view["confirmation"]})


def bind(profile, raw, expected, engine, confirmation):
    view = plan(profile, raw, expected, engine)
    author.require(confirmation == view["confirmation"], "preview and confirm this selection")
    db = location(view["profile"])
    local = record(view)
    with database(db, "import") as conn:
        row = conn.execute("SELECT raw, binding FROM packages WHERE digest=?", (expected,)).fetchone()
        if row:
            author.require(row[0] == raw, "stored package changed")
            author.require(row[1] is None, "revoke the existing binding first")
            conn.execute("UPDATE packages SET binding=? WHERE digest=?", (local, expected))
        else:
            conn.execute("INSERT INTO packages VALUES (?, ?, ?)", (expected, raw, local))
    return {"bound": True, "sha256": expected, "trust": "external"}


def check(profile, expected, engine):
    db = location(profile)
    with database(db, "check") as conn:
        row = conn.execute("SELECT raw, binding FROM packages WHERE digest=?", (expected,)).fetchone()
    author.require(row is not None and row[1] is not None, "no active binding")
    view = plan(profile, row[0], expected, engine)
    author.require(row[1] == record(view), "binding changed or stale")
    return {"bound": True, "id": view["id"], "version": view["version"],
            "sha256": expected, "trust": "external", "support": "unknown"}


def revoke(profile, expected):
    # Revocation still works if the selected file has disappeared or changed.
    db = location(profile)
    with database(db, "revoke") as conn:
        changed = conn.execute("UPDATE packages SET binding=NULL "
                               "WHERE digest=? AND binding IS NOT NULL", (expected,))
        author.require(changed.rowcount == 1, "no active binding")
    return {"bound": False, "sha256": expected}


def main(args):
    usage = ("usage: binding.py (preview PROFILE SHA256 FILE | "
             "import PROFILE SHA256 FILE --confirm TOKEN | "
             "check PROFILE SHA256 FILE | revoke PROFILE SHA256 --confirm)")
    author.require(len(args) in (4, 6), usage)
    action, profile, expected, choice, *rest = args
    author.require(author.text(expected, "[0-9a-f]{64}"), "expected lowercase SHA-256")
    if action == "preview" and not rest:
        return plan(profile, sys.stdin.buffer.read(author.LIMIT + 1), expected, choice)
    if action == "import" and rest[:1] == ["--confirm"]:
        return bind(profile, sys.stdin.buffer.read(author.LIMIT + 1), expected, choice, rest[1])
    if action == "check" and not rest:
        return check(profile, expected, choice)
    if action == "revoke" and choice == "--confirm" and not rest:
        return revoke(profile, expected)
    raise author.Invalid(usage)


if __name__ == "__main__":
    try:
        sys.stdout.buffer.write(author.encode(main(sys.argv[1:])) + b"\n")
    except author.Invalid as error:
        sys.exit(str(error))
    except (OSError, UnicodeError, sqlite3.Error, RuntimeError):
        sys.exit("check the local file and private profile")
