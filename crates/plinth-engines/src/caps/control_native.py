# Plinth's native-route control test: does THIS control tree keep `--vision <file>` for THIS pack, with the view of the engine Plinth gives it?
#
# Run as `python -B -c <this script> <control_dir> <request json>` with the build's own Python. It calls the control's own pure functions
# (`serve.qwen4_kind.extra_args`, `strata_control.qwen4_family.build_of_file`) on the run config and arguments Plinth will write for a start
# of this pack, and prints one line `PLINTH_CAPS_NATIVE=<json>`. It starts no engine and no server, opens no network connection (socket
# connects are refused below) and writes nothing in the control folder. The one thing it may create is a scratch folder in the system's temp
# folder (a copy of the engine's own manifest in the layout the control reads), and only when Plinth's own folder for it does not exist yet
# (a plan that has not started anything); the scratch folder is removed before the script ends. Changing what this script asks means bumping
# `caps::record::RULES`.
#
# The request: {"pack", "vision", "exe", "lib_dirs", "alias", "candidate", "backend", "components", "manifest"}.
import contextlib
import importlib
import io
import json
import os
import shutil
import sys
import tempfile

CONTROL_DIR = os.path.abspath(sys.argv[1])
REQ = json.loads(sys.argv[2])

sys.dont_write_bytecode = True
sys.path.insert(0, CONTROL_DIR)


def _no_network(*_a, **_k):
    raise OSError("the caps native test opens no network connection")


try:
    import socket

    socket.socket.connect = _no_network
    socket.socket.connect_ex = _no_network
    socket.create_connection = _no_network
    socket.getaddrinfo = _no_network
except Exception:
    pass

FN = "serve.qwen4_kind.extra_args"


def load(name):
    try:
        return importlib.import_module(name), None
    except BaseException as e:
        return None, "%s: %s" % (type(e).__name__, e)


def quiet(fn, *args, **kwargs):
    sink = io.StringIO()
    try:
        with contextlib.redirect_stdout(sink), contextlib.redirect_stderr(sink):
            return fn(*args, **kwargs), None
    except BaseException as e:
        return None, "%s: %s" % (type(e).__name__, e)


def imported_files():
    root = os.path.normcase(CONTROL_DIR)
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


def answer(state, given, out, family=None):
    return {"state": state, "function": FN, "input": given, "output": out, "family": family}


def family_of(family, pack, candidate):
    """(name, source): the control's own name for the pack, else Plinth's candidate, else the build word a renamed pack's own family name starts with."""
    builds = tuple(getattr(family, "BUILDS", ()))
    build, err = quiet(family.build_of_file, pack)
    if err is None and build in builds:
        return family.TAG + build.lower(), "the control's own build_of_file"
    if candidate:
        named, err = quiet(family.build_of_model_name, candidate)
        if err is None and named in builds:
            return candidate, "Plinth's own table (the control does not know this file name)"
    # A renamed build (issue #386, e.g. `...-Balanced-v3-abliterated.strata`) is not one of the control's exact MODEL_FILES,
    # but its own file name starts with the control's family tag followed by a build word and a separator. Anchored at the
    # start and checked by the control's own `build_of_model_name`: never a substring match, never a rename requirement.
    tag = str(getattr(family, "TAG", "") or "").lower()
    name = str(pack).replace("\\", "/").rsplit("/", 1)[-1].lower()
    if tag and name.endswith(".strata"):
        for b in builds:
            key = tag + str(b).lower()
            if name == key + ".strata" or name.startswith(key + "-") or name.startswith(key + "_"):
                named, err = quiet(family.build_of_model_name, key)
                if err is None and named in builds:
                    return key, "the file name's build (the control does not know this file name)"
    return None, None


def scratch_view(shape_engine, ec, family, manifest):
    """A components folder in the system's temp folder that holds the engine's manifest where the control looks for it."""
    tmp = tempfile.mkdtemp(prefix="plinth-caps-")
    try:
        with open(manifest, "r", encoding="utf-8-sig") as f:
            version = str(json.load(f).get("version") or "0")
        base = ec.engine_dir(shape_engine.root(family.SHAPE, os.path.join(tmp)))
        target = os.path.join(str(base), version)
        os.makedirs(target)
        shutil.copyfile(manifest, os.path.join(target, "engine-component.json"))
    except BaseException:
        shutil.rmtree(tmp, ignore_errors=True)
        raise
    return tmp


def run():
    kind, kind_err = load("serve.qwen4_kind")
    family, family_err = load("strata_control.qwen4_family")
    shape_engine, _ = load("strata_control.shape_engine")
    ec, _ = load("strata_control.engine_component")
    pack, vision, alias = REQ["pack"], REQ["vision"], REQ.get("alias") or "plinth-caps-alias"
    args = ["--model", pack, "--vision", vision]
    given = "model_name = the alias first, then the pack's family name, args --model <pack> --vision <file>, the build's own backend, the control's view of the engine = the build's own manifest"
    if kind is None or family is None:
        return answer("unknown", given, "%s could not be imported (%s)" % (("serve.qwen4_kind", kind_err) if kind is None else ("strata_control.qwen4_family", family_err)))
    for need in ("extra_args",):
        if not hasattr(kind, need):
            return answer("unknown", given, "serve.qwen4_kind has no %s" % need)
    for need in ("build_of_file", "build_of_model_name", "BUILDS", "TAG", "SHAPE"):
        if not hasattr(family, need):
            return answer("unknown", given, "strata_control.qwen4_family has no %s" % need)
    scratch = None
    components = REQ.get("components") or ""
    try:
        view = "Plinth's folder"
        have = None
        if shape_engine is not None and ec is not None and components:
            have, _err = quiet(shape_engine.installed, family.SHAPE, __import__("pathlib").Path(components))
        if not have:
            view = "a temporary copy of the build's manifest"
            if shape_engine is not None and ec is not None and REQ.get("manifest") and os.path.isfile(REQ["manifest"]):
                scratch, err = quiet(scratch_view, shape_engine, ec, family, REQ["manifest"])
                if err:
                    return answer("unknown", given, "the control's view of the engine could not be made: %s" % err)
                components = scratch
            else:
                view = "no view (the control would see no engine)"
        if components:
            os.environ["STRATA_COMPONENTS_DIR"] = components
        seen, _err = quiet(family.installed_engine_version) if hasattr(family, "installed_engine_version") else (None, None)
        backend = str(REQ.get("backend") or "cuda")

        def ask(model_name, named=None):
            cfg = {"model_name": model_name, "backend": backend, "args": list(args), "lib_dirs": list(REQ.get("lib_dirs") or [])}
            if named:
                cfg["aliases"] = [alias]
            return quiet(kind.extra_args, cfg, list(args), REQ.get("exe") or None, announce=False)

        # Ask with the person's own alias first: a control that already keeps `--vision` for it (0.1.83's main route, a usable
        # vision section, or a newer rule) needs no family name rewrite, and its `model_name` stays the user's name.
        out, err = ask(alias)
        alias_shown = "model_name %s (the alias; this control keeps it without a family name), backend %s, the control sees engine %s via %s" % (alias, backend, seen or "none", view)
        if err:
            return answer("unknown", given, "extra_args raised: %s (%s)" % (err, alias_shown))
        if "--vision" in out:
            return answer("yes", given, "--vision kept (%s)" % alias_shown, None)
        name, source = family_of(family, pack, REQ.get("candidate"))
        if not name:
            shown = "model_name %s (no family name: the control does not know this pack and Plinth has none), backend %s, the control sees engine %s via %s" % (alias, backend, seen or "none", view)
            return answer("no", given, "--vision dropped (%s)" % shown, None)
        out, err = ask(name, named=True)
        shown = "model_name %s (%s), the alias %s, backend %s, the control sees engine %s via %s" % (name, source, alias, backend, seen or "none", view)
        if err:
            return answer("unknown", given, "extra_args raised: %s (%s)" % (err, shown), {"name": name, "source": source})
        fam = {"name": name, "source": source}
        if "--vision" in out:
            return answer("yes", given, "--vision kept (%s)" % shown, fam)
        return answer("no", given, "--vision dropped (%s; the alias did not keep it either)" % shown, fam)
    finally:
        if scratch:
            shutil.rmtree(scratch, ignore_errors=True)


try:
    result = run()
except BaseException as e:
    result = answer("unknown", "the native-route test", "the test itself failed: %s: %s" % (type(e).__name__, e))
result["python"] = sys.version.split()[0]
result["imported"] = imported_files()
sys.stdout.write("\nPLINTH_CAPS_NATIVE=" + json.dumps(result) + "\n")
