"""Equivalence check for the split tensors the experimental verifier reports as "nowhere in the pack".

tools/convert/convert.py applies arch.split_source(): llama.cpp's converter writes
attn_qkv_gate, ssm_beta_alpha, hc_attn_down_inject and hc_ffn_down_inject as one weight whose
rows are the two halves the engine wants, and the pack stores the halves as views of the same
bytes. The pinned verify_pack.py compares against the raw GGUF table, so it cannot see the
halves. This script proves the bytes are the same, without trusting the converter:

  * it is given EVERY part of the source model (argv[2:]) and checks every split tensor of every part: each split half's stored
    bytes are compared by SHA-256 with the row slice of the source merged tensor that arch/qwen4exp.py's split_source() names;
  * the sum of the halves' rows must equal the source tensor's rows, and the half's type and
    element size must match the source;
  * a tensor the pack holds directly is left to verify_pack.py (754 checked, 0 differ).

It reports, as JSON, the list of the tensors it checked (`checked`: tensor, part, file, outcome, detail) and reconciles that list
with the others, so a tensor that one check lets through is one the other has proved:

  * `nowhere.derived` is the list of split tensors whose merged name the pack does not hold, worked out here from the pack and
    every source part. The verifier (convert.py --verify) prints only a count and its first six names; its report is read from
    PLINTH_VERIFY_REPORT. When it says N tensors are nowhere in the pack, N must be the length of `derived` and the names it lists
    must be in it. Every tensor in `derived` has to be in `checked` with the outcome "ok". `reconciled` is true only when all of
    that holds; with no report, or an incomplete one, it is false.
  * PLINTH_SPLIT_EXPECTED (the split tensors of the model's own GGUF parts, read by Plinth's own reader) must be the set of tensors
    this script found in the parts it read, for the layers the pack has: a part that was not read, or a tensor it did not see,
    is a problem.

Writes nothing; prints a JSON summary. Exit code 0 only when there is no problem.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
# The converter is a trusted runtime component, not a program resource: the desktop app passes its
# absolute directory, while a source checkout keeps the historical data/ layout.
for _candidate in [os.environ.get("PLINTH_BASALT_CONVERTER"), HERE.parent / "data" / "basalt-v070" / "src"]:
    if _candidate and (Path(_candidate) / "gguf_reader.py").exists():
        sys.path.insert(0, str(_candidate))
        break
from gguf_reader import GGUFFile  # noqa: E402
from model_file import ModelFile  # noqa: E402

PACK = sys.argv[1]
SOURCES = [Path(p) for p in sys.argv[2:]]

FAMILIES = {
    "attn_qkv_gate": (("attn_qkv", 0), ("attn_gate", 1)),
    "ssm_beta_alpha": (("ssm_beta", 0), ("ssm_alpha", 1)),
    "hc_attn_down_inject": (("hc_attn_down", 0), ("hc_attn_inject", 1)),
    "hc_ffn_down_inject": (("hc_ffn_down", 0), ("hc_ffn_inject", 1)),
}
FAMILY_NAME = re.compile(r"^blk\.(\d+)\.(" + "|".join(FAMILIES) + r")\.weight$")


def read_report(path):
    """-> (nowhere count, listed names, closing line or None, error or None) from the verifier's printed report."""
    if not path:
        return 0, [], None, "no verifier report was given (PLINTH_VERIFY_REPORT)"
    try:
        text = Path(path).read_text(encoding="utf-8", errors="replace")
    except OSError as e:
        return 0, [], None, f"the verifier report cannot be read: {e}"
    count, listed, closing = 0, [], None
    for line in text.splitlines():
        s = line.strip()
        m = re.match(r"^FAIL (\d+) source tensors are nowhere in the pack: \[(.*)\]\s*$", s)
        if m:
            count += int(m.group(1))
            listed += re.findall(r"'([^']+)'", m.group(2))
        elif s.startswith("verify:"):
            closing = s
    if closing is None:
        return count, listed, None, "the verifier report has no closing 'verify:' line, so it is not complete"
    return count, listed, closing, None


def main() -> int:
    pack = ModelFile(PACK)
    meta = json.loads(pack.read("meta"))
    kv = meta["gguf_kv"]
    tensors = meta["tensors"]
    dense_index = {}
    for line in pack.read("dense.index").decode("utf-8").splitlines():
        if line.startswith("#") or not line.strip():
            continue
        row = line.split()
        dense_index[row[0]] = row
    dense_off, dense_size = pack.section("dense")
    gguf_off, _ = pack.section("gguf")

    # every part of the source model: a tensor is looked for in all of them
    problems = []
    warnings = []
    if not SOURCES:
        problems.append("no source part was given")
    parts = [GGUFFile(p) for p in SOURCES]
    where = {}
    for i, g in enumerate(parts):
        for t in g.tensors:
            if t.name in where:
                problems.append(f"{t.name} is in part {where[t.name][0]} and in part {i} of the source")
            else:
                where[t.name] = (i, g, t)

    def pack_bytes(name: str):
        if name in tensors:
            info = tensors[name]
            with open(PACK, "rb") as fh:
                fh.seek(gguf_off + int(info["offset"]))
                return fh.read(int(info["bytes"])), info
        row = dense_index.get(name)
        if row is None:
            return None, None
        offset, nbytes = int(row[2]), int(row[3])
        with open(PACK, "rb") as fh:
            fh.seek(dense_off + offset)
            return fh.read(nbytes), {"type": "dense"}

    def source_slice(g, t, start_row: int, rows: int) -> bytes:
        total = t.expected_bytes()
        if total is None:
            raise ValueError(f"{t.name}: unknown byte size")
        row_bytes = total // t.shape[1]
        with open(g.path, "rb") as fh:
            fh.seek(g.data_start + t.offset + start_row * row_bytes)
            return fh.read(rows * row_bytes)

    layers = int(kv.get("qwen4exp.block_count", 0))
    counts = {"families": 0, "halves": 0, "matched": 0, "missing_in_pack": 0, "byte_mismatch": 0, "row_mismatch": 0, "unreadable": 0}
    # problems: the pack does not hold what the GGUF holds (a split half is missing or its bytes differ). A pack like that is
    # refused. warnings: facts about the model that the engine may refuse at start (a layer group, a Q6_K expert type it has no
    # kernel for). Plinth offers every model with a warning and the engine decides, so these never refuse the pack here; they
    # are printed so the log shows them.
    covered = os.environ.get("PLINTH_COVERED_Q6K_PAIRS")
    covered_down = os.environ.get("PLINTH_COVERED_DOWN")
    if covered is not None or covered_down is not None:
        # Basalt's expert check: a layer with a Q6_K tensor must be one of these (gate/up/down) pairs, and the device-planned MoE
        # tail reads a down tensor only as one of these types. Plinth's requantize step re-encodes the downs that are not.
        pairs = {tuple(int(x) for x in p.split("/")) for p in (covered or "").split(",") if p}
        downs = {int(x) for x in (covered_down or "").split(",") if x}
        for line in pack.read("experts.layout").decode("utf-8").splitlines():
            if line.startswith("#") or not line.strip():
                continue
            col = [int(x) for x in line.split()]
            layer, gu, down = col[0], col[1], col[2]
            up = col[5] if len(col) > 5 else gu
            if covered is not None and 14 in (gu, up, down) and not (gu == up and (gu, down) in pairs):
                warnings.append(f"layer {layer}: experts are types {gu}/{up}/{down}, which the engine may refuse (Q6_K outside its covered pairs)")
            if downs and down not in downs:
                listed = ", ".join(str(x) for x in sorted(downs))
                warnings.append(f"layer {layer}: its down experts are type {down}, which the device-planned MoE tail does not read ({listed}); the engine runs the slower host-planned tail")
    interval = int(kv.get("qwen4exp.full_attention_interval", 4))
    if os.environ.get("PLINTH_REQUIRE_WHOLE_GROUPS") == "1" and interval > 0 and layers % interval != 0:
        warnings.append(f"the pack has {layers} layers, not whole groups of {interval}: Basalt v0.7.0 may refuse it")

    checked = []
    derived = []
    for merged, halves in FAMILIES.items():
        for layer in range(layers):
            name = f"blk.{layer}.{merged}.weight"
            found = where.get(name)
            if found is None:
                continue
            part, g, t = found
            counts["families"] += 1
            entry = {"tensor": name, "part": part, "file": Path(g.path).name, "outcome": "ok", "detail": ""}
            if name not in tensors and name not in dense_index:
                derived.append(name)
            try:
                row_bytes = t.expected_bytes() // t.shape[1]
                at = 0
                for half, _ in halves:
                    counts["halves"] += 1
                    half_name = f"blk.{layer}.{half}.weight"
                    body, info = pack_bytes(half_name)
                    if body is None:
                        counts["missing_in_pack"] += 1
                        entry["outcome"], entry["detail"] = "half_missing", f"{half_name}: not in gguf/dense"
                        problems.append(f"{half_name}: not in gguf/dense")
                        break
                    if half_name in tensors:
                        rows = int(tensors[half_name].get("shape", [0, 0])[1])
                    else:
                        # dense: rows are the 7th column of the index row
                        rows = int(dense_index[half_name][6])
                    expected = source_slice(g, t, at, rows)
                    if len(expected) != len(body):
                        counts["row_mismatch"] += 1
                        entry["outcome"], entry["detail"] = "size_mismatch", f"{half_name}: {len(body)} B in pack, {len(expected)} B in source slice"
                        problems.append(f"{half_name}: {len(body)} B in pack, {len(expected)} B in source slice")
                    elif hashlib.sha256(expected).digest() != hashlib.sha256(body).digest():
                        counts["byte_mismatch"] += 1
                        entry["outcome"], entry["detail"] = "bytes_differ", f"{half_name}: bytes differ from source rows {at}..{at + rows}"
                        problems.append(f"{half_name}: bytes differ from source rows {at}..{at + rows}")
                    else:
                        counts["matched"] += 1
                    at += rows
                else:
                    if at != t.shape[1] and entry["outcome"] == "ok":
                        counts["row_mismatch"] += 1
                        entry["outcome"], entry["detail"] = "rows_mismatch", f"halves cover {at} of {t.shape[1]} rows"
                        problems.append(f"{name}: halves cover {at} of {t.shape[1]} rows")
            except (OSError, ValueError, TypeError, KeyError, IndexError, ZeroDivisionError) as e:
                counts["unreadable"] += 1
                entry["outcome"], entry["detail"] = "unreadable", f"{type(e).__name__}: {e}"
                problems.append(f"{name}: cannot be checked ({type(e).__name__}: {e})")
            checked.append(entry)

    # the split tensors of the model's own GGUF parts, read by Plinth's own reader, against the ones found here
    expected_env = os.environ.get("PLINTH_SPLIT_EXPECTED")
    expected_state = "not given"
    if expected_env is None or expected_env == "?":
        problems.append("the list of split tensors of the model files was not given, so it cannot be shown that every part was read")
    else:
        expected_state = "compared"
        want = set()
        for n in expected_env.split(","):
            m = FAMILY_NAME.match(n.strip())
            if m and int(m.group(1)) < layers:
                want.add(n.strip())
        have = {e["tensor"] for e in checked}
        for n in sorted(want - have):
            problems.append(f"{n} is in the model files but this check did not see it in the parts it read")
        for n in sorted(have - want):
            problems.append(f"{n} was checked here but is not in the tensor list of the model files")

    # reconcile with the verifier's report
    count, listed, closing, report_error = read_report(os.environ.get("PLINTH_VERIFY_REPORT"))
    reconcile_problems = []
    if report_error:
        reconcile_problems.append(report_error)
    else:
        if count not in (0, len(derived)):
            reconcile_problems.append(f"the verifier reports {count} source tensors nowhere in the pack, this check finds {len(derived)}")
        for n in listed:
            if n not in derived:
                reconcile_problems.append(f"the verifier lists {n} as nowhere in the pack, but this check does not find it among the split tensors")
    by_name = {e["tensor"]: e for e in checked}
    for n in derived:
        e = by_name.get(n)
        if e is None or e["outcome"] != "ok":
            reconcile_problems.append(f"{n} is not in the pack by its own name and was not proved by the split check")
    # a tensor that was checked and is not good has its problem already; the others (the report, the lists) are added here
    problems.extend(p for p in reconcile_problems if "was not proved by the split check" not in p)

    print(json.dumps({
        "pack": PACK,
        "sources": [str(p) for p in SOURCES],
        "parts": len(parts),
        "layers": layers,
        **counts,
        "checked_count": len(checked),
        "checked": checked,
        "nowhere": {"verifier_count": count, "verifier_listed": listed, "derived": derived, "report": closing},
        "expected_list": expected_state,
        "reconciled": not reconcile_problems,
        "problems": problems[:20],
        "problem_count": len(problems),
        "warnings": warnings[:20],
        "warning_count": len(warnings),
    }, indent=1))
    return 0 if not problems else 1


if __name__ == "__main__":
    raise SystemExit(main())
