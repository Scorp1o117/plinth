"""One explicit start attempt for an already bound, still external engine.

The host owns the validated registry definition and the consent UI. Neither a
binding confirmation nor a package is a start request. This module never builds
a command, starts a process, persists approval or changes manifest trust.
"""

from contextlib import ExitStack, contextmanager
from hashlib import sha256
import secrets
import threading

from . import author, binding


def _snapshot(view, definition, files):
    # A host serializes its current Instance at both boundaries. Treat it as
    # identity only. Never interpret paths or extra arguments from the record.
    author.require(type(definition) is bytes and definition, "missing instance definition")
    # Revoke followed by an identical rebind must not revive a pending request.
    # A store edit conservatively asks for fresh consent. The SQLite rollback
    # header change counter also covers filesystems with coarse timestamps.
    db = binding.location(view["profile"])
    # On POSIX even closing a separate descriptor for the database can release
    # SQLite's process locks. Close it only after the transaction has ended.
    stream = files.enter_context(db.open("rb"))
    stream.seek(24)
    counter = stream.read(4)
    author.require(len(counter) == 4, binding.CONFLICT)
    return (view["confirmation"], sha256(definition).hexdigest(),
            binding.stamp(db.stat()), counter)


class FirstLaunch:
    """One pending request per host session. Drop it to cancel."""

    def __init__(self):
        self._lock = threading.Lock()
        self._pending = None

    def request(self, profile, expected, engine, definition):
        with self._lock:
            self._pending = None
            with ExitStack() as files, binding.checked_binding(profile, expected, engine) as view:
                snapshot = _snapshot(view, definition, files)
                token = secrets.token_hex(32)
                self._pending = token, snapshot
                # The returned preview is detached from the saved comparison.
                view.pop("confirmation")
                return dict(view, instance_sha256=snapshot[1], start_confirmation=token)

    @contextmanager
    def confirm(self, token, profile, expected, engine, definition):
        """Consume even on failure. Enter only after an explicit user action.

        Hold the binding read lock only for the checked start handoff. Never
        wait for user input under it. The host must still pin its own executable
        and use start_for on the same definition. No reusable permit is returned.
        """
        with self._lock:
            pending, self._pending = self._pending, None
        author.require(pending is not None and type(token) is str and token.isascii()
                       and secrets.compare_digest(token, pending[0]), "confirm this start")
        with ExitStack() as files, binding.checked_binding(profile, expected, engine) as view:
            author.require(_snapshot(view, definition, files) == pending[1],
                           "selection or instance changed; request a new start")
            yield
