#!/usr/bin/env bash
# Build the Windows x64 package on Linux. Use a fresh output directory.
set -euo pipefail
cd "$(dirname "$0")"
out="$(realpath -m "${1:-build}")"
if [[ -e "$out" ]]; then echo "Use a new output directory" >&2; exit 1; fi
mkdir -p "$out/core"
fetch() {
  local name=$1 hash=$2 url=$3
  if [[ -n "${SIMPLEVPN_CACHE:-}" && -f "$SIMPLEVPN_CACHE/$name" ]]; then
    cp "$SIMPLEVPN_CACHE/$name" "$out/$name"
  else
    curl -fsSL --retry 3 "$url" -o "$out/$name"
  fi
  echo "$hash  $out/$name" | sha256sum --check
}
base=https://github.com/SagerNet/sing-box/releases/download/v1.13.21/sing-box-1.13.21
fetch windows-amd64.zip a03291793d3a3c6e266447a58140657ac099ff278abf3b8ff678932356a62ced "$base-windows-amd64.zip"
fetch linux-amd64.tar.gz 24f9ef8e7234e13e71e74c3598a4164c5fe07b7b67ccc6e96cf68b54789f72cd "$base-linux-amd64.tar.gz"
fetch sing-box-v1.13.21-source.tar.gz c994018d7c2a8fc9fcf6080e4b9cc4f2f915e755342238b77e46fc0806fe96db https://codeload.github.com/SagerNet/sing-box/tar.gz/refs/tags/v1.13.21
xray_base=https://github.com/XTLS/Xray-core/releases/download/v26.12.22
fetch Xray-windows-64.zip 911102b2e68f91e38c44a54081657c25c586a1f4119a809b68e24c2e382a369d "$xray_base/Xray-windows-64.zip"
fetch Xray-linux-64.zip 70d9c5eaee8950b117c1a00ee118ae1e65d3bfd4217c7447a4b37b0cb9d7d34e "$xray_base/Xray-linux-64.zip"
fetch Xray-v26.12.22-source.tar.gz afc60fed6a42fe60e9206ebf29a3137a84367ab7df68c9e99dee5acbd8e9152f https://codeload.github.com/XTLS/Xray-core/tar.gz/refs/tags/v26.12.22
tar xzf "$out/linux-amd64.tar.gz" -C "$out" --strip-components=1 --wildcards '*/sing-box'
unzip -qj "$out/windows-amd64.zip" -d "$out/core"
unzip -qj "$out/Xray-linux-64.zip" xray -d "$out"
chmod +x "$out/xray"
unzip -qj "$out/Xray-windows-64.zip" xray.exe -d "$out/core"
unzip -p "$out/Xray-windows-64.zip" LICENSE > "$out/core/Xray-LICENSE.txt"
mv "$out/Xray-v26.12.22-source.tar.gz" "$out/core/"
export SING_BOX="$out/sing-box"
export XRAY="$out/xray"
export SIMPLEVPN_PREVIEW_DIR="$out"
cargo test --locked
cargo test --locked preview -- --ignored
target=x86_64-pc-windows-gnu
cargo build --release --locked --target "$target" --target-dir target
cp "target/$target/release/SimpleVPN.exe" "$out/"
python3 packaging/notices.py > "$out/ThirdParty.txt"
makensis -WX -V3 "-DBUILD=$out" packaging/setup.nsi
cp README.md packaging/WebRTC.html "$out/"
cd "$out"
sha256sum SimpleVPN-*-Setup.exe > SHA256SUMS.txt
python3 - <<'PY'
from pathlib import Path
from zipfile import ZipFile
setup, = Path(".").glob("SimpleVPN-*-x64-Setup.exe")
with ZipFile(setup.name.replace("-Setup.exe", ".zip"), "w") as archive:
    for source in (setup, "README.md", "WebRTC.html", "SHA256SUMS.txt"):
        archive.write(source)
PY
for file in SimpleVPN-*-x64.zip; do
  sha256sum "$file" | tee "${file%-x64.zip}-SHA256SUMS.txt"
  unzip -tq "$file"
done
