#!/usr/bin/env bash
set -euo pipefail

FAST=0
FUZZ=0
FULL_CATALOG=0
COVERAGE=0
for arg in "$@"; do
  case "$arg" in
    --fast) FAST=1 ;;
    --fuzz) FUZZ=1 ;;
    --full-catalog) FULL_CATALOG=1 ;;
    --coverage) COVERAGE=1 ;;
    -h|--help)
      echo "Usage: $0 [--fast] [--fuzz] [--full-catalog] [--coverage]"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 1
      ;;
  esac
done

if [[ "$COVERAGE" -eq 1 ]]; then
  exec "$(dirname "$0")/coverage-report.sh"
fi

if [[ "$FULL_CATALOG" -eq 1 ]]; then
  echo "==> Full-catalog hands-free sweeps (no personal .sav files)"
  TMP_CAT="$(mktemp -d -t mi2-catalog-XXXXXX)"
  trap 'rm -rf "$TMP_CAT"' EXIT
  MI2_BASE_JSON="$(cargo run --offline --release -p mi2-pck --example dump_catalog -- "$TMP_CAT")"
  export MI2_BASE_JSON
  echo "Extracted catalog: $MI2_BASE_JSON"
  for TEST in cycle_diagnostics agility_regressions planner_shop next_step catalog_sweep catalog_funded owned_shop herblore_guild mastery_passive passive_phase_and_terminal_costs thieving_astrology; do
    echo "==> [full-catalog] mi2-sim --test $TEST -- --ignored"
    cargo test --offline --release -p mi2-sim --test "$TEST" -- --ignored
  done
  echo "==> [full-catalog] mi2-sim --test catalog_feature_audit"
  cargo test --offline --release -p mi2-sim --test catalog_feature_audit -- --nocapture
  echo "==> [full-catalog] mi2-sim --lib -- --ignored --skip synthetic_stat_cost"
  cargo test --offline --release -p mi2-sim --lib -- --ignored --skip synthetic_stat_cost
  echo "==> [full-catalog] mi2-data --lib statistic_inputs -- --ignored"
  cargo test --offline --release -p mi2-data --lib statistic_inputs -- --ignored
  echo "==> [full-catalog] mi2-save --test owned_shop -- --ignored"
  cargo test --offline --release -p mi2-save --test owned_shop -- --ignored
  STEAM_DIR="${MELVOR_DATA_DIR:-$HOME/.local/share/Steam/steamapps/common/Melvor Idle 2/data_GamesByMalcs.Melvor2_linuxbsd_x86_64}"
  if [[ -f "$STEAM_DIR/GamesByMalcs.Melvor2.dll" && -x "$(dirname "$0")/dll-oracle.sh" ]]; then
    if command -v dotnet >/dev/null 2>&1; then
      echo "==> [full-catalog] live DLL formula oracle"
      "$(dirname "$0")/dll-oracle.sh"
    else
      echo "==> [full-catalog] skipping live DLL formula oracle (dotnet not installed on this host)"
    fi
  fi
  echo "==> Full-catalog sweeps passed."
  exit 0
fi

echo "==> Clippy (all targets, warnings denied)"
cargo clippy --offline --workspace --all-targets -- -D warnings

if [[ "$FUZZ" -eq 1 ]]; then
  echo "==> Parity, invariants & deep proptest fuzz (MI2_FUZZ_CASES=500, verify-stat-selection)"
  MI2_FUZZ_CASES=500 cargo test --offline --release -p mi2-sim --features verify-stat-selection --test parity_and_invariants --test fuzz_live_sim
else
  echo "==> Parity, invariants & proptest fuzzer (verify-stat-selection)"
  cargo test --offline --release -p mi2-sim --features verify-stat-selection --test parity_and_invariants --test fuzz_live_sim
fi

echo "==> verify-stat-selection parity check"
cargo test --offline --release -p mi2-sim --features verify-stat-selection --test combat_and_slayer_tests

if [[ "$FAST" -eq 0 ]]; then
  echo "==> Full Rust workspace tests (release)"
  cargo test --offline --release --workspace
fi

echo "==> TypeScript typecheck & Vitest"
npx tsc --noEmit
npx vitest run

echo "==> All checks passed."
