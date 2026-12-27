#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

usage() {
    cat <<EOF
Usage:
  $(basename "$0") hash <board>
  $(basename "$0") pull <image-ref> <out-dir>
  $(basename "$0") push <image-ref> <out-dir>

Manage pre-built Buildroot base-layer caches in an OCI registry (GHCR).
EOF
}

cmd_hash() {
    local board="${1:-}"
    if [ -z "$board" ]; then
        echo "error: board required (rpi4 or qemu)" >&2
        exit 1
    fi

    local defconfig
    case "$board" in
        rpi4)
            defconfig="$REPO_ROOT/buildroot/configs/moldura_rpi4_defconfig"
            ;;
        qemu)
            defconfig="$REPO_ROOT/buildroot/configs/moldura_qemu_aarch64_defconfig"
            ;;
        *)
            echo "error: unknown board '$board' (expected 'rpi4' or 'qemu')" >&2
            exit 1
            ;;
    esac

    local files=(
        "$REPO_ROOT/scripts/buildroot.version"
        "$defconfig"
        "$REPO_ROOT/buildroot/board/moldura-rpi4/busybox-moldura.config"
        "$REPO_ROOT/buildroot/board/moldura-rpi4/users.txt"
    )
    if [ "$board" = "rpi4" ]; then
        files+=("$REPO_ROOT/buildroot/board/moldura-rpi4/linux-moldura.config")
    elif [ "$board" = "qemu" ]; then
        files+=("$REPO_ROOT/buildroot/board/moldura-qemu-aarch64/linux-moldura-qemu.config")
    fi

    {
        for f in "${files[@]}"; do
            if [ ! -f "$f" ]; then
                echo "error: missing hash input file: $f" >&2
                exit 1
            fi
            printf '== %s ==\n' "${f#"$REPO_ROOT"/}"
            cat "$f"
        done
    } | sha256sum | awk '{print substr($1, 1, 16)}'
}

cmd_pull() {
    local image_ref="${1:-}"
    local out_dir="${2:-}"
    if [ -z "$image_ref" ] || [ -z "$out_dir" ]; then
        usage >&2
        exit 1
    fi

    echo "==> Pulling Buildroot base cache: $image_ref"
    docker pull "$image_ref"

    rm -rf "$out_dir"
    mkdir -p "$out_dir"

    local cid
    cid="$(docker create "$image_ref" /unused)"
    trap 'docker rm -f "$cid" >/dev/null 2>&1 || true' RETURN
    docker cp "${cid}:/br-base/." "$out_dir/"

    # Refresh all cached package stamp mtimes to a single uniform current
    # timestamp so kconfig packages (busybox, linux) do not appear older than
    # freshly checked-out config fragments and try to run `make oldconfig`
    # inside stripped build directories.
    if [ -d "$out_dir/build" ]; then
        local ts_ref
        ts_ref="$(mktemp)"
        find "$out_dir/build" -maxdepth 2 -name '.stamp_*' -exec touch -r "$ts_ref" {} +
        rm -f "$ts_ref"
    fi

    echo "==> Extracted Buildroot base cache into $out_dir"
}

cmd_push() {
    local image_ref="${1:-}"
    local out_dir="${2:-}"
    if [ -z "$image_ref" ] || [ -z "$out_dir" ]; then
        usage >&2
        exit 1
    fi

    if [ ! -f "$out_dir/.config" ] || [ ! -d "$out_dir/host" ]; then
        echo "error: $out_dir does not look like a completed Buildroot output directory" >&2
        exit 1
    fi

    local stage_dir
    stage_dir="$(mktemp -d)"
    trap 'rm -rf "$stage_dir"; docker rmi "$image_ref" >/dev/null 2>&1 || true' RETURN

    echo "==> Staging slimmed Buildroot base layer from $out_dir..."
    mkdir -p "$stage_dir/br-base/build"

    for item in .config Makefile host staging target images; do
        if [ -e "$out_dir/$item" ]; then
            cp -a "$out_dir/$item" "$stage_dir/br-base/"
        fi
    done

    if [ -d "$out_dir/build/buildroot-config" ]; then
        cp -a "$out_dir/build/buildroot-config" "$stage_dir/br-base/build/"
    fi
    for flist in "$out_dir"/build/packages-file-list*.txt; do
        if [ -f "$flist" ]; then
            cp -a "$flist" "$stage_dir/br-base/build/"
        fi
    done

    local pkg_dir pkg_name
    for pkg_dir in "$out_dir"/build/*; do
        [ -d "$pkg_dir" ] || continue
        pkg_name="$(basename "$pkg_dir")"
        case "$pkg_name" in
            buildroot-config|buildroot-fs|moldura-*)
                continue
                ;;
        esac
        mkdir -p "$stage_dir/br-base/build/$pkg_name"
        for stamp in "$pkg_dir"/.stamp_*; do
            if [ -e "$stamp" ]; then
                cp -a "$stamp" "$stage_dir/br-base/build/$pkg_name/"
            fi
        done
        # Preserve merged kconfig .config (e.g. linux-custom/.config) so
        # post-image.sh can still verify required kernel symbols on
        # incremental builds.
        if [ -f "$pkg_dir/.config" ]; then
            cp -a "$pkg_dir/.config" "$stage_dir/br-base/build/$pkg_name/"
        fi
    done

    cat > "$stage_dir/Dockerfile" <<'EOF'
FROM scratch
COPY br-base /br-base
EOF

    echo "==> Building and pushing $image_ref..."
    docker build -t "$image_ref" "$stage_dir"
    docker push "$image_ref"
    echo "==> Pushed $image_ref"
}

case "${1:-}" in
    hash)
        shift
        cmd_hash "$@"
        ;;
    pull)
        shift
        cmd_pull "$@"
        ;;
    push)
        shift
        cmd_push "$@"
        ;;
    -h|--help|"")
        usage
        ;;
    *)
        echo "error: unknown command '$1'" >&2
        usage >&2
        exit 1
        ;;
esac
