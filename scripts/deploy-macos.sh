#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

detect_repo() {
    local remote_url=""
    if command -v git >/dev/null 2>&1 && [ -d "$REPO_ROOT/.git" ]; then
        remote_url="$(git -C "$REPO_ROOT" remote get-url origin 2>/dev/null || true)"
    fi
    case "$remote_url" in
        *github.com[:/]*)
            remote_url="${remote_url#*github.com[:/]}"
            remote_url="${remote_url%.git}"
            printf '%s\n' "$remote_url"
            return 0
            ;;
    esac
    printf 'joaomoreno/moldura\n'
}

REPO="$(detect_repo)"
TAG=""
FROM_ACTIONS=0
RUN_ID=""
LOCAL_IMAGE=""
DISK_ARG=""
CONF_HOSTNAME=""
CONF_ROTATION=""
CONF_ADMIN_PIN=""
WIFI_SSIDS=()
WIFI_PSKS=()
WIFI_PENDING_PSK=""
WIFI_COUNTRY=""
ASSUME_YES=0
NO_EJECT=0
KEEP_DOWNLOAD=0

usage() {
    cat <<EOF
Usage: $(basename "$0") [options] [image-path]

Flash a Moldura Raspberry Pi 4 image on macOS to an external USB drive or SD
card, either from a local .img/.img.xz file or by downloading from GitHub
Releases or GitHub Actions artifacts.

Source options (default: latest GitHub Release, or latest Actions artifact if no release):
  [image-path]            Flash a local .img or .img.xz file instead of downloading
  --image <path>          Same as [image-path] (also accepts --image=<path>)
  --repo <owner/repo>     GitHub repository (default: ${REPO})
  --tag <vX.Y.Z>          Download sdcard.img.xz from a specific GitHub Release tag
  --from-actions          Download moldura-rpi4-artifacts from latest successful Actions run
  --run <run-id>          Download moldura-rpi4-artifacts from a specific Actions run ID

Target & safety options:
  --disk <diskN>          Target external disk (e.g. disk4 or /dev/disk4); skips picker
  --yes                   Skip interactive FLASH confirmation prompt
  --no-eject              Do not eject the drive after flashing
  --keep-download         Keep downloaded image directory after completion

Optional post-flash MOLDURA_CFG configuration:
  --hostname <name>       Set HOSTNAME in moldura.conf (e.g. livingroom)
  --rotation <deg>        Set ROTATION in moldura.conf (0, 90, 180, or 270)
  --admin-pin <pin>       Set ADMIN_PIN in moldura.conf
  --wifi-ssid <ssid>      Add an SSID to wifi.conf (repeatable; order = priority)
  --wifi-psk <psk>        Set PSK for the preceding --wifi-ssid (empty for open)
  --wifi-country <CC>     Set COUNTRY in wifi.conf (e.g. US, PT, DE)

  -h, --help              Show this help
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        -h|--help)
            usage
            exit 0
            ;;
        --repo)
            REPO="$2"
            shift 2
            ;;
        --tag)
            TAG="$2"
            shift 2
            ;;
        --from-actions)
            FROM_ACTIONS=1
            shift
            ;;
        --run)
            RUN_ID="$2"
            FROM_ACTIONS=1
            shift 2
            ;;
        --image)
            if [ "$#" -lt 2 ] || [ -z "$2" ]; then
                echo "error: --image requires a file path" >&2
                exit 1
            fi
            LOCAL_IMAGE="$2"
            shift 2
            ;;
        --image=*)
            LOCAL_IMAGE="${1#--image=}"
            if [ -z "$LOCAL_IMAGE" ]; then
                echo "error: --image requires a file path" >&2
                exit 1
            fi
            shift
            ;;
        --disk)
            DISK_ARG="$2"
            shift 2
            ;;
        --hostname)
            CONF_HOSTNAME="$2"
            shift 2
            ;;
        --rotation)
            CONF_ROTATION="$2"
            shift 2
            ;;
        --admin-pin)
            CONF_ADMIN_PIN="$2"
            shift 2
            ;;
        --wifi-ssid)
            WIFI_SSIDS+=("$2")
            WIFI_PSKS+=("$WIFI_PENDING_PSK")
            WIFI_PENDING_PSK=""
            shift 2
            ;;
        --wifi-psk)
            if [ "${#WIFI_SSIDS[@]}" -gt 0 ]; then
                WIFI_PSKS[${#WIFI_SSIDS[@]} - 1]="$2"
            else
                WIFI_PENDING_PSK="$2"
            fi
            shift 2
            ;;
        --wifi-country)
            WIFI_COUNTRY="$2"
            shift 2
            ;;
        --yes)
            ASSUME_YES=1
            shift
            ;;
        --no-eject)
            NO_EJECT=1
            shift
            ;;
        --keep-download)
            KEEP_DOWNLOAD=1
            shift
            ;;
        -*)
            echo "error: unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
        *)
            if [ -n "$LOCAL_IMAGE" ]; then
                echo "error: unexpected extra argument: $1 (image already set to '$LOCAL_IMAGE')" >&2
                usage >&2
                exit 1
            fi
            LOCAL_IMAGE="$1"
            shift
            ;;
    esac
done

if [ -n "$LOCAL_IMAGE" ] && { [ -n "$TAG" ] || [ "$FROM_ACTIONS" -eq 1 ] || [ -n "$RUN_ID" ]; }; then
    echo "error: cannot combine a local image path with --tag, --from-actions, or --run" >&2
    exit 1
fi

if [ -n "$WIFI_PENDING_PSK" ] && [ "${#WIFI_SSIDS[@]}" -eq 0 ]; then
    echo "error: --wifi-psk requires --wifi-ssid" >&2
    exit 1
fi

if [ "$(uname -s)" != "Darwin" ]; then
    echo "error: $(basename "$0") must be run on macOS (Darwin)." >&2
    exit 1
fi

for cmd in diskutil dd shasum awk; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "error: required macOS tool '$cmd' not found" >&2
        exit 1
    fi
done

if [ -n "$CONF_ROTATION" ]; then
    case "$CONF_ROTATION" in
        0|90|180|270) ;;
        *)
            echo "error: --rotation must be 0, 90, 180, or 270 (got '$CONF_ROTATION')" >&2
            exit 1
            ;;
    esac
fi

WORK_DIR="$(mktemp -d /tmp/moldura-deploy.XXXXXX)"
cleanup() {
    if [ "$KEEP_DOWNLOAD" -eq 1 ]; then
        echo "Downloaded files kept in: $WORK_DIR"
    else
        rm -rf "$WORK_DIR"
    fi
}
trap cleanup EXIT INT TERM

IMAGE_PATH=""

download_from_actions() {
    if ! command -v gh >/dev/null 2>&1; then
        echo "error: GitHub CLI ('gh') is required to download workflow artifacts (brew install gh)" >&2
        exit 1
    fi
    local rid="$RUN_ID"
    if [ -z "$rid" ]; then
        echo "==> Finding latest successful Image & Release workflow run for ${REPO}..."
        rid="$(gh run list -R "$REPO" --workflow image.yml --status success --limit 1 --json databaseId --jq '.[0].databaseId' 2>/dev/null || true)"
    fi
    if [ -z "$rid" ] || [ "$rid" = "null" ]; then
        echo "error: no successful Image & Release workflow run found for ${REPO}" >&2
        exit 1
    fi

    local artifact_info artifact_id artifact_bytes artifact_mb token redirect_url zip_path attempt rc
    artifact_info="$(gh api "repos/${REPO}/actions/runs/${rid}/artifacts" \
        --jq '.artifacts[] | select(.name == "moldura-rpi4-artifacts" and (.expired | not)) | "\(.id) \(.size_in_bytes)"' \
        2>/dev/null | head -n 1 || true)"
    artifact_id="$(printf '%s\n' "$artifact_info" | awk '{print $1}')"
    artifact_bytes="$(printf '%s\n' "$artifact_info" | awk '{print $2}')"

    token="$(gh auth token 2>/dev/null || true)"
    if [ -n "$artifact_id" ] && [ -n "$token" ] && command -v curl >/dev/null 2>&1 && command -v unzip >/dev/null 2>&1; then
        artifact_mb="$(awk -v b="${artifact_bytes:-0}" 'BEGIN { printf "%.1f MB", b / 1048576 }')"
        echo "==> Downloading moldura-rpi4-artifacts (${artifact_mb}) from Actions run ${rid}..."
        zip_path="${WORK_DIR}/moldura-rpi4-artifacts.zip"
        attempt=1
        while [ "$attempt" -le 3 ]; do
            redirect_url="$(curl -fsS -o /dev/null -w '%{redirect_url}' \
                -H "Authorization: Bearer ${token}" \
                -H "Accept: application/vnd.github+json" \
                "https://api.github.com/repos/${REPO}/actions/artifacts/${artifact_id}/zip" || true)"
            rc=1
            if [ -n "$redirect_url" ]; then
                rc=0
                curl -fL -C - --progress-bar \
                    --connect-timeout 15 --speed-time 30 --speed-limit 1024 \
                    "$redirect_url" -o "$zip_path" || rc=$?
            fi
            if [ "$rc" -eq 0 ]; then
                echo "==> Extracting moldura-rpi4-artifacts..."
                unzip -oq "$zip_path" -d "$WORK_DIR"
                rm -f "$zip_path"
                return 0
            fi
            if [ "$rc" -eq 33 ]; then
                rm -f "$zip_path"
            fi
            if [ "$attempt" -lt 3 ]; then
                echo "==> Download stalled or failed (attempt ${attempt}/3); retrying..." >&2
                sleep 2
            fi
            attempt=$((attempt + 1))
        done
        rm -f "$zip_path"
        echo "error: failed to download moldura-rpi4-artifacts from Actions run ${rid}" >&2
        exit 1
    fi

    echo "==> Downloading moldura-rpi4-artifacts from Actions run ${rid}..."
    gh run download "$rid" -R "$REPO" -n "moldura-rpi4-artifacts" -D "$WORK_DIR"
}

download_from_release() {
    local rel_tag="$1"
    if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
        if [ -n "$rel_tag" ]; then
            echo "==> Downloading release ${rel_tag} from ${REPO} via gh..."
            gh release download "$rel_tag" -R "$REPO" -p "sdcard.img.xz" -p "SHA256SUMS" -D "$WORK_DIR" --clobber 2>/dev/null || \
                gh release download "$rel_tag" -R "$REPO" -p "sdcard.img.xz" -D "$WORK_DIR" --clobber
        else
            echo "==> Downloading latest release from ${REPO} via gh..."
            gh release download -R "$REPO" -p "sdcard.img.xz" -p "SHA256SUMS" -D "$WORK_DIR" --clobber 2>/dev/null || \
                gh release download -R "$REPO" -p "sdcard.img.xz" -D "$WORK_DIR" --clobber
        fi
        return $?
    fi

    local base_url
    if [ -n "$rel_tag" ]; then
        base_url="https://github.com/${REPO}/releases/download/${rel_tag}"
    else
        base_url="https://github.com/${REPO}/releases/latest/download"
    fi
    echo "==> Downloading ${base_url}/sdcard.img.xz..."
    curl -fL --progress-bar "${base_url}/sdcard.img.xz" -o "${WORK_DIR}/sdcard.img.xz" || return 1
    curl -fsSL "${base_url}/SHA256SUMS" -o "${WORK_DIR}/SHA256SUMS" || rm -f "${WORK_DIR}/SHA256SUMS"
}

if [ -n "$LOCAL_IMAGE" ]; then
    if [ ! -f "$LOCAL_IMAGE" ]; then
        echo "error: image file not found: $LOCAL_IMAGE" >&2
        exit 1
    fi
    IMAGE_PATH="$LOCAL_IMAGE"
elif [ "$FROM_ACTIONS" -eq 1 ]; then
    download_from_actions
    IMAGE_PATH="${WORK_DIR}/sdcard.img.xz"
elif [ -n "$TAG" ]; then
    download_from_release "$TAG"
    IMAGE_PATH="${WORK_DIR}/sdcard.img.xz"
else
    if download_from_release ""; then
        IMAGE_PATH="${WORK_DIR}/sdcard.img.xz"
    elif command -v gh >/dev/null 2>&1; then
        echo "==> No published GitHub Release found; falling back to latest Actions artifact..."
        download_from_actions
        IMAGE_PATH="${WORK_DIR}/sdcard.img.xz"
    else
        echo "error: could not download latest release from ${REPO}. Pass --tag, --from-actions (with gh), or --image." >&2
        exit 1
    fi
fi

if [ ! -f "$IMAGE_PATH" ]; then
    if [ -f "${WORK_DIR}/sdcard.img" ]; then
        IMAGE_PATH="${WORK_DIR}/sdcard.img"
    else
        echo "error: expected image file not found after download: $IMAGE_PATH" >&2
        exit 1
    fi
fi

if [ -f "${WORK_DIR}/SHA256SUMS" ] && [ "$(basename "$IMAGE_PATH")" = "sdcard.img.xz" ]; then
    echo "==> Verifying SHA-256 checksum..."
    if grep -q 'sdcard\.img\.xz' "${WORK_DIR}/SHA256SUMS"; then
        (cd "$WORK_DIR" && grep 'sdcard\.img\.xz' SHA256SUMS | shasum -a 256 -c -)
    fi
fi

validate_external_disk() {
    local disk_id="$1"
    if [ -z "$disk_id" ] || [ "$disk_id" = "disk0" ]; then
        echo "error: refusing to target '$disk_id'" >&2
        return 1
    fi
    local info
    if ! info="$(diskutil info "/dev/${disk_id}" 2>/dev/null)"; then
        echo "error: /dev/${disk_id} does not exist" >&2
        return 1
    fi
    local loc virt
    loc="$(printf '%s\n' "$info" | awk -F: '/Device Location:/ { gsub(/^[ \t]+/, "", $2); print $2; exit }')"
    virt="$(printf '%s\n' "$info" | awk -F: '/Virtual:/ { gsub(/^[ \t]+/, "", $2); print $2; exit }')"
    if [ "$loc" != "External" ]; then
        echo "error: /dev/${disk_id} is not an External device (Device Location: ${loc:-unknown})" >&2
        return 1
    fi
    if [ "$virt" = "Yes" ]; then
        echo "error: /dev/${disk_id} is a virtual/synthesized disk" >&2
        return 1
    fi
    return 0
}

DISK_ID=""
if [ -n "$DISK_ARG" ]; then
    DISK_ID="${DISK_ARG#/dev/}"
    DISK_ID="${DISK_ID#r}"
    validate_external_disk "$DISK_ID"
else
    echo ""
    echo "==> External physical drives detected:"
    EXT_LIST="$(diskutil list external physical 2>/dev/null || true)"
    if [ -z "$EXT_LIST" ]; then
        echo "error: no external physical USB drive or SD card found. Insert your drive and retry." >&2
        exit 1
    fi
    printf '%s\n' "$EXT_LIST"
    echo ""
    printf 'Enter target disk identifier (e.g. disk4): '
    read -r DISK_ARG
    DISK_ID="${DISK_ARG#/dev/}"
    DISK_ID="${DISK_ID#r}"
    validate_external_disk "$DISK_ID"
fi

DISK_INFO="$(diskutil info "/dev/${DISK_ID}")"
DISK_NAME="$(printf '%s\n' "$DISK_INFO" | awk -F: '/Device \/ Media Name:/ { gsub(/^[ \t]+/, "", $2); print $2; exit }')"
DISK_SIZE="$(printf '%s\n' "$DISK_INFO" | awk -F: '/Disk Size:/ { gsub(/^[ \t]+/, "", $2); print $2; exit }')"
DISK_PROTO="$(printf '%s\n' "$DISK_INFO" | awk -F: '/Protocol:/ { gsub(/^[ \t]+/, "", $2); print $2; exit }')"

echo ""
echo "Ready to flash:"
echo "  Image:    $IMAGE_PATH"
echo "  Target:   /dev/${DISK_ID} (raw: /dev/r${DISK_ID})"
echo "  Device:   ${DISK_NAME:-unknown} (${DISK_PROTO:-unknown}, ${DISK_SIZE:-unknown})"
echo ""
echo "WARNING: All existing data on /dev/${DISK_ID} will be permanently erased!"

if [ "$ASSUME_YES" -ne 1 ]; then
    printf "Type FLASH to continue: "
    read -r confirm
    if [ "$confirm" != "FLASH" ]; then
        echo "Aborted."
        exit 1
    fi
fi

echo "==> Unmounting /dev/${DISK_ID}..."
diskutil unmountDisk "/dev/${DISK_ID}"

decompress_image() {
    case "$IMAGE_PATH" in
        *.xz)
            if command -v xz >/dev/null 2>&1; then
                xz -dc "$IMAGE_PATH"
            elif command -v python3 >/dev/null 2>&1; then
                python3 -c 'import lzma, shutil, sys; shutil.copyfileobj(lzma.open(sys.argv[1], "rb"), sys.stdout.buffer)' "$IMAGE_PATH"
            else
                echo "error: need 'xz' (brew install xz) or 'python3' to decompress .xz images" >&2
                exit 1
            fi
            ;;
        *)
            cat "$IMAGE_PATH"
            ;;
    esac
}

echo "==> Flashing /dev/r${DISK_ID} (you may be prompted for your sudo password)..."
sudo -v
if command -v pv >/dev/null 2>&1; then
    decompress_image | pv | sudo dd of="/dev/r${DISK_ID}" bs=4m
else
    decompress_image | sudo dd of="/dev/r${DISK_ID}" bs=4m status=progress 2>/dev/null || \
        decompress_image | sudo dd of="/dev/r${DISK_ID}" bs=4m
fi
sync

HAS_CFG_UPDATES=0
if [ -n "$CONF_HOSTNAME" ] || [ -n "$CONF_ROTATION" ] || [ -n "$CONF_ADMIN_PIN" ] || \
   [ "${#WIFI_SSIDS[@]}" -gt 0 ] || [ -n "$WIFI_COUNTRY" ]; then
    HAS_CFG_UPDATES=1
fi

if [ "$HAS_CFG_UPDATES" -eq 1 ]; then
    echo "==> Applying configuration to MOLDURA_CFG (/dev/${DISK_ID}s1)..."
    tries=20
    while [ "$tries" -gt 0 ] && [ ! -e "/dev/${DISK_ID}s1" ]; do
        sleep 0.5
        tries=$((tries - 1))
    done
    diskutil mount "/dev/${DISK_ID}s1" >/dev/null
    CFG_MNT="$(diskutil info "/dev/${DISK_ID}s1" | awk -F: '/Mount Point:/ { gsub(/^[ \t]+/, "", $2); print $2; exit }')"
    if [ -z "$CFG_MNT" ] || [ ! -d "$CFG_MNT" ]; then
        echo "error: could not locate mount point for /dev/${DISK_ID}s1" >&2
        exit 1
    fi

    if [ -n "$CONF_HOSTNAME" ] || [ -n "$CONF_ROTATION" ] || [ -n "$CONF_ADMIN_PIN" ]; then
        {
            echo "# Generated by deploy-macos.sh"
            echo "HOSTNAME=${CONF_HOSTNAME:-moldura}"
            echo "ROTATION=${CONF_ROTATION:-0}"
            if [ -n "$CONF_ADMIN_PIN" ]; then
                echo "ADMIN_PIN=${CONF_ADMIN_PIN}"
            fi
        } > "${CFG_MNT}/moldura.conf"
    fi

    if [ "${#WIFI_SSIDS[@]}" -gt 0 ] || [ -n "$WIFI_COUNTRY" ]; then
        {
            echo "# Generated by deploy-macos.sh"
            if [ -n "$WIFI_COUNTRY" ]; then echo "COUNTRY=${WIFI_COUNTRY}"; fi
            wifi_i=0
            while [ "$wifi_i" -lt "${#WIFI_SSIDS[@]}" ]; do
                echo ""
                echo "SSID=${WIFI_SSIDS[$wifi_i]}"
                echo "PSK=${WIFI_PSKS[$wifi_i]}"
                wifi_i=$((wifi_i + 1))
            done
        } > "${CFG_MNT}/wifi.conf"
    fi
    sync
fi

if [ "$NO_EJECT" -eq 0 ]; then
    echo "==> Ejecting /dev/${DISK_ID}..."
    diskutil eject "/dev/${DISK_ID}"
fi

echo "==> Done! Insert the drive into your Raspberry Pi 4 and power it on."
