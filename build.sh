#!/usr/bin/env bash
# Build the Windows x64 package on Linux. Use a fresh output directory.
set -euo pipefail
cd "$(dirname "$0")"
out="$(realpath -m "${1:-build}")"
if [[ -e "$out" ]]; then echo "Use a new output directory" >&2; exit 1; fi
mkdir -p "$out"/{buildtools,dist/core}
fetch() {
  local name=$1 hash=$2 url=$3
  curl -fsSL --retry 3 "$url" -o "$out/$name"
  echo "$hash  $out/$name" | sha256sum --check
}
fetch electron.zip 995589212d0daceb6e37e828dcc565765c343aba9bf2b7acbc4f912c8b1be3b3 https://github.com/electron/electron/releases/download/v45.8.2/electron-v45.8.2-win32-x64.zip
fetch node.exe 48d1892809ac34d21aed7b21b3fbf6d6a4273b34a6637215e02f2d8fcefcb38e https://nodejs.org/dist/v24.24.0/win-x64/node.exe
fetch Node-LICENSE 0d3371e921ea91519c5fb046f169eb2fb3ac3a9cee53d06a7e87604425dc491b https://raw.githubusercontent.com/nodejs/node/v24.24.0/LICENSE
base=https://github.com/SagerNet/sing-box/releases/download/v1.13.21/sing-box-1.13.21
fetch windows-amd64.zip a03291793d3a3c6e266447a58140657ac099ff278abf3b8ff678932356a62ced "$base-windows-amd64.zip"
fetch linux-amd64.tar.gz 24f9ef8e7234e13e71e74c3598a4164c5fe07b7b67ccc6e96cf68b54789f72cd "$base-linux-amd64.tar.gz"
fetch sing-box-v1.13.21-source.tar.gz c994018d7c2a8fc9fcf6080e4b9cc4f2f915e755342238b77e46fc0806fe96db https://codeload.github.com/SagerNet/sing-box/tar.gz/refs/tags/v1.13.21
tar xzf "$out/linux-amd64.tar.gz" -C "$out" --strip-components=1 --wildcards '*/sing-box'
unzip -q "$out/electron.zip" -d "$out/dist"
unzip -qj "$out/windows-amd64.zip" -d "$out/dist/core"
cp packaging/package*.json "$out/buildtools/"
npm ci --prefix "$out/buildtools" --ignore-scripts --no-fund --no-audit
SING_BOX="$out/sing-box" node --test test/*.test.js
node packaging/stage.mjs "$out"
makensis -V3 "-DBUILD=$out" packaging/setup.nsi
sha256sum "$out"/VPN-Tester-*-Setup.exe
