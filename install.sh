#!/usr/bin/env bash
set -euo pipefail

REPO="patrickdappollonio/dux"
BINARY="dux"

VERSION="${DUX_VERSION:-}"
INSTALL_DIR="${DUX_INSTALL_DIR:-}"
DUX_TMPDIR=""

log() { printf '%s\n' "$@" >&2; }
err() { log "$@"; exit 1; }
cleanup() {
    [ -n "$DUX_TMPDIR" ] && rm -rf "$DUX_TMPDIR"
}

detect_os() {
    local os
    os="$(uname -s | tr '[:upper:]' '[:lower:]')"
    case "$os" in
        linux)  echo "linux" ;;
        darwin) echo "darwin" ;;
        *)      err "Unsupported operating system: $os" ;;
    esac
}

detect_arch() {
    local arch
    arch="$(uname -m)"
    case "$arch" in
        x86_64|amd64)       echo "amd64" ;;
        aarch64|arm64)      echo "arm64" ;;
        *)                  err "Unsupported architecture: $arch" ;;
    esac
}

has_cmd() { command -v "$1" >/dev/null 2>&1; }

http_get() {
    local url="$1"
    if has_cmd curl; then
        curl -sSfL "$url"
    elif has_cmd wget; then
        wget -qO- "$url"
    else
        err "Either curl or wget is required to download files."
    fi
}

http_download() {
    local url="$1" dest="$2"
    if has_cmd curl; then
        curl -sSfL -o "$dest" "$url"
    elif has_cmd wget; then
        wget -qO "$dest" "$url"
    else
        err "Either curl or wget is required to download files."
    fi
}

# Detail about the last http_fetch_optional call, for the caller's message.
HTTP_FETCH_DETAIL=""

# Fetch a file that may be absent: 0 downloaded, 1 the server answered 404/410,
# 2 the fetch itself failed. $dest is removed unless the fetch succeeded.
http_fetch_optional() {
    local url="$1" dest="$2"
    local errfile="${dest}.fetch-error"
    HTTP_FETCH_DETAIL=""
    rm -f "$dest" "$errfile"

    if has_cmd curl; then
        # No -f: curl would exit 22 for every HTTP error and hide the status code this reads.
        local code status=0
        code="$(curl -sSL --max-time 60 -o "$dest" -w '%{http_code}' "$url" 2>"$errfile")" \
            || status=$?
        if [ "$status" -ne 0 ]; then
            HTTP_FETCH_DETAIL="curl exit ${status}: $(tr '\n' ' ' <"$errfile" 2>/dev/null)"
            rm -f "$dest" "$errfile"
            return 2
        fi
        rm -f "$errfile"
        case "$code" in
            2??)     return 0 ;;
            404|410) rm -f "$dest"; HTTP_FETCH_DETAIL="the server answered HTTP ${code}"; return 1 ;;
            *)       rm -f "$dest"; HTTP_FETCH_DETAIL="the server answered HTTP ${code}"; return 2 ;;
        esac
    elif has_cmd wget; then
        # -nv rather than -q: -q also suppresses the error text that explains a
        # transport failure, while -nv keeps it and drops only the progress bar.
        local status=0
        wget -nv -S -O "$dest" "$url" 2>"$errfile" || status=$?
        if [ "$status" -eq 0 ]; then
            rm -f "$errfile"
            return 0
        fi
        # wget exits 8 for any error RESPONSE, so the status alone cannot separate
        # a 404 from a 500. -S puts the response lines on stderr; read the last.
        local code
        code="$(grep -oE 'HTTP/[0-9.]+ [0-9]{3}' "$errfile" 2>/dev/null | tail -1 | sed 's/.* //')"
        if [ -n "$code" ]; then
            HTTP_FETCH_DETAIL="the server answered HTTP ${code}"
        else
            HTTP_FETCH_DETAIL="wget exit ${status}: $(tr '\n' ' ' <"$errfile" 2>/dev/null)"
        fi
        rm -f "$dest" "$errfile"
        case "$code" in
            404|410) return 1 ;;
            *)       return 2 ;;
        esac
    else
        HTTP_FETCH_DETAIL="neither curl nor wget is installed"
        return 2
    fi
}

# Print the SHA-256 of a file as lowercase hex, or return 1 when no hashing tool
# exists: Linux ships sha256sum, macOS shasum, a minimal container neither.
sha256_of() {
    local file="$1"
    if has_cmd sha256sum; then
        sha256sum "$file" | cut -d' ' -f1
    elif has_cmd shasum; then
        shasum -a 256 "$file" | cut -d' ' -f1
    else
        return 1
    fi
}

# Check the archive against its published checksum: a mismatch exits the script, while
# a missing or unfetchable one warns and returns 1. `$4` is http_fetch_optional's outcome (0 fetched, 1 absent, 2 fetch failed).
verify_checksum() {
    local archive="$1" checksum_file="$2" label="$3" fetch_status="${4:-0}"

    if [ "$fetch_status" -eq 2 ]; then
        log ""
        log "WARNING: the checksum for ${label} could not be fetched."
        log "         ${HTTP_FETCH_DETAIL:-the request failed}"
        log "         This is a problem reaching the server (DNS, connectivity, TLS or"
        log "         a proxy), NOT a release that was published without a checksum."
        log "         The download was NOT verified. Re-run the install once the"
        log "         connection works, or check the archive by hand against the"
        log "         checksum on the release page."
        log ""
        return 1
    fi

    if [ ! -s "$checksum_file" ]; then
        log ""
        log "WARNING: no published checksum for ${label}."
        log "         The download was NOT verified. Releases published before dux"
        log "         started emitting checksums do not have one."
        log ""
        return 1
    fi

    # The published file is one line in sha256sum's own format: the hex digest,
    # two spaces, the archive name. Take the first field only.
    local expected
    expected="$(head -1 "$checksum_file" | cut -d' ' -f1 | tr '[:upper:]' '[:lower:]')"

    if [[ ! "$expected" =~ ^[0-9a-f]{64}$ ]]; then
        err "Checksum file for ${label} is malformed (expected 64 hex characters, got '${expected}')." \
            "Refusing to install an archive that cannot be verified against it."
    fi

    local actual
    if ! actual="$(sha256_of "$archive")"; then
        log ""
        log "WARNING: neither sha256sum nor shasum is available on this machine."
        log "         A checksum was published for ${label} but could not be checked."
        log "         Install coreutils (sha256sum) or perl (shasum) to enable verification."
        log ""
        return 1
    fi

    if [ "$actual" != "$expected" ]; then
        err "Checksum mismatch for ${label}." \
            "  expected: ${expected}" \
            "  actual:   ${actual}" \
            "The download is corrupt or does not match what the release publishes." \
            "Nothing has been installed. Try again, and if it keeps failing, report it."
    fi

    log "Checksum verified for ${label} (sha256 ${actual})."
    return 0
}

resolve_version() {
    if [ -n "$VERSION" ]; then
        case "$VERSION" in
            v*) echo "$VERSION" ;;
            *)  echo "v$VERSION" ;;
        esac
        return
    fi

    log "Fetching latest release version..."
    local response
    response="$(http_get "https://api.github.com/repos/${REPO}/releases/latest")" \
        || err "Failed to fetch latest release from GitHub API. Set DUX_VERSION to install a specific version."

    # Parse the tag_name from the JSON response without requiring jq.
    local tag
    tag="$(echo "$response" | grep -o '"tag_name"[[:space:]]*:[[:space:]]*"[^"]*"' | head -1 | sed 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/')"
    [ -n "$tag" ] || err "Could not determine latest release version. Set DUX_VERSION to install a specific version."
    echo "$tag"
}

resolve_install_dir() {
    if [ -n "$INSTALL_DIR" ]; then
        echo "$INSTALL_DIR"
        return
    fi

    local local_bin="$HOME/.local/bin"
    if [ -d "$local_bin" ]; then
        case ":$PATH:" in
            *":$local_bin:"*) echo "$local_bin"; return ;;
        esac
    fi

    echo "/usr/local/bin"
}

main() {
    local os arch version install_dir archive url checksum_file checksum_status

    os="$(detect_os)"
    arch="$(detect_arch)"
    version="$(resolve_version)"
    install_dir="$(resolve_install_dir)"
    archive="${BINARY}-${os}-${arch}.tar.gz"
    url="https://github.com/${REPO}/releases/download/${version}/${archive}"

    log "Installing ${BINARY} ${version} (${os}/${arch}) to ${install_dir}"

    DUX_TMPDIR="$(mktemp -d)"
    trap cleanup EXIT

    log "Downloading ${url}..."
    http_download "$url" "${DUX_TMPDIR}/${archive}"

    # Best effort: releases published before dux emitted checksums answer 404, and
    # http_fetch_optional keeps that apart from a failed request so the warning is true.
    checksum_file="${DUX_TMPDIR}/${archive}.sha256"
    checksum_status=0
    http_fetch_optional "${url}.sha256" "$checksum_file" || checksum_status=$?

    # A mismatch already exited inside; a missing or unfetchable checksum warns and
    # returns non-zero, which `|| true` keeps from failing the install.
    verify_checksum "${DUX_TMPDIR}/${archive}" "$checksum_file" "$archive" "$checksum_status" || true

    tar xzf "${DUX_TMPDIR}/${archive}" -C "$DUX_TMPDIR"

    if [ -w "$install_dir" ]; then
        install -m 755 "${DUX_TMPDIR}/${BINARY}" "${install_dir}/${BINARY}"
    else
        log "Installation directory ${install_dir} is not writable, using sudo..."
        sudo install -m 755 "${DUX_TMPDIR}/${BINARY}" "${install_dir}/${BINARY}"
    fi

    log ""
    log "${BINARY} ${version} has been installed to ${install_dir}/${BINARY}"

    if ! has_cmd "$BINARY"; then
        log ""
        log "Warning: ${install_dir} is not in your PATH."
        log "Add it to your shell profile:"
        log "  export PATH=\"${install_dir}:\$PATH\""
    fi
}

# DUX_INSTALL_SH_LIB=1 defines the functions without running main(), so
# .github/scripts/test_install_checksum.sh can drive the checksum logic offline.
if [ "${DUX_INSTALL_SH_LIB:-}" != "1" ]; then
    main
fi
