"""Q5_K down experts -> Q8_0 or Q5_1: relative error and bytes on the real SC117 tensors.

    python measure.py <first GGUF shard> "<library>/engines/basalt/v0.7.1-cuda13/converter"

Writes measure.json (per tensor) and rows.jsonl (one line per tensor) next to itself.

Transcribes ggml's reference code from the pinned Basalt v0.7.1 tree
(src/kernels/cpu/ggml/ggml_quants.c: dequantize_row_q5_K, dequantize_row_q6_K,
quantize_row_q8_0_ref, quantize_row_q5_1_ref). Cross-checks the Q5_K dequantizer
against the official converter's own ggufq.dequantize, and the Q8_0 encoder against
the requantize step's own fixture, whose q8 bytes the Rust test already matches.
"""
import json, struct, sys
import numpy as np

CONV = sys.argv[2] if len(sys.argv) > 2 else r"<library>/engines/basalt/v0.7.1-cuda13/converter"
sys.path.insert(0, CONV)
from gguf_reader import GGUFFile
import ggufq

GG = sys.argv[1] if len(sys.argv) > 1 else r"<models>/SC117/Qwen4-35B-A3B-abliterated-UD-GGUF/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf"
QK_K = 256
Q5K_BYTES = 176
Q6K_BYTES = 210


def get_scale_min_k4(j, q):
    # q: (n, 12) uint8 -> (n,) uint8 pairs; transcribed from ggml
    if j < 4:
        return q[:, j] & 63, q[:, j + 4] & 63
    return (q[:, j + 4] & 0xF) | ((q[:, j - 4] >> 6) << 4), (q[:, j + 4] >> 4) | (q[:, j] >> 6 << 4)


def dequant_q5k(blocks):
    """(n,176) uint8 -> (n,256) float32, exactly as dequantize_row_q5_K."""
    n = blocks.shape[0]
    d = blocks[:, 0:2].view("<f2").astype(np.float32).reshape(n)          # (n,)
    dmin = blocks[:, 2:4].view("<f2").astype(np.float32).reshape(n)
    scales = blocks[:, 4:16]
    qh = blocks[:, 16:48]
    qs = blocks[:, 48:176]
    y = np.empty((n, QK_K), dtype=np.float32)
    for it in range(4):                                                  # j = 0, 64, 128, 192
        u1 = np.uint8(1 << (2 * it))
        u2 = np.uint8(2 << (2 * it))
        sc1, m1 = get_scale_min_k4(2 * it, scales)
        sc2, m2 = get_scale_min_k4(2 * it + 1, scales)
        d1 = (d * sc1.astype(np.float32)).astype(np.float32)
        mm1 = (dmin * m1.astype(np.float32)).astype(np.float32)
        d2 = (d * sc2.astype(np.float32)).astype(np.float32)
        mm2 = (dmin * m2.astype(np.float32)).astype(np.float32)
        ql = qs[:, it * 32:(it + 1) * 32]
        a = ((ql & 0xF) + np.where(qh & u1, 16, 0)).astype(np.float32)
        b = ((ql >> 4) + np.where(qh & u2, 16, 0)).astype(np.float32)
        y[:, it * 64:it * 64 + 32] = (d1[:, None] * a - mm1[:, None]).astype(np.float32)
        y[:, it * 64 + 32:it * 64 + 64] = (d2[:, None] * b - mm2[:, None]).astype(np.float32)
    return y


def dequant_q6k(blocks):
    """(n,210) uint8 -> (n,256) float32, exactly as dequantize_row_q6_K."""
    n = blocks.shape[0]
    d = blocks[:, 208:210].view("<f2").astype(np.float32).reshape(n)
    ql = blocks[:, 0:128]
    qh = blocks[:, 128:192]
    sc = blocks[:, 192:208].view(np.int8)
    y = np.empty((n, QK_K), dtype=np.float32)
    for half in range(2):
        qlh = ql[:, half * 64:half * 64 + 64]
        qhh = qh[:, half * 32:half * 32 + 32]
        sch = sc[:, half * 8:half * 8 + 8]
        o = half * 128
        q1 = ((qlh[:, :32] & 0xF) | (((qhh[:, :32] >> 0) & 3) << 4)).astype(np.int16) - 32
        q2 = ((qlh[:, 32:] & 0xF) | (((qhh[:, :32] >> 2) & 3) << 4)).astype(np.int16) - 32
        q3 = ((qlh[:, :32] >> 4) | (((qhh[:, :32] >> 4) & 3) << 4)).astype(np.int16) - 32
        q4 = ((qlh[:, 32:] >> 4) | (((qhh[:, :32] >> 6) & 3) << 4)).astype(np.int16) - 32
        for is_ in range(2):
            for (qq, off, si) in ((q1, 0, 0), (q2, 32, 2), (q3, 64, 4), (q4, 96, 6)):
                s = sch[:, is_ + si].astype(np.float32)
                dd = (d * s).astype(np.float32)
                y[:, o + is_ * 16 + off:o + is_ * 16 + off + 16] = (dd[:, None] * qq[:, is_ * 16:is_ * 16 + 16].astype(np.float32)).astype(np.float32)
    return y


def f16(x):
    return np.asarray(x, dtype=np.float32).astype(np.float16)


def roundf(x):
    """roundf: half away from zero, on float32."""
    a = np.abs(x)
    r = np.floor(a + np.float32(0.5))
    return np.copysign(r, x).astype(np.float32)


def quant_q8_0(y):
    """(n,256) f32 -> bytes per quantize_row_q8_0_ref; returns (blocks(n*8,34) uint8, back (n,256) f32)."""
    n = y.shape[0]
    x = y.reshape(-1, 32)
    amax = np.abs(x).max(axis=1).astype(np.float32)
    d = (amax / np.float32(127.0)).astype(np.float32)
    idv = np.where(d != 0, np.float32(1.0) / np.where(d != 0, d, np.float32(1.0)), np.float32(0.0)).astype(np.float32)
    q = roundf((x * idv[:, None]).astype(np.float32)).astype(np.int8)
    d16 = f16(d)
    back = (q.astype(np.float32) * d16[:, None].astype(np.float32)).astype(np.float32).reshape(n, QK_K)
    out = np.empty((x.shape[0], 34), dtype=np.uint8)
    out[:, 0:2] = d16.view(np.uint8).reshape(-1, 2)
    out[:, 2:] = q.view(np.uint8)
    return out, back, d, d16.astype(np.float32)


def quant_q5_1(y):
    """(n,256) f32 -> bytes per quantize_row_q5_1_ref; returns (blocks(n*8,24) uint8, back (n,256) f32)."""
    n = y.shape[0]
    x = y.reshape(-1, 32)
    lo = x.min(axis=1).astype(np.float32)
    hi = x.max(axis=1).astype(np.float32)
    d = ((hi - lo) / np.float32(31.0)).astype(np.float32)
    idv = np.where(d != 0, np.float32(1.0) / np.where(d != 0, d, np.float32(1.0)), np.float32(0.0)).astype(np.float32)
    q = ((x - lo[:, None]).astype(np.float32) * idv[:, None]).astype(np.float32)
    qi = np.minimum(np.uint8(31), (q + np.float32(0.5)).astype(np.uint8))
    if qi.max() > 31:
        raise SystemExit("index out of range")
    low = qi[:, :16]
    high = qi[:, 16:]
    qs = (low & 0xF) | ((high & 0xF) << 4)
    qh = np.zeros(x.shape[0], dtype=np.uint32)
    for j in range(16):
        qh |= ((low[:, j].astype(np.uint32) & 0x10) >> 4) << j
        qh |= ((high[:, j].astype(np.uint32) & 0x10) >> 4) << (j + 16)
    d16 = f16(d)
    m16 = f16(lo)
    back = (qi.astype(np.float32) * d16[:, None].astype(np.float32) + m16[:, None].astype(np.float32)).astype(np.float32).reshape(n, QK_K)
    out = np.empty((x.shape[0], 24), dtype=np.uint8)
    out[:, 0:2] = d16.view(np.uint8).reshape(-1, 2)
    out[:, 2:4] = m16.view(np.uint8).reshape(-1, 2)
    out[:, 4:8] = qh.view(np.uint8).reshape(-1, 4)
    out[:, 8:24] = qs
    return out, back, d, d16.astype(np.float32), lo, m16.astype(np.float32)


def check_against_converter():
    """The Q5_K dequantizer against ggufq.dequantize on a few real blocks."""
    g = GGUFFile(GG)
    t = [x for x in g.tensors if x.name == "blk.0.ffn_down_exps.weight"][0]
    off = g.data_start + t.offset
    with open(GG, "rb") as f:
        f.seek(off)
        head = f.read(Q5K_BYTES * 4)
        f.seek(off + Q5K_BYTES * 4096)
        mid = f.read(Q5K_BYTES * 4)
    blocks = head + mid
    n = len(blocks) // Q5K_BYTES
    mine = dequant_q5k(np.frombuffer(blocks, dtype=np.uint8).reshape(n, Q5K_BYTES))
    ref = np.asarray(ggufq.dequantize(np.frombuffer(blocks, dtype=np.uint8).reshape(n, Q5K_BYTES), ggufq.GGMLQuantizationType.Q5_K), dtype=np.float32).reshape(n, QK_K)
    print("q5_K dequant: blocks", n, "bit-equal to ggufq.dequantize:", bool((mine.view(np.uint32) == ref.view(np.uint32)).all()))
    # the existing fixture: our q8 encoder on the fixture floats against the fixture's q8 bytes
    text = open(r"../../../crates/plinth-engines/src/basalt/requant_fixture.txt").read()
    def line(k):
        return bytes.fromhex([l for l in text.split("\n") if l.startswith(k + " ")][0][len(k) + 1:])
    f32 = np.frombuffer(line("f32"), dtype="<f4").reshape(-1, QK_K)
    want = line("q8")
    got, _, _, _ = quant_q8_0(f32)
    print("q8_0 encoder on the existing fixture: bit-equal:", got.tobytes() == want, len(got.tobytes()), len(want))


def measure(name, kind):
    g = GGUFFile(GG)
    t = [x for x in g.tensors if x.name == name][0]
    blk = Q5K_BYTES if kind == "q5k" else Q6K_BYTES
    nblocks = int(np.prod(t.shape)) // QK_K
    src_bytes = nblocks * blk
    q8_bytes = nblocks * 8 * 34
    q51_bytes = nblocks * 8 * 24
    acc = {k: dict(sse=0.0, ssv=0.0, max_steps=0.0, max_vs_bound=0.0, blocks=0) for k in ("q8_0", "q5_1")}
    with open(GG, "rb") as f:
        f.seek(g.data_start + t.offset)
        done = 0
        CH = 1 << 15
        while done < nblocks:
            nb = min(CH, nblocks - done)
            raw = f.read(nb * blk)
            if len(raw) != nb * blk:
                raise SystemExit(f"{name}: short read at {done}")
            blocks = np.frombuffer(raw, dtype=np.uint8).reshape(nb, blk)
            y = dequant_q5k(blocks) if kind == "q5k" else dequant_q6k(blocks)
            for key, fn in (("q8_0", quant_q8_0), ("q5_1", quant_q5_1)):
                out = fn(y)
                back = out[1]
                if key == "q8_0":
                    d_exact, d_used = out[2], out[3]
                    # per-value bound: 0.5 d_exact + 127 |f16(d) - d|
                    bound = (np.float32(0.5) * d_exact + np.float32(127.0) * np.abs(d_used - d_exact)).astype(np.float32)
                    step = d_exact
                else:
                    d_exact, d_used, lo, m16 = out[2], out[3], out[4], out[5]
                    bound = (np.float32(0.5) * d_exact + np.float32(31.0) * np.abs(d_used - d_exact) + np.abs(m16 - lo)).astype(np.float32)
                    step = d_exact
                err = back.astype(np.float64) - y.astype(np.float64)
                a = acc[key]
                a["sse"] += float((err * err).sum())
                a["ssv"] += float((y.astype(np.float64) ** 2).sum())
                a["blocks"] += nb * 8
                rows = np.abs(err).reshape(-1, 32).astype(np.float64)
                pos = step > 0
                if pos.any():
                    a["max_steps"] = max(a["max_steps"], float((rows[pos] / step[pos].astype(np.float64)[:, None]).max()))
                    b = bound[pos].astype(np.float64)[:, None]
                    with np.errstate(divide="ignore", invalid="ignore"):
                        vs = np.where(b > 0, rows[pos] / b, np.where(rows[pos] > 0, np.inf, 0.0))
                    a["max_vs_bound"] = max(a["max_vs_bound"], float(vs.max()))
                if (rows[~pos] > 0).any():
                    a["max_vs_bound"] = np.inf
            done += nb
    res = dict(tensor=name, kind=kind, values=nblocks * QK_K, src_bytes=src_bytes, q8_0_bytes=q8_bytes, q5_1_bytes=q51_bytes)
    for key, a in acc.items():
        res[key] = dict(relative_rms=(a["sse"] / a["ssv"]) ** 0.5, max_error_steps=a["max_steps"], max_error_vs_bound=a["max_vs_bound"], blocks=a["blocks"], sum_sq_error=a["sse"], sum_sq_value=a["ssv"])
        print(f"{name} {key}: rel rms {res[key]['relative_rms']:.6f}  max steps {a['max_steps']:.4f}  vs bound {a['max_vs_bound']:.4f}")
    open('rows.jsonl', 'a').write(json.dumps(res) + '\n')
    return res


def main():
    check_against_converter()
    rows = []
    for layer in range(16):
        rows.append(measure(f"blk.{layer}.ffn_down_exps.weight", "q5k"))
    # one Q6_K layer for context (the step already re-encodes those)
    rows.append(measure("blk.16.ffn_down_exps.weight", "q6k"))
    tot = dict(src=0, q8=0, q51=0, sse8=0.0, sse51=0.0, ssv=0.0)
    for r in rows[:16]:
        tot["src"] += r["src_bytes"]; tot["q8"] += r["q8_0_bytes"]; tot["q51"] += r["q5_1_bytes"]
        tot["sse8"] += r["q8_0"]["sum_sq_error"]; tot["sse51"] += r["q5_1"]["sum_sq_error"]; tot["ssv"] += r["q8_0"]["sum_sq_value"]
    summary = dict(
        layers16=dict(src_bytes=tot["src"], q8_0_bytes=tot["q8"], q5_1_bytes=tot["q51"], q8_0_relative_rms=(tot["sse8"] / tot["ssv"]) ** 0.5,
                      q5_1_relative_rms=(tot["sse51"] / tot["ssv"]) ** 0.5, ratio=(tot["sse51"] / tot["ssv"]) ** 0.5 / ((tot["sse8"] / tot["ssv"]) ** 0.5)),
        q6k_layer16=dict(q8_0_relative_rms=rows[-1]["q8_0"]["relative_rms"], src_bytes=rows[-1]["src_bytes"], q8_0_bytes=rows[-1]["q8_0_bytes"]),
        rows=rows)
    print(json.dumps(summary["layers16"], indent=2))
    json.dump(summary, open("measure.json", "w"), indent=1)
    print("Q8_0 total bytes for the 16 layers:", tot["q8"], "Q5_1:", tot["q51"], "Q5_K:", tot["src"])
    print("pack grows by Q8_0:", tot["q8"] - tot["src"], " Q5_1:", tot["q51"] - tot["src"])


if __name__ == "__main__":
    main()
