"""Bundle license files for the exact locked Windows dependency graph."""
import json
from collections import defaultdict
from pathlib import Path
import subprocess

metadata = json.loads(subprocess.check_output([
    "cargo", "metadata", "--locked", "--format-version", "1",
    "--filter-platform", "x86_64-pc-windows-gnu"
]))
packages = sorted((p for p in metadata["packages"] if p["source"]), key=lambda p:p["name"])
roots = {p["name"]: Path(p["manifest_path"]).parent for p in packages}
texts = defaultdict(list)

print("SimpleVPN - third party Rust packages\n")
for item in packages:
    name = item["name"]
    src = Path(item["manifest_path"]).parent
    label = name + " " + item["version"]
    print(label, item["license"] or item["license_file"], item["repository"] or "")
    files = [f for f in src.iterdir() if f.is_file() and f.name.lower().startswith(
        ("license", "licence", "copying", "notice", "copyright"))]
    if name == "epaint_default_fonts":
        files.extend((src / "fonts").glob("*.txt"))
    if name == "winapi-x86_64-pc-windows-gnu":
        files.append(roots["winapi"] / "LICENSE-MIT")
    if name == "clipboard-win":
        files.append(roots["ryu"] / "LICENSE-BOOST")
    if not files or name == "epaint_default_fonts":
        assert "Apache-2.0" in item["license"], label
        files.append(roots["windows-service"] / "LICENSE-APACHE")
    for path in sorted(files):
        text = path.read_text(encoding="utf-8-sig",errors="replace").strip()
        texts[text].append(label + " / " + path.name)

for text, sources in texts.items():
    print("\n" + "=" * 70)
    print("\n".join(sources))
    print("\n" + text)

# Inter is embedded in the binary for the notification renderer.
print("\n" + "=" * 70)
print("Inter — https://github.com/google/fonts/tree/main/ofl/inter")
print((Path(__file__).parent.parent / "assets/Inter-OFL.txt").read_text(encoding="utf-8"))
