#!/bin/sh
set -eu

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
REPO_ROOT="$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)"

if ! command -v shellcheck >/dev/null 2>&1; then
    echo "error: shellcheck is not installed" >&2
    exit 1
fi

cd "$REPO_ROOT"

TMP_LIST="$(mktemp)"
cleanup() {
    rm -f "$TMP_LIST"
}
trap cleanup EXIT INT TERM

find . \
    \( -path './.git' -o -path './buildroot-src' -o -path './output' -o -path './target' -o -path './test-artifacts' \) -prune \
    -o -type f \( -name '*.sh' -o -path './buildroot/*/init.d/*' -o -path './buildroot/*/libexec/*' -o -path './buildroot/*/sbin/*' \) -print \
    | LC_ALL=C sort > "$TMP_LIST"

if [ ! -s "$TMP_LIST" ]; then
    echo "No shell scripts found to lint."
    exit 0
fi

count=0
failed=0
while IFS= read -r f; do
    count=$((count + 1))
    echo "Linting $f"
    shebang="$(head -n 1 "$f" || true)"
    case "$shebang" in
        *bash*)
            if ! bash -n "$f"; then
                failed=1
            fi
            ;;
        *)
            if ! sh -n "$f"; then
                failed=1
            fi
            ;;
    esac
    if ! shellcheck "$f"; then
        failed=1
    fi
done < "$TMP_LIST"

if [ "$failed" -ne 0 ]; then
    echo "Shell lint failed." >&2
    exit 1
fi

echo "All $count shell scripts passed syntax check and shellcheck."
