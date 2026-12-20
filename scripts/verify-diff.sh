#!/usr/bin/env bash
set -euo pipefail

FAST=0
FUZZ=0
for arg in "$@"; do
  case "$arg" in
    --fast) FAST=1 ;;
    --fuzz) FUZZ=1 ;;
    -h|--help)
      echo "Usage: $0 [--fast] [--fuzz]"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 1
      ;;
  esac
done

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
