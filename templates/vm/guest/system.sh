#!/bin/bash
# The root part of a rune agent VM. The VM tool runs it on every boot after
# the guard, so each step checks what is present first, and a step that is
# done changes nothing.
#   name      the host name vm-<id>, and /etc/rune-vm/vm.json with the id
#             and the label, so the guest knows which VM it is
#   packages  git, curl, Node, Python and the small tools of the user part
#   codex     Codex and its command host program from the pinned release
#             archives, each checked against its pinned sha256: without the
#             host program Codex reaches the model and runs no command
#   linger    the guest user's services start at boot, with no login
#   sudo      the guest user's sudo rule goes: cloud-init writes it after
#             the guard on a first boot, so this part removes it again
# The params arrive as PARAM_* variables. A failed step stops the script, and
# the readiness check then fails, because the mark at its end is missing.
# shellcheck disable=SC2154 # the VM tool sets the PARAM_* variables from the template's params
set -eu -o pipefail
export DEBIAN_FRONTEND=noninteractive
# Fixed in a guest. A test can point the folders at a scratch folder.
bin="${RUNE_VM_BIN:-/usr/local/bin}"
run="${RUNE_VM_RUN:-/run}"
user="${RUNE_VM_USER:-agent}"

case "$(uname -m)" in
    aarch64 | arm64) triple=aarch64-unknown-linux-musl; codex_sha="${PARAM_runeCodexSha256Arm64}"; host_sha="${PARAM_runeCodexHostSha256Arm64}" ;;
    x86_64 | amd64) triple=x86_64-unknown-linux-musl; codex_sha="${PARAM_runeCodexSha256X64}"; host_sha="${PARAM_runeCodexHostSha256X64}" ;;
    *) echo "no pinned Codex for $(uname -m)" >&2; exit 1 ;;
esac

name="vm-${PARAM_runeVmId}"
[[ "$(hostname)" == "${name}" ]] || hostnamectl set-hostname "${name}"
identity="$(printf '{"id":"%s","label":"%s"}' "${PARAM_runeVmId}" "${PARAM_runeLabel//\"/}")"
mkdir -p /etc/rune-vm
[[ "$(cat /etc/rune-vm/vm.json 2>/dev/null)" == "${identity}" ]] || printf '%s' "${identity}" >/etc/rune-vm/vm.json

missing=""
for tool in git curl node npm python3 jq rsync; do
    command -v "${tool}" >/dev/null 2>&1 || missing=1
done
python3 -m venv --help >/dev/null 2>&1 || missing=1
if [[ -n "${missing}" ]]; then
    snapshot=()
    [[ -z "${PARAM_runeAptSnapshot}" ]] || snapshot=(--snapshot "${PARAM_runeAptSnapshot}")
    apt-get update -qq "${snapshot[@]}"
    apt-get install -y -qq "${snapshot[@]}" git curl ca-certificates nodejs npm python3-pip python3-venv jq rsync
fi

# fetch <url> <sha256> <file>: the file, only when its sha256 is the pinned one.
fetch() {
    curl -fsSL -o "$3" "$1"
    [[ "$(sha256sum "$3" | cut -d' ' -f1)" == "$2" ]] || { echo "sha256 mismatch: $1" >&2; rm -f "$3"; return 1; }
}

# install_archive <asset stem> <sha256> <program>: the binary of the release
# archive as <bin>/<program>.
install_archive() {
    local scratch
    scratch="$(mktemp -d)"
    fetch "https://github.com/openai/codex/releases/download/rust-v${PARAM_runeCodexVersion}/$1-${triple}.tar.gz" "$2" "${scratch}/a.tgz"
    tar -xzf "${scratch}/a.tgz" -C "${scratch}"
    install -m 755 "${scratch}/$1-${triple}" "${bin}/$3"
    rm -rf "${scratch}"
}

if [[ "$("${bin}/codex" --version 2>/dev/null | awk '{ print $NF }')" != "${PARAM_runeCodexVersion}" ]]; then
    install_archive codex "${codex_sha}" codex
fi
if [[ ! -x "${bin}/codex-code-mode-host" || ! -f "${bin}/.codex-code-mode-host-${PARAM_runeCodexVersion}" ]]; then
    install_archive codex-code-mode-host "${host_sha}" codex-code-mode-host
    rm -f "${bin}"/.codex-code-mode-host-*
    touch "${bin}/.codex-code-mode-host-${PARAM_runeCodexVersion}"
fi

loginctl enable-linger "${user}"
rm -f /etc/sudoers.d/90-cloud-init-users /etc/sudoers.d/90-lima-users

# The mark of a finished run. /run is empty at every boot.
touch "${run}/rune-vm.system"
