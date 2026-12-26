#!/usr/bin/env bash
set -euo pipefail

MIN_VERSION="0.51.1"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! command -v ast-grep >/dev/null 2>&1; then
  echo "error: ast-grep is not installed (need >= ${MIN_VERSION})" >&2
  echo "install: npm install -g @ast-grep/cli@${MIN_VERSION} (or: cargo install ast-grep --version ${MIN_VERSION})" >&2
  exit 1
fi

raw_version="$(ast-grep --version | awk '{print $2; exit}')"
if [ -z "$raw_version" ]; then
  echo "error: could not parse ast-grep version from: $(ast-grep --version)" >&2
  exit 1
fi

python3 - "$raw_version" "$MIN_VERSION" <<'PY'
import sys

def parse_ver(s: str) -> tuple[int, int, int]:
    parts = s.strip().split("-")[0].split(".")
    if len(parts) < 3 or not all(p.isdigit() for p in parts[:3]):
        raise SystemExit(f"error: unexpected ast-grep version format: {s!r}")
    return (int(parts[0]), int(parts[1]), int(parts[2]))

have = parse_ver(sys.argv[1])
need = parse_ver(sys.argv[2])
if have < need:
    print(
        f"error: ast-grep {sys.argv[1]} is older than required >= {sys.argv[2]}\n"
        f"upgrade: npm install -g @ast-grep/cli@{sys.argv[2]} (or: cargo install ast-grep --version {sys.argv[2]})",
        file=sys.stderr,
    )
    sys.exit(1)
PY

ast-grep test --skip-snapshot-tests

file_list="$(mktemp)"
trap 'rm -f "$file_list"' EXIT

if git -c core.fsmonitor=false rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  git -c core.fsmonitor=false ls-files -z --cached --others --exclude-standard -- '*.rs' > "$file_list"
else
  find . -path './target' -prune -o -name '*.rs' -type f -print0 > "$file_list"
fi

existing_files=()
while IFS= read -r -d '' f; do
  if [ -f "$f" ]; then
    existing_files+=("$f")
  fi
done < "$file_list"

if [ "${#existing_files[@]}" -gt 0 ]; then
  printf '%s\0' "${existing_files[@]}" | xargs -0 ast-grep scan --error=unused-suppression
fi
