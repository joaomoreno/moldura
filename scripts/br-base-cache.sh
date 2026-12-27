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

    local files=(
        "$REPO_ROOT/scripts/buildroot.version"
        "$REPO_ROOT/buildroot/configs/moldura_${board}_defconfig"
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
            if [ -f "$f" ]; then
                printf '== %s ==\n' "${f#"$REPO_ROOT"/}"
                cat "$f"
            fi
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
