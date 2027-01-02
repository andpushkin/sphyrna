#!/bin/bash
# Builds unit tests for Windows in the container, and runs them on Windows, which WSL can do. All at once, each with a limit of a minute.
#
#   dev/windows-test.sh -p sphyrna-host -p sphyrna-mem [--lib] [-- --skip net]
set -euo pipefail
cd "$(dirname "$0")/.."
build=() more=()
while [ $# -gt 0 ]; do if [ "$1" = -- ]; then shift; more=("$@"); break; fi; build+=("$1"); shift; done
mapfile -t programs < <(dev/run.sh cargo test --release --target x86_64-pc-windows-gnu --no-run --message-format=json-render-diagnostics "${build[@]}" |
    python3 -c 'import json, sys; [print(m["executable"]) for l in sys.stdin if l[0] == "{" for m in [json.loads(l)] if m.get("executable") and m["profile"]["test"]]')
[ ${#programs[@]} -gt 0 ] || { echo "nothing was built"; exit 1; }
out=$(mktemp -d); trap 'rm -rf "$out"' EXIT
jobs=() bad=0
for p in "${programs[@]}"; do timeout 60 "$p" "${more[@]}" >"$out/$(basename "$p")" 2>&1 </dev/null & jobs+=($!); done
for k in "${!jobs[@]}"; do
    code=0; wait "${jobs[$k]}" || code=$?
    f=$out/$(basename "${programs[$k]}"); echo "== $(basename "$f")"
    if [ $code = 0 ]; then grep -E '^test result|not tested' "$f" || true; else bad=1; cat "$f"; echo "exit code $code"; fi
done
exit $bad
