#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

SYSROOT="$(rustc --print sysroot)"
HOST_TRIPLE="$(rustc -vV | awk '/^host:/{print $2}')"
LLVM_BIN="$SYSROOT/lib/rustlib/$HOST_TRIPLE/bin"
LLVM_PROFDATA="$LLVM_BIN/llvm-profdata"
LLVM_COV="$LLVM_BIN/llvm-cov"

if [[ ! -x "$LLVM_PROFDATA" ]]; then
  LLVM_PROFDATA="$(command -v llvm-profdata || true)"
fi
if [[ ! -x "$LLVM_COV" ]]; then
  LLVM_COV="$(command -v llvm-cov || true)"
fi
if [[ ! -x "$LLVM_PROFDATA" || ! -x "$LLVM_COV" ]]; then
  echo "Missing llvm-tools in $LLVM_BIN or PATH (run: rustup component add llvm-tools)" >&2
  exit 1
fi

HOTSPOTS=0
HOTSPOT_LIMIT=10
EXPORT_ONLY=0
SELECTED_TESTS=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --hotspots)
      HOTSPOTS=1
      if [[ $# -ge 2 && "$2" =~ ^[0-9]+$ ]]; then
        HOTSPOT_LIMIT="$2"
        shift
      fi
      shift
      ;;
    --export-only)
      EXPORT_ONLY=1
      shift
      ;;
    --test)
      if [[ $# -lt 2 ]]; then
        echo "Missing test name after --test" >&2
        exit 1
      fi
      SELECTED_TESTS+=("$2")
      shift 2
      ;;
    -h|--help)
      echo "Usage: $0 [--hotspots [LIMIT]] [--export-only] [--test <NAME>]..."
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

OUT_DIR="$ROOT/target/coverage"
DEPS_DIR="$ROOT/target/coverage-target/release/deps"
BUILD_DIR="$ROOT/target/coverage-target/release/build/mi2-sim"

collect_objects() {
  OBJECTS=()
  local only_csv=""
  if [[ "${#SELECTED_TESTS[@]}" -gt 0 ]]; then
    local joined
    joined="$(IFS=,; echo "${SELECTED_TESTS[*]}")"
    only_csv="mi2_sim,${joined}"
  fi
  FOUND=()
  while IFS= read -r _line; do
    [[ -n "$_line" ]] && FOUND+=("$_line")
  done < <(python3 - "$ROOT" "$DEPS_DIR" "$BUILD_DIR" "$only_csv" <<'PY'
import os, sys
root, deps_dir, build_dir, only_csv = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
only = set(only_csv.split(",")) if only_csv else None
tests_dir = os.path.join(root, "crates", "mi2-sim", "tests")
by_stem = {}

def consider(path):
    base = os.path.basename(path)
    if base.endswith(".so") or base.endswith(".d") or "-" not in base:
        return
    stem = base.rsplit("-", 1)[0]
    if only is not None and stem not in only:
        return
    keep = (
        stem == "mi2_sim"
        or os.path.isfile(os.path.join(tests_dir, f"{stem}.rs"))
        or os.path.isfile(os.path.join(tests_dir, stem, "main.rs"))
    )
    if not keep:
        return
    mtime = os.path.getmtime(path)
    prev = by_stem.get(stem)
    if prev is None or mtime > prev[0]:
        by_stem[stem] = (mtime, path)

if os.path.isdir(deps_dir):
    for name in os.listdir(deps_dir):
        p = os.path.join(deps_dir, name)
        if os.path.isfile(p) and os.access(p, os.X_OK):
            consider(p)

if os.path.isdir(build_dir):
    for sub in os.listdir(build_dir):
        out_dir = os.path.join(build_dir, sub, "out")
        if not os.path.isdir(out_dir):
            continue
        for name in os.listdir(out_dir):
            p = os.path.join(out_dir, name)
            if os.path.isfile(p) and os.access(p, os.X_OK):
                consider(p)

for stem in sorted(by_stem):
    print(by_stem[stem][1])
PY
  )
  for exe in ${FOUND[@]+"${FOUND[@]}"}; do
    OBJECTS+=(--object "$exe")
  done
  if [[ "${#OBJECTS[@]}" -lt 2 ]]; then
    echo "No mi2-sim coverage binaries found in $DEPS_DIR or $BUILD_DIR" >&2
    exit 1
  fi
  FIRST_OBJ="${OBJECTS[1]}"
  REST_OBJS=("${OBJECTS[@]:2}")
}

if [[ "$HOTSPOTS" -eq 1 ]]; then
  if [[ ! -f "$OUT_DIR/coverage.profdata" || ! -f "$OUT_DIR/summary.json" ]]; then
    echo "Missing coverage data in $OUT_DIR; run $0 first." >&2
    exit 1
  fi
  collect_objects
  python3 - "$OUT_DIR/summary.json" "$ROOT/crates/mi2-sim/src/" "$LLVM_COV" "$OUT_DIR/coverage.profdata" "$HOTSPOT_LIMIT" "$FIRST_OBJ" ${REST_OBJS[@]+"${REST_OBJS[@]}"} <<'PY'
import json, subprocess, sys

summary_path, prefix, llvm_cov, profdata, limit = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4], int(sys.argv[5])
obj_args = sys.argv[6:]
data = json.load(open(summary_path))
rows = []
for f in data["data"][0]["files"]:
    fn = f["filename"]
    if not fn.startswith(prefix):
        continue
    rel = fn[len(prefix):]
    lines = f["summary"]["lines"]
    if lines["count"] == 0:
        continue
    rows.append((lines["percent"], lines["covered"], lines["count"], rel, fn))
rows.sort()
picked = rows[:limit]
print(f"=== Coverage Hotspots (lowest {len(picked)} files in mi2-sim/src/) ===")
cmd = [llvm_cov, "show", "--instr-profile", profdata, "--show-line-counts", "--use-color=0", obj_args[0], *obj_args[1:], *[r[4] for r in picked]]
out = subprocess.check_output(cmd, text=True, stderr=subprocess.DEVNULL)

cur = None
runs = {}
start = end = None
for line in out.splitlines():
    if line.startswith("/") and line.endswith(":"):
        if cur is not None and start is not None:
            runs.setdefault(cur, []).append((start, end))
        raw = line[:-1]
        cur = f"crates/mi2-sim/src/{raw[len(prefix):]}" if raw.startswith(prefix) else None
        start = end = None
        continue
    parts = line.split("|", 2)
    if len(parts) < 3:
        continue
    lno_s, cnt_s = parts[0].strip(), parts[1].strip()
    if not lno_s.isdigit():
        continue
    lno = int(lno_s)
    if cnt_s == "0":
        if start is None:
            start = end = lno
        elif lno <= end + 2:
            end = lno
        else:
            runs.setdefault(cur, []).append((start, end))
            start = end = lno
if cur is not None and start is not None:
    runs.setdefault(cur, []).append((start, end))

for lp, lc, lt, rel, _ in picked:
    key = f"crates/mi2-sim/src/{rel}"
    file_runs = runs.get(key, [])
    big = sorted(((s, e, e - s + 1) for s, e in file_runs if e - s + 1 >= 4), key=lambda x: -x[2])
    if big:
        spans = ", ".join(f"L{s}-L{e}({n})" for s, e, n in big[:10])
    elif file_runs:
        spans = ", ".join(f"L{s}" if s == e else f"L{s}-L{e}" for s, e in file_runs[:12])
        if len(file_runs) > 12:
            spans += f" (+{len(file_runs) - 12} more)"
    else:
        spans = "(none)"
    print(f"{lp:5.1f}% {lc:>5}/{lt:<5}  {rel}")
    print(f"    {spans}")
PY
  exit 0
fi

if [[ "$EXPORT_ONLY" -eq 0 ]]; then
  rm -rf "$OUT_DIR"
  mkdir -p "$OUT_DIR/html"

  COV_ENV=(
    CARGO_TARGET_DIR="$ROOT/target/coverage-target"
    RUSTFLAGS="-C instrument-coverage"
    LLVM_PROFILE_FILE="$OUT_DIR/mi2-%p-%m.profraw"
  )

  if [[ "${#SELECTED_TESTS[@]}" -gt 0 ]]; then
    echo "==> Running targeted mi2-sim coverage (--lib + ${SELECTED_TESTS[*]})"
    TEST_ARGS=(--lib)
    for t in "${SELECTED_TESTS[@]}"; do
      TEST_ARGS+=(--test "$t")
    done
    env "${COV_ENV[@]}" cargo test --offline --release -p mi2-sim "${TEST_ARGS[@]}"
  else
    echo "==> Building and running mi2-sim tests with LLVM source-based coverage (release)"
    env "${COV_ENV[@]}" cargo test --offline --release -p mi2-sim --lib --tests -- --skip prop_fuzz_ --skip exhaustive_live_catalog_combat_and_skills_sweep

    STEAM_DIR="${MELVOR_DATA_DIR:-$HOME/.local/share/Steam/steamapps/common/Melvor Idle 2/data_GamesByMalcs.Melvor2_linuxbsd_x86_64}"
    echo "==> Running lightweight fuzz_live_sim (MI2_FUZZ_CASES=16) under coverage"
    if [[ -f "$STEAM_DIR/GamesByMalcs.Melvor2.dll" ]]; then
      env "${COV_ENV[@]}" MI2_FUZZ_CASES=16 cargo test --offline --release -p mi2-sim --test fuzz_live_sim
      echo "==> Running fast catalog-only #[ignore] suites under coverage (no personal .sav files)"
      TMP_CAT="$(mktemp -d -t mi2-cov-cat-XXXXXX)"
      trap 'rm -rf "$TMP_CAT"' EXIT
      MI2_BASE_JSON="$(cargo run --quiet --offline --release -p mi2-pck --example dump_catalog -- "$TMP_CAT")"
      export MI2_BASE_JSON
      for TEST in cycle_diagnostics agility_regressions planner_shop next_step owned_shop herblore_guild mastery_passive passive_phase_and_terminal_costs thieving_astrology; do
        env "${COV_ENV[@]}" cargo test --offline --release -p mi2-sim --test "$TEST" -- --ignored
      done
      env "${COV_ENV[@]}" cargo test --offline --release -p mi2-sim --lib -- --ignored --skip synthetic_stat_cost
    else
      env "${COV_ENV[@]}" MI2_FUZZ_CASES=16 cargo test --offline --release -p mi2-sim --test fuzz_live_sim -- --skip exhaustive_live_catalog_combat_and_skills_sweep
    fi
  fi

  echo "==> Merging profile data"
  PROFRAWS=()
  while IFS= read -r -d '' f; do
    PROFRAWS+=("$f")
  done < <(find "$OUT_DIR" -name '*.profraw' -print0)

  if [[ "${#PROFRAWS[@]}" -eq 0 ]]; then
    echo "No .profraw files generated." >&2
    exit 1
  fi

  "$LLVM_PROFDATA" merge -sparse "${PROFRAWS[@]}" -o "$OUT_DIR/coverage.profdata"
  rm -f "${PROFRAWS[@]}"
else
  if [[ ! -f "$OUT_DIR/coverage.profdata" ]]; then
    echo "Missing $OUT_DIR/coverage.profdata for --export-only" >&2
    exit 1
  fi
  mkdir -p "$OUT_DIR/html"
fi

collect_objects

echo "==> Generating coverage summary (lowest line coverage first)"
"$LLVM_COV" export \
  --summary-only \
  --instr-profile="$OUT_DIR/coverage.profdata" \
  --ignore-filename-regex='(/\.cargo/|/tests/|/examples/|/rustc/)' \
  "$FIRST_OBJ" ${REST_OBJS[@]+"${REST_OBJS[@]}"} > "$OUT_DIR/summary.json"

python3 - "$OUT_DIR/summary.json" "$ROOT/crates/mi2-sim/src/" <<'PY'
import json, sys

data = json.load(open(sys.argv[1]))
prefix = sys.argv[2]
rows = []
for f in data["data"][0]["files"]:
    fn = f["filename"]
    if not fn.startswith(prefix):
        continue
    rel = fn[len(prefix):]
    lines = f["summary"]["lines"]
    regions = f["summary"]["regions"]
    funcs = f["summary"]["functions"]
    if lines["count"] == 0:
        continue
    rows.append((lines["percent"], lines["covered"], lines["count"], regions["percent"], funcs["covered"], funcs["count"], rel))

rows.sort()
below_100 = [r for r in rows if r[1] < r[2]]
at_100 = len(rows) - len(below_100)
print(f"{'Line%':>6} {'Lines':>11} {'Reg%':>6} {'Funcs':>9}  File")
print("-" * 72)
for lp, lc, lt, rp, fc, ft, rel in below_100:
    print(f"{lp:5.1f}% {lc:>5}/{lt:<5} {rp:5.1f}% {fc:>4}/{ft:<4}  {rel}")

total_cov = sum(r[1] for r in rows)
total_cnt = sum(r[2] for r in rows)
total_pct = (100.0 * total_cov / total_cnt) if total_cnt else 0.0
print("-" * 72)
print(f"TOTAL  {total_cov}/{total_cnt} lines ({total_pct:.1f}%) across {len(rows)} files in mi2-sim/src/ ({at_100} at 100%, {len(below_100)} below 100%)")
PY

if [[ "${#SELECTED_TESTS[@]}" -eq 0 ]]; then
  echo "==> Generating HTML report at $OUT_DIR/html/index.html"
  "$LLVM_COV" show \
    --format=html \
    --output-dir="$OUT_DIR/html" \
    --instr-profile="$OUT_DIR/coverage.profdata" \
    --ignore-filename-regex='(/\.cargo/|/tests/|/examples/|/rustc/)' \
    "$FIRST_OBJ" ${REST_OBJS[@]+"${REST_OBJS[@]}"} >/dev/null
  echo "==> Done. Open target/coverage/html/index.html for line/branch drill-down."
fi
