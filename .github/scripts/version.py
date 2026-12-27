"""Check the version before interpolating it into artifact names or image tags."""
import os
import re
import tomllib
from pathlib import Path


def version():
    root = Path("client")
    workspace = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]
    value = workspace["package"]["version"]
    number = r"(?:0|[1-9][0-9]*)"
    if not re.fullmatch(rf"{number}\.{number}\.{number}(?:-(?:alpha|beta|rc)\.{number})?", value):
        raise SystemExit(f"Invalid release version: {value}")
    ref = os.environ.get("RELEASE_REF")
    if ref and ref != f"refs/tags/v{value}":
        raise SystemExit(f"Select the existing tag v{value}, received {ref}")
    lock = tomllib.loads((root / "Cargo.lock").read_text())
    locked = {(p["name"], p["version"]) for p in lock["package"] if "source" not in p}
    for member in workspace["members"]:
        package = tomllib.loads((root / member / "Cargo.toml").read_text())["package"]
        if package["version"] != {"workspace": True} or (package["name"], value) not in locked:
            raise SystemExit(f"{member} must inherit {value} and match Cargo.lock")
    return value


if __name__ == "__main__":
    print(f"version={version()}")
