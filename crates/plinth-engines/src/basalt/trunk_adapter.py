"""Plinth's trunk adapter for Basalt v0.7.0's own converter (installed as `sitecustomize.py` for the conversion steps).

The SC117 Qwen4-35B-A3B GGUF has `qwen4exp.block_count` 41 and `qwen4exp.nextn_predict_layers` 1: forty trunk layers
(`blk.0` .. `blk.39`) and the next-token (MTP) block `blk.40`, which llama.cpp's converter appended. Basalt v0.7.0's engine
takes `block_count` as the trunk's layer count and refuses a count that is not a multiple of `full_attention_interval` (4):
"the layer count is not whole groups of 4". Its `--gguf` converter keeps `blk.40` in the trunk, so the pack says 41.

This module changes only how the GGUF is *presented* to the pinned converter, in memory, in every Python process of the step
(the interpreter imports `sitecustomize` at start, so the converter's worker processes get it too). Nothing in the pinned
converter files or in the GGUF is touched or copied:

  * `qwen4exp.block_count` becomes the trunk layer count (block_count - nextn_predict_layers) and
    `qwen4exp.nextn_predict_layers` becomes 0;
  * the per-layer `qwen4exp.*` arrays of the old length (`attention.recurrent_layers`, `attention.compress_ratios`) are cut to
    the trunk length;
  * `split.tensors.count` drops by the number of hidden tensors;
  * the tensors `blk.<n>.*` with n >= trunk layers are hidden from the converter and its verifier.

Without the third job the pack has no MTP drafter: the engine runs without one (a pack needs `mtp/dense`, `mtp/dense.index` and
`mtp/experts` to have a drafter, and the converter builds those only from the Hugging Face checkpoint's `mtp.*` tensors).

Second job, only when PLINTH_REQUANT_MAP names the index of Plinth's requantize step (`requant.json`): the down-expert tensors
that step re-encoded into a side file (Q5_K or Q6_K in the file, as Q8_0 or Q5_1 in the side file) are shown to the converter as
tensors of the side file's type at its offsets (`SourceModel.where` maps a tensor name to (file, tensor info, path); only those
entries change). Everything else is read from the GGUF as before. The converter then packs down experts in a format the engine's
device-planned MoE tail reads.

Third job, only when PLINTH_MTP_SHAPE is "<width>,<expert width>,<experts>" (the drafter step of Plinth wrote the next-token layer's
BF16 tensors as the converter's `--mtp-source` directory): the pinned `model_sections.py` has the drafter's sizes of another model
(`MTP_H, MTP_FF, MTP_NE = 2560, 640, 512`) and refuses other expert shapes. This sets the three module constants, in memory, to the
sizes of this model. The converter's Q8_0 and Q2_0 code runs as it is; the worker processes get the same values (they import this
module too).

The trunk part does nothing unless PLINTH_TRUNK_ADAPTER=1 and PLINTH_BASALT_CONVERTER names the converter folder, and only for a file
whose architecture is qwen4exp with nextn_predict_layers > 0 and a block_count that is not whole groups while the trunk is.
"""
from __future__ import annotations

import json
import os
import pathlib
import re
import sys
import types

_ARCH = "qwen4exp"
_INFO: dict = {}


def _hidden(name: str, trunk: int) -> bool:
    m = re.match(r"^blk\.(\d+)\.", name)
    return m is not None and int(m.group(1)) >= trunk


def _shards(path: pathlib.Path) -> list:
    m = re.match(r"^(.*)-(\d+)-of-(\d+)$", path.stem)
    if not m:
        return [path]
    width, total = len(m.group(2)), int(m.group(3))
    return [path.with_name(f"{m.group(1)}-{i:0{width}d}-of-{m.group(3)}{path.suffix}") for i in range(1, total + 1)]


def _install_requant(conv: str) -> None:
    """Shows the tensors of Plinth's requantize step to the converter at the side file's offsets and types."""
    map_path = os.environ.get("PLINTH_REQUANT_MAP")
    if not map_path:
        return
    index = json.loads(pathlib.Path(map_path).read_text(encoding="utf-8"))
    side = pathlib.Path(map_path).parent / index["file"]
    if not side.is_file() or side.stat().st_size != index["file_bytes"]:
        raise RuntimeError(f"the requantize side file {side} is missing or not {index['file_bytes']} bytes")
    import gguf_reader as G
    import model_sections as S

    original = S.SourceModel.__init__

    def patched(self, *args, **kwargs):
        original(self, *args, **kwargs)
        for name, e in index["tensors"].items():
            if name not in self.where:
                continue
            g, t, _ = self.where[name]
            if t.type_name != e["source_type"]:
                raise RuntimeError(f"{name} is {t.type_name} in the GGUF, the requantize step made it from {e['source_type']}")
            if e["offset"] + e["bytes"] > index["file_bytes"]:
                raise RuntimeError(f"{name}: outside the side file")
            info = G.TensorInfo(name, list(t.shape), e["type_id"], e["type_name"], e["offset"])
            self.where[name] = (types.SimpleNamespace(data_start=0, tensors=[], metadata={}, path=side), info, side)

    S.SourceModel.__init__ = patched
    S.SourceModel._plinth_requant = True
    if "multiprocessing" not in sys.modules or sys.modules["multiprocessing"].current_process().name == "MainProcess":
        kinds = sorted({f"{e['source_type']} as {e['type_name']}" for e in index["tensors"].values()})
        sys.stderr.write(f"plinth requant adapter: {len(index['tensors'])} down-expert tensors are re-encoded for the engine ({', '.join(kinds)}) in {side.name}\n")


def _install_mtp_shape() -> None:
    """Sets the drafter sizes of `model_sections` to the model's (PLINTH_MTP_SHAPE = "2048,512,256": width, expert width, experts)."""
    shape = os.environ.get("PLINTH_MTP_SHAPE")
    if not shape:
        return
    h, ff, ne = (int(x) for x in shape.split(","))
    import model_sections as S

    if (S.MTP_H, S.MTP_FF, S.MTP_NE) != (h, ff, ne):
        S.MTP_H, S.MTP_FF, S.MTP_NE = h, ff, ne
    if "multiprocessing" not in sys.modules or sys.modules["multiprocessing"].current_process().name == "MainProcess":
        sys.stderr.write(f"plinth mtp adapter: the drafter is {h} wide, {ne} experts of {ff}\n")


def _install() -> None:
    conv = os.environ.get("PLINTH_BASALT_CONVERTER")
    if not conv:
        return
    if conv not in sys.path:
        sys.path.insert(0, conv)
    _install_requant(conv)
    _install_mtp_shape()
    if os.environ.get("PLINTH_TRUNK_ADAPTER") != "1":
        return
    import gguf_reader as G

    original = G.GGUFFile.__init__

    def info_for(path) -> tuple | None:
        """(old layers, trunk layers, hidden tensors over all shards) or None when the file needs no adapter."""
        shards = _shards(pathlib.Path(path))
        key = str(shards[0])
        if key not in _INFO:
            result = None
            probe = object.__new__(G.GGUFFile)
            original(probe, shards[0])
            md = probe.metadata
            blocks, nextn = md.get(f"{_ARCH}.block_count"), md.get(f"{_ARCH}.nextn_predict_layers")
            interval = md.get(f"{_ARCH}.full_attention_interval", 4)
            if (md.get("general.architecture") == _ARCH and isinstance(blocks, int) and isinstance(nextn, int) and nextn > 0
                    and isinstance(interval, int) and interval > 0 and blocks % interval != 0 and (blocks - nextn) % interval == 0):
                trunk = blocks - nextn
                hidden = sum(1 for t in probe.tensors if _hidden(t.name, trunk))
                for s in shards[1:]:
                    other = object.__new__(G.GGUFFile)
                    original(other, s)
                    hidden += sum(1 for t in other.tensors if _hidden(t.name, trunk))
                result = (blocks, trunk, hidden)
            _INFO[key] = result
        return _INFO[key]

    def patched(self, path):
        original(self, path)
        info = info_for(path)
        if info is None:
            return
        old, trunk, hidden = info
        md = self.metadata
        if f"{_ARCH}.block_count" in md:
            md[f"{_ARCH}.block_count"] = trunk
            md[f"{_ARCH}.nextn_predict_layers"] = 0
            for k, v in list(md.items()):
                if k.startswith(f"{_ARCH}.") and isinstance(v, list) and len(v) == old:
                    md[k] = v[:trunk]
        if isinstance(md.get("split.tensors.count"), int):
            md["split.tensors.count"] = md["split.tensors.count"] - hidden
        self.tensors = [t for t in self.tensors if not _hidden(t.name, trunk)]

    G.GGUFFile.__init__ = patched
    G.GGUFFile._plinth_trunk_adapter = True
    if "multiprocessing" not in sys.modules or sys.modules["multiprocessing"].current_process().name == "MainProcess":
        sys.stderr.write("plinth trunk adapter: installed (a qwen4exp file with next-token layers is shown to the converter without them)\n")


try:
    _install()
except Exception as e:  # never break the interpreter; the split check refuses a pack that is not whole groups
    sys.stderr.write(f"plinth trunk adapter: not installed ({e!r})\n")
    if os.environ.get("PLINTH_REQUANT_MAP") or os.environ.get("PLINTH_MTP_SHAPE"):
        # a conversion without the re-encoded tensors would make a pack the engine refuses, and one without the drafter's sizes
        # fails later in a worker: stop here
        sys.stderr.flush()
        os._exit(97)
