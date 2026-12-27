#!/bin/sh
# Verify that a merged kernel .config contains every required symbol.
#
# Usage: check-kernel-config.sh <required.config> <kernel/.config>
#
# Each non-comment line of <required.config> is SYMBOL=VALUE where VALUE may
# list alternatives separated by '|', e.g. CONFIG_BRCMFMAC=y|m.
# Kconfig silently drops symbols whose dependencies are not met (for example
# DRM_VC4 without SND), so this check makes such regressions fail the build.
set -eu

if [ "$#" -ne 2 ]; then
    echo "usage: $(basename "$0") <required.config> <kernel/.config>" >&2
    exit 2
fi

REQUIRED="$1"
CONFIG="$2"

if [ ! -r "$REQUIRED" ]; then
    echo "error: required list not readable: $REQUIRED" >&2
    exit 2
fi
if [ ! -r "$CONFIG" ]; then
    echo "error: kernel config not readable: $CONFIG" >&2
    exit 2
fi

missing=0
while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        ''|'#'*) continue ;;
    esac
    sym="${line%%=*}"
    allowed="${line#*=}"
    actual="$(sed -n "s/^${sym}=\\(.*\\)\$/\\1/p" "$CONFIG" | tail -n 1)"
    ok=0
    old_ifs="$IFS"
    IFS='|'
    for want in $allowed; do
        if [ -n "$actual" ] && [ "$actual" = "$want" ]; then
            ok=1
        fi
    done
    IFS="$old_ifs"
    if [ "$ok" -ne 1 ]; then
        echo "error: kernel config: ${sym}=${actual:-<not set>} (required: ${allowed})" >&2
        missing=1
    fi
done < "$REQUIRED"

if [ "$missing" -ne 0 ]; then
    echo "error: kernel config check failed for $CONFIG" >&2
    exit 1
fi
echo "kernel config check passed ($CONFIG)"
