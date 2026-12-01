#!/usr/bin/env bash
set -euo pipefail

# Build a secure encrypted X-AnyLabeling executable with native Rust xal_crypto.
#
# Usage:
#   XAL_MASTER_KID=master-2026 \
#   XAL_MASTER_PK_B64=... \
#   XAL_SIGN_KID=sign-2026 \
#   XAL_SIGN_PK_B64=... \
#   bash scripts/build_secure_executable.sh {win-cpu|win-gpu|linux-cpu|linux-gpu|macos}

TARGET=${1:-}
if [ -z "${TARGET}" ]; then
    echo "Usage: $(basename "$0") {win-cpu|win-gpu|linux-cpu|linux-gpu|macos}" >&2
    exit 1
fi

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
ROOT_DIR=$(cd "${SCRIPT_DIR}/.." && pwd)
BUILD_PROFILE="${ROOT_DIR}/anylabeling/build_profile.py"
BACKUP_PROFILE="${ROOT_DIR}/.build_profile.py.bak"
WHEEL_DIR_REL="build_xal_wheels"
WHEEL_DIR="${ROOT_DIR}/${WHEEL_DIR_REL}"

cp "${BUILD_PROFILE}" "${BACKUP_PROFILE}"
cleanup() {
    if [ -f "${BACKUP_PROFILE}" ]; then
        cp "${BACKUP_PROFILE}" "${BUILD_PROFILE}"
        rm -f "${BACKUP_PROFILE}"
    fi
    rm -rf "${WHEEL_DIR}"
}
trap cleanup EXIT

PYTHON_BIN="python"
if ! command -v python >/dev/null 2>&1; then
    PYTHON_BIN="python3"
fi

MATURIN_FEATURES=()
if [ "${XAL_ALLOW_DEV_KEYS:-0}" != "1" ]; then
    MATURIN_FEATURES=(--features production)
fi

echo "==> Building native xal_crypto extension (${MATURIN_FEATURES[*]:-dev})..."
rm -rf "${WHEEL_DIR}"
mkdir -p "${WHEEL_DIR}"

(
    cd "${ROOT_DIR}"
    maturin build \
        --release \
        --manifest-path rust/xal-crypto-py/Cargo.toml \
        --interpreter "${PYTHON_BIN}" \
        --out "${WHEEL_DIR_REL}" \
        ${MATURIN_FEATURES[@]+"${MATURIN_FEATURES[@]}"}
)

"${PYTHON_BIN}" -m pip install --force-reinstall --no-deps "${WHEEL_DIR}"/xal_crypto-*.whl

echo "==> Enabling SECURE_BUILD=True in build_profile.py..."
cat > "${BUILD_PROFILE}" <<'EOF'
"""Auto-generated secure build profile (do not commit)."""

SECURE_BUILD: bool = True


def is_secure_build() -> bool:
    return bool(SECURE_BUILD)
EOF

echo "==> Packaging ${TARGET} with PyInstaller..."
bash "${ROOT_DIR}/scripts/build_executable.sh" "${TARGET}"
echo "==> Secure build complete for ${TARGET}."
