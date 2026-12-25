#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
# Build the Python, TypeScript and Go SDK packages and use them from the built artifacts. Publishes nothing.
#   scripts/check-sdk-packages.sh      (needs python3 with venv, node + npm, go)
# With SDK_DIST_DIR set, the tested wheel, sdist and npm tarball are copied to $SDK_DIST_DIR/{python,npm}.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# The script changes directory, so make a relative SDK_DIST_DIR absolute first.
case "${SDK_DIST_DIR:-}" in ''|/*) ;; *) SDK_DIST_DIR="$PWD/$SDK_DIST_DIR" ;; esac
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT

for d in python typescript go; do
  cmp "$ROOT/LICENSE" "$ROOT/$d/LICENSE" || { echo "$d/LICENSE differs from LICENSE" >&2; exit 1; }
done

echo "== python"
python3 -m venv "$T/tools"
"$T/tools/bin/pip" install -q build twine
"$T/tools/bin/python" -m build -q --outdir "$T/py" "$ROOT/python"
"$T/tools/bin/twine" check --strict "$T"/py/*
python3 -m venv "$T/use"
"$T/use/bin/pip" install -q "$T"/py/*.whl
(cd "$T" && "$T/use/bin/python" -I - <<'PY'
import importlib.metadata as md, fluxvm
assert fluxvm.__version__ == md.version("fluxvm"), "__version__ and pyproject.toml disagree"
assert any(str(f).endswith("py.typed") for f in md.files("fluxvm")), "py.typed missing"
assert any(str(f).endswith("LICENSE") for f in md.files("fluxvm")), "LICENSE missing"
fluxvm.FluxVM("http://127.0.0.1:1")
PY
)

echo "== typescript"
(cd "$ROOT/typescript" && npm ci --silent && npm pack --silent --pack-destination "$T" >/dev/null)
mkdir "$T/ts"
cd "$T/ts"
npm init -y >/dev/null
npm install --silent "$T"/zyvorai-fluxvm-*.tgz typescript@5 @types/node@22
test -f node_modules/@zyvorai/fluxvm/LICENSE
cat > use.mts <<'TS'
import { FluxVM, FleetClient } from "@zyvorai/fluxvm";
import { FakeFluxVM } from "@zyvorai/fluxvm/testing";
new FluxVM({ baseUrl: "http://127.0.0.1:1" });
if (typeof FleetClient !== "function" || typeof FakeFluxVM !== "function") throw new Error("missing export");
TS
npx tsc --strict --target es2022 --module nodenext --moduleResolution nodenext --types node use.mts
node use.mjs

echo "== go"
mkdir "$T/go"
cd "$T/go"
cat > main.go <<'GO'
package main

import (
	fluxvm "github.com/zyvorai/zyvor-fluxvm/go"
	"github.com/zyvorai/zyvor-fluxvm/go/fleet"
)

func main() {
	_ = fluxvm.NewClient("http://127.0.0.1:1")
	_ = fleet.Client{}
}
GO
export GOFLAGS=-mod=mod GOWORK=off
go mod init example.com/consumer >/dev/null 2>&1
go mod edit -require=github.com/zyvorai/zyvor-fluxvm/go@v0.0.0 -replace=github.com/zyvorai/zyvor-fluxvm/go="$ROOT/go"
go run .

if [ -n "${SDK_DIST_DIR:-}" ]; then
  mkdir -p "$SDK_DIST_DIR/python" "$SDK_DIST_DIR/npm"
  cp "$T"/py/*.whl "$T"/py/*.tar.gz "$SDK_DIST_DIR/python/"
  cp "$T"/zyvorai-fluxvm-*.tgz "$SDK_DIST_DIR/npm/"
fi

echo "SDK packages OK (nothing was published)"
