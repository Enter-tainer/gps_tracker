#!/usr/bin/env bash
# Rebuilds the Rust `gpsl0-ffi` native libraries used by Android Traceveil (Linux/macOS/CI).
#
# Usage:
#   ./scripts/build-android-rust.sh                  # Build Android arm64-v8a & x86_64 .so
#   ./scripts/build-android-rust.sh --host           # Build host cdylib only (for JVM unit tests)
#   ./scripts/build-android-rust.sh --all            # Build both host cdylib and Android .so
#   ./scripts/build-android-rust.sh --ndk-home PATH  # Explicit Android NDK directory
#   ./scripts/build-android-rust.sh --api-level 26   # Android API level (default: 26)

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
GPSL0_DIR="${REPO_ROOT}/gpsl0"
JNILIBS_ROOT="${REPO_ROOT}/android/app/src/main/jniLibs"
SO_TARGET_NAME="libgpsl0_ffi.so"

BUILD_HOST=0
BUILD_ANDROID=1
NDK_HOME=""
API_LEVEL=26

usage() {
    cat <<'EOF'
Usage: build-android-rust.sh [OPTIONS]

Options:
  --host              Build only the host gpsl0-ffi cdylib (for JVM unit tests)
  --android           Build only the Android arm64-v8a and x86_64 .so libraries (default)
  --all               Build both host cdylib and Android .so libraries
  --skip-host         Do not build the host library
  --skip-android      Do not build the Android libraries
  --ndk-home <path>   Explicit Android NDK directory
  --api-level <num>   Android API level passed to clang (default: 26)
  -h, --help          Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --host)
            BUILD_HOST=1
            BUILD_ANDROID=0
            shift
            ;;
        --android)
            BUILD_HOST=0
            BUILD_ANDROID=1
            shift
            ;;
        --all)
            BUILD_HOST=1
            BUILD_ANDROID=1
            shift
            ;;
        --skip-host)
            BUILD_HOST=0
            shift
            ;;
        --skip-android)
            BUILD_ANDROID=0
            shift
            ;;
        --ndk-home)
            [[ $# -ge 2 ]] || { echo "error: --ndk-home requires a path" >&2; exit 2; }
            NDK_HOME="$2"
            shift 2
            ;;
        --api-level)
            [[ $# -ge 2 ]] || { echo "error: --api-level requires a number" >&2; exit 2; }
            API_LEVEL="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "error: unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

command -v cargo >/dev/null 2>&1 || {
    echo "error: cargo was not found on PATH. Install Rust (https://rustup.rs) first." >&2
    exit 1
}
[[ -f "${GPSL0_DIR}/Cargo.toml" ]] || {
    echo "error: cannot find gpsl0 workspace at ${GPSL0_DIR}" >&2
    exit 1
}

host_prebuilt_tag() {
    case "$(uname -s)" in
        Linux)  echo "linux-x86_64" ;;
        Darwin) echo "darwin-x86_64" ;;
        *)
            echo "error: unsupported host OS $(uname -s) for POSIX NDK build; use scripts/build-android-rust.ps1 on Windows." >&2
            exit 1
            ;;
    esac
}

file_sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

file_size() {
    wc -c < "$1" | tr -d '[:space:]'
}

resolve_ndk() {
    local tag
    tag="$(host_prebuilt_tag)"

    if [[ -n "${NDK_HOME}" ]]; then
        [[ -d "${NDK_HOME}" ]] || { echo "error: NDK directory not found: ${NDK_HOME}" >&2; exit 1; }
        (cd "${NDK_HOME}" && pwd)
        return
    fi

    for cand in "${ANDROID_NDK_HOME:-}" "${ANDROID_NDK_ROOT:-}" "${ANDROID_NDK:-}"; do
        if [[ -n "${cand}" && -x "${cand}/toolchains/llvm/prebuilt/${tag}/bin/clang" ]]; then
            (cd "${cand}" && pwd)
            return
        fi
    done

    local sdk_roots=()
    local local_props="${REPO_ROOT}/android/local.properties"
    if [[ -f "${local_props}" ]]; then
        local prop_sdk
        prop_sdk="$(sed -nE 's/^[[:space:]]*sdk\.dir[[:space:]]*=[[:space:]]*(.+[^[:space:]])[[:space:]]*$/\1/p' "${local_props}" | head -n 1 || true)"
        if [[ -n "${prop_sdk}" ]]; then
            prop_sdk="${prop_sdk//\\:/:}"
            prop_sdk="${prop_sdk//\\\\/\\}"
            sdk_roots+=("${prop_sdk}")
        fi
    fi
    [[ -n "${ANDROID_HOME:-}" ]] && sdk_roots+=("${ANDROID_HOME}")
    [[ -n "${ANDROID_SDK_ROOT:-}" ]] && sdk_roots+=("${ANDROID_SDK_ROOT}")
    sdk_roots+=("${HOME}/Android/Sdk" "${HOME}/Library/Android/sdk")

    local sdk ndk_root cand
    for sdk in "${sdk_roots[@]}"; do
        ndk_root="${sdk}/ndk"
        [[ -d "${ndk_root}" ]] || continue
        while IFS= read -r cand; do
            [[ -n "${cand}" ]] || continue
            if [[ -x "${ndk_root}/${cand}/toolchains/llvm/prebuilt/${tag}/bin/clang" ]]; then
                (cd "${ndk_root}/${cand}" && pwd)
                return
            fi
        done < <(ls -1 "${ndk_root}" 2>/dev/null | sort -V -r)
    done

    echo "error: Android NDK not found. Install it via Android Studio SDK Manager or pass --ndk-home <path>." >&2
    exit 1
}

if [[ "${BUILD_HOST}" -eq 1 ]]; then
    echo "== Building host gpsl0-ffi cdylib (for JVM unit tests) =="
    echo "> cargo build --manifest-path ${GPSL0_DIR}/Cargo.toml -p gpsl0-ffi --release"
    cargo build --manifest-path "${GPSL0_DIR}/Cargo.toml" -p gpsl0-ffi --release
    host_lib=""
    for name in libgpsl0_ffi.so libgpsl0_ffi.dylib gpsl0_ffi.dll; do
        if [[ -f "${GPSL0_DIR}/target/release/${name}" ]]; then
            host_lib="${GPSL0_DIR}/target/release/${name}"
            break
        fi
    done
    if [[ -n "${host_lib}" ]]; then
        echo "Host library: ${host_lib} ($(file_size "${host_lib}") bytes)"
    else
        echo "warning: host library was not found under ${GPSL0_DIR}/target/release after build." >&2
    fi
fi

if [[ "${BUILD_ANDROID}" -eq 1 ]]; then
    command -v rustup >/dev/null 2>&1 || {
        echo "error: rustup was not found on PATH." >&2
        exit 1
    }

    installed_targets="$(rustup target list --installed)"
    missing=()
    for target in aarch64-linux-android x86_64-linux-android; do
        if ! printf '%s\n' "${installed_targets}" | grep -qx "${target}"; then
            missing+=("${target}")
        fi
    done
    if [[ ${#missing[@]} -gt 0 ]]; then
        echo "error: Rust Android target(s) not installed: ${missing[*]}. Run: rustup target add ${missing[*]}" >&2
        exit 1
    fi

    ndk="$(resolve_ndk)"
    tag="$(host_prebuilt_tag)"
    ndk_bin="${ndk}/toolchains/llvm/prebuilt/${tag}/bin"
    echo "Using NDK: ${ndk}"

    # Never embed this machine's user/toolchain paths in the checked-in libraries:
    # remap Rust panic-location paths to stable virtual prefixes, drop debug info,
    # and enforce 16 KB ELF page alignment (Android 15+ requirement).
    user_home="${HOME%/}"
    base_rustflags="--remap-path-prefix=${user_home}/.cargo=/cargo --remap-path-prefix=${user_home}/.rustup=/rustup --remap-path-prefix=${REPO_ROOT}=/src -C strip=debuginfo -C link-arg=-Wl,-z,max-page-size=16384"

    entries=(
        "arm64-v8a:aarch64-linux-android:aarch64-linux-android"
        "x86_64:x86_64-linux-android:x86_64-linux-android"
    )

    for entry in "${entries[@]}"; do
        IFS=':' read -r abi target clang_prefix <<< "${entry}"
        echo "== Building Android ${abi} ${SO_TARGET_NAME} =="
        linker="${ndk_bin}/${clang_prefix}${API_LEVEL}-clang"
        [[ -x "${linker}" ]] || {
            echo "error: NDK clang wrapper not found: ${linker}" >&2
            exit 1
        }

        target_upper="$(printf '%s' "${target}" | tr '[:lower:]-' '[:upper:]_')"
        echo "> cargo build --manifest-path ${GPSL0_DIR}/Cargo.toml -p gpsl0-ffi --release --target ${target}"
        env \
            "CARGO_TARGET_${target_upper}_LINKER=${linker}" \
            "RUSTFLAGS=${base_rustflags}" \
            cargo build --manifest-path "${GPSL0_DIR}/Cargo.toml" -p gpsl0-ffi --release --target "${target}"

        built="${GPSL0_DIR}/target/${target}/release/${SO_TARGET_NAME}"
        [[ -f "${built}" ]] || {
            echo "error: expected library was not produced: ${built}" >&2
            exit 1
        }

        strip_bin="${ndk_bin}/llvm-strip"
        if [[ -x "${strip_bin}" ]]; then
            "${strip_bin}" --strip-unneeded "${built}"
        else
            echo "warning: llvm-strip not found under NDK: ${strip_bin}" >&2
        fi

        if grep -aFq "${user_home}" "${built}" || grep -aFq "${REPO_ROOT}" "${built}"; then
            echo "error: built library still embeds a local build path: ${built}" >&2
            exit 1
        fi

        dest_dir="${JNILIBS_ROOT}/${abi}"
        mkdir -p "${dest_dir}"
        dest="${dest_dir}/${SO_TARGET_NAME}"
        if [[ -f "${dest}" && "$(file_sha256 "${dest}")" == "$(file_sha256 "${built}")" ]]; then
            echo "Unchanged: ${dest}"
        else
            cp -f "${built}" "${dest}"
            echo "Copied ${built} -> ${dest}"
        fi
        echo "Android library: ${dest} ($(file_size "${dest}") bytes)"
    done
fi

echo "Done."
