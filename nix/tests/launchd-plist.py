"""Assert the keys of generated launchd property lists, for `nix/user-modules.nix`.

The one argument is a JSON list. Each entry names a `plist`, the keys it must
hold with the given values under `equal`, the keys it must not hold under
`absent`, and strings its joined `ProgramArguments` must contain under
`command`.
"""

import json
import plistlib
import sys

with open(sys.argv[1]) as file:
    expectations = json.load(file)

for expected in expectations:
    with open(expected["plist"], "rb") as file:
        plist = plistlib.load(file)
    name = plist.get("Label")
    print(f"{name}: {json.dumps(plist, indent=2)}")

    for key, value in expected["equal"].items():
        assert plist.get(key) == value, f"{name}: {key} is {plist.get(key)!r}, expected {value!r}"
    for key in expected["absent"]:
        assert key not in plist, f"{name}: {key} is set to {plist[key]!r}"
    command = " ".join(plist["ProgramArguments"])
    for part in expected["command"]:
        assert part in command, f"{name}: {part!r} is not in {command!r}"
