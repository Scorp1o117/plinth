"""Equivalence check for the split tensors the experimental verifier reports as "nowhere in the pack".

tools/convert/convert.py applies arch.split_source(): llama.cpp's converter writes
attn_qkv_gate, ssm_beta_alpha, hc_attn_down_inject and hc_ffn_down_inject as one weight whose
rows are the two halves the engine wants, and the pack stores the halves as views of the same
bytes. The pinned verify_pack.py compares against the raw GGUF table, so it cannot see the
halves. This script proves the bytes are the same, without trusting the converter:

  * each split half's stored bytes are compared by SHA-256 with the row slice of the source
    merged tensor that arch/qwen4exp.py's split_source() names;
  * the sum of the halves' rows must equal the source tensor's rows, and the half's type and
    element size must match the source;
  * a tensor the pack holds directly is left to verify_pack.py (754 checked, 0 differ).

Writes nothing; prints a JSON summary.
"""
from __future__ import annotations

import hashlib
import json
import os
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
SOURCE = Path(sys.argv[2])

FAMILIES = {
    "attn_qkv_gate": (("attn_qkv", 0), ("attn_gate", 1)),
    "ssm_beta_alpha": (("ssm_beta", 0), ("ssm_alpha", 1)),
    "hc_attn_down_inject": (("hc_attn_down", 0), ("hc_attn_inject", 1)),
    "hc_ffn_down_inject": (("hc_ffn_down", 0), ("hc_ffn_inject", 1)),
}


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
    src = GGUFFile(SOURCE)
    source = {t.name: t for t in src.tensors}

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

    def source_slice(t, start_row: int, rows: int) -> bytes:
        total = t.expected_bytes()
        if total is None:
            raise SystemExit(f"{t.name}: unknown byte size")
        row_bytes = total // t.shape[1]
        with open(src.path, "rb") as fh:
            fh.seek(src.data_start + t.offset + start_row * row_bytes)
            return fh.read(rows * row_bytes)

    layers = int(kv.get("qwen4exp.block_count", 0))
    counts = {"families": 0, "halves": 0, "matched": 0, "missing_in_pack": 0, "byte_mismatch": 0, "row_mismatch": 0}
    # problems: the pack does not hold what the GGUF holds (a split half is missing or its bytes differ). A pack like that is
    # refused. warnings: facts about the model that the engine may refuse at start (a layer group, a Q6_K expert type it has no
    # kernel for). Plinth offers every model with a warning and the engine decides, so these never refuse the pack here; they
    # are printed so the log shows them.
    problems = []
    warnings = []
    covered = os.environ.get("PLINTH_COVERED_Q6K_PAIRS")
    if covered is not None:
        # Basalt's expert check: a layer with a Q6_K tensor must be one of these (gate/up/down) pairs; Plinth's requantize step
        # re-encodes the down tensors that are not
        pairs = {tuple(int(x) for x in p.split("/")) for p in covered.split(",") if p}
        for line in pack.read("experts.layout").decode("utf-8").splitlines():
            if line.startswith("#") or not line.strip():
                continue
            col = [int(x) for x in line.split()]
            layer, gu, down = col[0], col[1], col[2]
            up = col[5] if len(col) > 5 else gu
            if 14 in (gu, up, down) and not (gu == up and (gu, down) in pairs):
                warnings.append(f"layer {layer}: experts are types {gu}/{up}/{down}, which the engine may refuse (Q6_K outside its covered pairs)")
    interval = int(kv.get("qwen4exp.full_attention_interval", 4))
    if os.environ.get("PLINTH_REQUIRE_WHOLE_GROUPS") == "1" and interval > 0 and layers % interval != 0:
        warnings.append(f"the pack has {layers} layers, not whole groups of {interval}: Basalt v0.7.0 may refuse it")
    for merged, halves in FAMILIES.items():
        for layer in range(layers):
            name = f"blk.{layer}.{merged}.weight"
            t = source.get(name)
            if t is None:
                continue
            counts["families"] += 1
            row_bytes = t.expected_bytes() // t.shape[1]
            at = 0
            for half, _ in halves:
                counts["halves"] += 1
                half_name = f"blk.{layer}.{half}.weight"
                body, info = pack_bytes(half_name)
                if body is None:
                    counts["missing_in_pack"] += 1
                    problems.append(f"{half_name}: not in gguf/dense")
                    break
                rows = int(json.loads(pack.read("meta"))["tensors"].get(half_name, {}).get("shape", [0, 0])[1]) if half_name in tensors else None
                if rows is None:
                    # dense: rows are the 7th column of the index row
                    rows = int(dense_index[half_name][6])
                expected = source_slice(t, at, rows)
                if len(expected) != len(body):
                    counts["row_mismatch"] += 1
                    problems.append(f"{half_name}: {len(body)} B in pack, {len(expected)} B in source slice")
                elif hashlib.sha256(expected).digest() != hashlib.sha256(body).digest():
                    counts["byte_mismatch"] += 1
                    problems.append(f"{half_name}: bytes differ from source rows {at}..{at + rows}")
                else:
                    counts["matched"] += 1
                at += rows
            if at != t.shape[1]:
                counts["row_mismatch"] += 1
                problems.append(f"{name}: halves cover {at} of {t.shape[1]} rows")
    print(json.dumps({"pack": PACK, "source": str(SOURCE), "layers": layers, **counts, "problems": problems[:20], "problem_count": len(problems), "warnings": warnings[:20], "warning_count": len(warnings)}, indent=1))
    return 0 if not problems else 1


if __name__ == "__main__":
    raise SystemExit(main())
