# Plinth's control self-test: what does THIS control tree do with the vision flag, on fixed inputs.
#
# Run as `python -B -c <this script> <control_dir>` with the build's own Python. It imports the control's own modules
# (`serve.qwen4_kind`, `strata_control.qwen4_family`), calls the control's own pure functions on made-up arguments and prints one
# line `PLINTH_CAPS_SELFTEST=<json>`. It starts no engine and no server, opens no network connection (socket connects are refused
# below), and writes nothing: no bytecode, no files. A module or function the tree does not have is "unknown" for that fact, never
# an error. The Rust side (`caps/probe.rs`) reads the line; changing what this script asks means bumping `caps::record::RULES`.
import contextlib
import importlib
import io
import json
import os
import sys

CONTROL_DIR = os.path.abspath(sys.argv[1])
SELF = os.path.abspath(sys.executable)  # a file that exists, used where the control checks that the reader and the picture file are there

sys.dont_write_bytecode = True
sys.path.insert(0, CONTROL_DIR)


def _no_network(*_a, **_k):
    raise OSError("the caps self-test opens no network connection")


try:
    import socket

    socket.socket.connect = _no_network
    socket.socket.connect_ex = _no_network
    socket.create_connection = _no_network
    socket.getaddrinfo = _no_network
except Exception:  # a Python without sockets has nothing to refuse
    pass

FAMILY_MODEL_ARGS = ["--native", "model.gguf", "--vision"]
ALIAS = "plinth-caps-alias"


def load(name):
    try:
        return importlib.import_module(name), None
    except BaseException as e:  # a missing module, a syntax error, an import that needs something else
        return None, "%s: %s" % (type(e).__name__, e)


def fact(state, function, given, output):
    return {"state": state, "function": function, "input": given, "output": output}


def unknown(function, given, why):
    return fact("unknown", function, given, why)


def quiet(fn, *args, **kwargs):
    """Calls `fn` with its printing swallowed; returns (result, None) or (None, 'ExceptionName: text')."""
    sink = io.StringIO()
    try:
        with contextlib.redirect_stdout(sink), contextlib.redirect_stderr(sink):
            return fn(*args, **kwargs), None
    except BaseException as e:
        return None, "%s: %s" % (type(e).__name__, e)


kind, kind_err = load("serve.qwen4_kind")
family, family_err = load("strata_control.qwen4_family")
# the two modules the native-route test (control_native.py) also asks, imported here only so the record's digest covers them (their answers are not used)
load("strata_control.shape_engine")
load("strata_control.engine_component")


def need(module, err, name):
    if module is None:
        return "%s could not be imported (%s)" % (name, err)
    return None


def config(model_name, mmproj):
    """The run config Plinth writes for the GGUF route: the model name and a vision section with a reader and a picture file."""
    return {"model_name": model_name, "backend": "cuda", "vision": {"exe": SELF, "mmproj": mmproj, "model": SELF}}


def family_key():
    tag, builds = family.TAG, family.GGUF_BUILDS
    key = tag + builds[0].lower()
    if family.build_of_model_name(key) != builds[0]:
        raise ValueError("%r is not a model name this control reads as the build %r" % (key, builds[0]))
    return key


def extra_args(cfg, args):
    return kind.extra_args(cfg, list(args), None, announce=False)


def gguf_vision_needs_family_name():
    fn = "serve.qwen4_kind.extra_args"
    given = "base args %s with a vision section; model_name = the family key vs %r" % (" ".join(FAMILY_MODEL_ARGS), ALIAS)
    why = need(kind, kind_err, "serve.qwen4_kind") or need(family, family_err, "strata_control.qwen4_family")
    if why:
        return unknown(fn, given, why)
    if not hasattr(kind, "extra_args"):
        return unknown(fn, given, "serve.qwen4_kind has no extra_args")
    try:
        key = family_key()
    except BaseException as e:
        return unknown(fn, given, "the family key could not be built: %s: %s" % (type(e).__name__, e))
    given = "base args %s with a vision section; model_name = %s vs %s" % (" ".join(FAMILY_MODEL_ARGS), key, ALIAS)
    with_family, err1 = quiet(extra_args, config(key, SELF), FAMILY_MODEL_ARGS)
    with_alias, err2 = quiet(extra_args, config(ALIAS, SELF), FAMILY_MODEL_ARGS)
    if err1 or err2:
        return unknown(fn, given, "extra_args raised: %s" % (err1 or err2))
    kept_family, kept_alias = "--vision" in with_family, "--vision" in with_alias
    out = "--vision kept for the family key: %s; kept for the alias: %s" % (str(kept_family).lower(), str(kept_alias).lower())
    if kept_family and not kept_alias:
        return fact("yes", fn, given, out)
    if kept_family and kept_alias:
        return fact("no", fn, given, out)
    return unknown(fn, given, out + " (this does not show whether the name matters)")


def bare_vision_last():
    fn = "serve.qwen4_kind._without"
    given = '["--a", "--vision", "tok", "--b"], flags ("--vision",)'
    why = need(kind, kind_err, "serve.qwen4_kind")
    if why:
        return unknown(fn, given, why)
    if not hasattr(kind, "_without"):
        return unknown(fn, given, "serve.qwen4_kind has no _without")
    got, err = quiet(kind._without, ["--a", "--vision", "tok", "--b"], ("--vision",))
    if err:
        return unknown(fn, given, "_without raised: %s" % err)
    out = json.dumps(got)
    if got == ["--a", "--b"]:
        return fact("yes", fn, given, out + " (the token after --vision went with it)")
    if got == ["--a", "tok", "--b"]:
        return fact("no", fn, given, out + " (the token after --vision stayed)")
    return unknown(fn, given, out + " (not one of the two answers this test knows)")


def vision_section_fatal():
    fn = "serve.qwen4_kind.extra_args"
    given = "the family key, a vision section whose picture file is not on the disk"
    why = need(kind, kind_err, "serve.qwen4_kind") or need(family, family_err, "strata_control.qwen4_family")
    if why:
        return unknown(fn, given, why)
    if not hasattr(kind, "mmproj_gone") or not hasattr(kind, "extra_args"):
        return unknown(
            fn,
            given,
            "this control has no function that checks a missing picture file (serve.qwen4_kind.mmproj_gone); where it ends the "
            "start is inside the server, which this test does not start",
        )
    try:
        key = family_key()
    except BaseException as e:
        return unknown(fn, given, "the family key could not be built: %s: %s" % (type(e).__name__, e))
    missing = os.path.join(CONTROL_DIR, "plinth-caps-no-such-picture-file.gguf")
    cfg = config(key, missing)
    gone, err = quiet(kind.mmproj_gone, cfg)
    if err or gone is not True:
        return unknown(fn, given, "mmproj_gone said %r%s" % (gone, (" (%s)" % err) if err else ""))
    got, err = quiet(extra_args, cfg, FAMILY_MODEL_ARGS)
    if err:
        return fact("yes", fn, given, "extra_args refused it: %s" % err)
    if "--vision" not in got:
        return fact("no", fn, given, "mmproj_gone is true and extra_args went on without --vision: %s" % json.dumps(got))
    return unknown(fn, given, "extra_args kept --vision for a picture file that is gone: %s" % json.dumps(got))


def imported_files():
    """The .py files of the control tree this run imported, relative to it, with `/`."""
    root = os.path.normcase(CONTROL_DIR)
    # the interpreter's own library is not the control's code, even when the control ships the interpreter inside its folder
    own = [os.path.normcase(os.path.abspath(p)) + os.sep for p in {sys.prefix, sys.base_prefix, sys.exec_prefix}]
    found = []
    for module in list(sys.modules.values()):
        path = getattr(module, "__file__", None)
        if not isinstance(path, str) or not path.endswith(".py"):
            continue
        full = os.path.normcase(os.path.abspath(path))
        if full.startswith(root + os.sep) and not any(full.startswith(p) for p in own):
            found.append(os.path.relpath(os.path.abspath(path), CONTROL_DIR).replace("\\", "/"))
    return sorted(set(found))


report = {
    "python": sys.version.split()[0],
    "modules": {"serve.qwen4_kind": kind_err or "ok", "strata_control.qwen4_family": family_err or "ok"},
    "facts": {
        "gguf_vision_needs_family_name": gguf_vision_needs_family_name(),
        "bare_vision_last": bare_vision_last(),
        "vision_section_fatal": vision_section_fatal(),
    },
}
report["imported"] = imported_files()
sys.stdout.write("\nPLINTH_CAPS_SELFTEST=" + json.dumps(report) + "\n")
