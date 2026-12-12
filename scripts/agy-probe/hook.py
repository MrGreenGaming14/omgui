"""Record a startup event without saving provider input or granting permission."""
import sys
from pathlib import Path

event, = sys.argv[1:]
directory = Path(__file__).resolve().parent
if directory.name != "markers" or not directory.parent.name.startswith("agy-probe-"):
    raise SystemExit("run through qualify.py")
if event not in ("SessionStart", "PreToolUse"):
    raise SystemExit("unexpected hook event")
try:
    (directory / event).touch(exist_ok=False)
except FileExistsError:
    pass
print('{"decision":"deny"}' if event == "PreToolUse" else "{}")
