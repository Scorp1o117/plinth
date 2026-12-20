"""Single-process marketplace simulation. No engine parsing, installation or execution."""

from dataclasses import dataclass, replace
from hashlib import sha256
import json
import re


def _unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate field")
        result[key] = value
    return result


def _invalid_number(_):
    raise ValueError("non-JSON number")


def _component(value):
    # Keep author/id@version unambiguous without interpreting version order.
    return isinstance(value, str) and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._+-]*", value)


@dataclass(frozen=True, slots=True)
class Preview:
    id: str
    version: str
    name: str
    sha256: str
    source: str
    digest_checked: bool
    author: str | None = None
    verified: bool = False

    @property
    def share(self) -> str | None:
        if self.author is not None:
            return f"{self.author}/{self.id}@{self.version}"
        return None


def _inspect(data: bytes, expected: str | None = None) -> Preview:
    if type(data) is not bytes:
        raise ValueError("expected immutable package bytes")
    digest = sha256(data).hexdigest()
    if expected is not None and digest != expected:
        raise ValueError("digest mismatch")
    try:
        doc = json.loads(data.decode("utf-8"), object_pairs_hook=_unique,
                         parse_constant=_invalid_number)
    except (UnicodeError, json.JSONDecodeError, RecursionError) as exc:
        raise ValueError("invalid package JSON") from exc
    if (not isinstance(doc, dict)
            or doc.keys() != {"id", "version", "name", "kind", "schemaVersion", "engine"}
            or doc["kind"] != "engine"
            or type(doc["schemaVersion"]) is not int or doc["schemaVersion"] != 1
            or not isinstance(doc["engine"], dict)
            or not _component(doc["id"]) or not _component(doc["version"])
            or not isinstance(doc["name"], str) or not doc["name"].strip()):
        raise ValueError("invalid package envelope")
    return Preview(doc["id"], doc["version"], doc["name"], digest, "offline", expected is not None)


@dataclass(frozen=True, slots=True, eq=False)
class Account:
    """Mock session issued once per author by the fixture host."""
    name: str


class Catalog:
    """The test harness supplies authenticated authors. Package fields never set ownership."""

    def __init__(self, accounts: list[Account], *, catalog_id=None):
        self.catalog_id = catalog_id
        self._accounts = set(accounts)
        if (any(not _component(a.name) for a in accounts)
                or len({a.name for a in accounts}) != len(accounts)):
            raise ValueError("invalid or duplicate author")
        self._owners = {}
        self._index = {}
        self._packages = {}
        self._withdrawn = set()

    def _author(self, account):
        if account not in self._accounts:
            raise ValueError("unknown account")
        return account.name

    def submit(self, account: Account, data: bytes, expected: str) -> Preview:
        author = self._author(account)
        if not isinstance(expected, str):
            raise ValueError("author and digest required")
        item = replace(_inspect(data, expected), source="catalog", author=author)
        if self._owners.get(item.id, author) != author:
            raise ValueError("different owner")
        if item.share in self._index:
            raise ValueError("version already used")
        self._owners[item.id] = author
        self._index[item.share] = item
        self._packages[item.share] = data
        return item

    def search(self, query="") -> list[Preview]:
        needle = query.strip().casefold()
        return [item for key, item in self._index.items()
                if key not in self._withdrawn
                and (needle in key.casefold() or needle in item.name.casefold())]

    def _active(self, share):
        if share not in self._index or share in self._withdrawn:
            raise ValueError("unknown or withdrawn version")
        return self._index[share]

    def withdraw(self, account: Account, share: str):
        if self._active(share).author != self._author(account):
            raise ValueError("different owner")
        self._withdrawn.add(share)

    def fetch(self, share: str) -> tuple[Preview, bytes]:
        item = self._active(share)
        data = self._packages[share]
        if sha256(data).hexdigest() != item.sha256:
            raise ValueError("digest mismatch")
        return item, data

    def offline(self, data: bytes, expected: str | None = None) -> Preview:
        item = _inspect(data, expected)
        owner = self._owners.get(item.id)
        if owner is None:
            return item
        key = f"{owner}/{item.id}@{item.version}"
        if key not in self._index:
            return item
        if self._active(key).sha256 != item.sha256:
            raise ValueError("digest mismatch")
        return replace(item, author=owner, digest_checked=True)
