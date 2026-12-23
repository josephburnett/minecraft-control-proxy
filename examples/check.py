"""Build every script offline and check the commands it would send. No game is touched.

    make check-scripts

Each script runs as it does with no arguments, but against a stand-in for mcs.MC that takes
every command, answers that it worked, and says every block it is asked about is air. Then
every command must fit in the game's 256 characters, and no command block's command may hold
a ' (it is written inside '...').
"""
import contextlib
import io
import pathlib
import runpy
import sys
import types

HERE = pathlib.Path(__file__).resolve().parent
SKIP = {"mcs", "kit", "check"}
sent, shapes = [], []


class MC:
    def call(self, name, args=None):
        if name == "run_commands":
            sent.extend(args["commands"])
            return {"summary": "ok", "results": [{"command": c, "success": True, "output": []} for c in args["commands"]]}
        if name == "build":
            shapes.extend(args["shapes"])
            return {"summary": "ok"}
        if name == "blocks":
            return {"block": "minecraft:air"}
        return {}


sys.modules["mcs"] = types.SimpleNamespace(MC=MC)
sys.path.insert(0, str(HERE))
bad = 0
for script in sorted(p for p in HERE.glob("*.py") if p.stem not in SKIP):
    sent.clear(), shapes.clear()
    sys.argv = [str(script)]
    try:
        with contextlib.redirect_stdout(io.StringIO()):
            runpy.run_path(str(script), run_name="__main__")
        problems = [f"{len(c)} characters: {c[:80]}" for c in sent if len(c) > 256]
        problems += [f"a ' in a command block's command: {c[:80]}" for c in sent
                     if "Command:'" in c and c.split("Command:'", 1)[1].count("'") != 1]
    except BaseException as e:
        problems = [f"{type(e).__name__}: {e}"]
    bad += bool(problems)
    print(f"{script.stem:14} {len(sent):5} commands" + (f", {len(shapes)} shapes for `build`" if shapes else "")
          + "".join("\n    " + p for p in problems[:5]))
sys.exit(f"{bad} scripts have problems" if bad else 0)
