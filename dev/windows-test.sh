#!/bin/bash
# Builds unit tests for Windows in the container, and runs them on Windows, which WSL can do. All at once, each with a limit of a minute.
#
#   dev/windows-test.sh -p sphyrna-host -p sphyrna-mem [--lib] [-- --skip net]
#
# For CI, where one computer builds and another has Windows:
#
#   dev/windows-test.sh --build DIR -p sphyrna-host ...     only builds them, into an empty or new DIR
#   dev/windows-test.sh --run DIR [-- --skip net]           runs all that are in DIR
set -euo pipefail
mode=both dir='' build=() more=()
case ${1:-} in --build|--run) mode=${1#--}; dir=$(realpath -m "${2:?a directory}"); shift 2 ;; esac
while [ $# -gt 0 ]; do if [ "$1" = -- ]; then shift; more=("$@"); break; fi; build+=("$1"); shift; done
cd "$(dirname "$0")/.."
if [ $mode = run ]; then
    shopt -s nullglob; programs=("$dir"/*.exe)
    [ ${#programs[@]} -gt 0 ] || { echo "there are no tests in $dir"; exit 1; }
else
    mapfile -t programs < <(dev/run.sh cargo test --release --locked --target x86_64-pc-windows-gnu --no-run --message-format=json-render-diagnostics "${build[@]}" |
        python3 -c 'import json, sys; [print(m["executable"]) for l in sys.stdin if l[0] == "{" for m in [json.loads(l)] if m.get("executable") and m["profile"]["test"]]')
    [ ${#programs[@]} -gt 0 ] || { echo "nothing was built"; exit 1; }
fi
if [ $mode = build ]; then
    mkdir -p "$dir"; [ -z "$(ls -A "$dir")" ] || { echo "$dir is not empty"; exit 1; }
    cp "${programs[@]}" "$dir/"; ls -l "$dir"; exit
fi
out=$(mktemp -d); trap 'rm -rf "$out"' EXIT
jobs=() bad=0
for p in "${programs[@]}"; do timeout 60 "$p" --show-output "${more[@]}" >"$out/$(basename "$p")" 2>&1 </dev/null & jobs+=($!); done
for k in "${!jobs[@]}"; do
    code=0; wait "${jobs[$k]}" || code=$?
    f=$out/$(basename "${programs[$k]}"); echo "== $(basename "$f")"
    if [ $code = 0 ]; then grep -E '^test result|not tested' "$f" || true; else bad=1; cat "$f"; echo "exit code $code"; fi
done
exit $bad
