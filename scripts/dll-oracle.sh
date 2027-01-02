#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

STEAM_DIR="${MELVOR_DATA_DIR:-$HOME/.local/share/Steam/steamapps/common/Melvor Idle 2/data_GamesByMalcs.Melvor2_linuxbsd_x86_64}"
if [[ ! -f "$STEAM_DIR/GamesByMalcs.Melvor2.dll" ]]; then
  echo "Melvor Idle 2 DLL not found at $STEAM_DIR/GamesByMalcs.Melvor2.dll" >&2
  exit 1
fi

TMP_DIR="$(mktemp -d)"
TMP_JSON="$TMP_DIR/mi2-dll-oracle.json"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "==> Generating ground-truth vectors from GamesByMalcs.Melvor2.dll"
ARTIFACTS_DIR="$ROOT/target/dll-oracle"
DOTNET_ROLL_FORWARD=Major dotnet build --nologo -v q --artifacts-path "$ARTIFACTS_DIR" "$ROOT/scripts/dll-oracle/MelvorOracle.csproj" >&2
ORACLE_DLL="$ARTIFACTS_DIR/bin/MelvorOracle/debug/MelvorOracle.dll"
DOTNET_ROLL_FORWARD=Major dotnet "$ORACLE_DLL" "$STEAM_DIR" > "$TMP_JSON"

echo "==> Comparing mi2-sim formulas against live DLL ground truth"
MI2_DLL_ORACLE_JSON="$TMP_JSON" cargo test --offline --release -p mi2-sim --test dll_oracle -- --ignored --nocapture
