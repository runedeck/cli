#!/bin/bash
# The guest user's part of a rune agent VM. The VM tool runs it on every boot
# after the root part, so each step checks what is present first, and a
# second run changes no file.
#   claude    Claude Code from its pinned binary, checked against its sha256,
#             set up by its own `install` step
#   t3        T3 Code from its pinned release archive, checked the same way,
#             in the layout of T3 Code's own installer
#   settings  T3 Code takes a link from the host's T3 Code. Claude Code does
#             not update itself, and sends its telemetry to the receiver when
#             the VM has one, as vm-<id>. Every other key stays as it is
#   service   t3-code.service: the T3 Code server on port 43773 in ~/work.
#             It starts only when the guard's mark exists
# The params arrive as PARAM_* variables.
# shellcheck disable=SC2154 # the VM tool sets the PARAM_* variables from the template's params
set -eu -o pipefail
export PATH="${HOME}/.local/bin:${PATH}"

case "$(uname -m)" in
    aarch64 | arm64) claude_platform=linux-arm64; claude_sha="${PARAM_runeClaudeSha256Arm64}"; t3_arch=arm64; t3_sha="${PARAM_runeT3Sha256Arm64}" ;;
    x86_64 | amd64) claude_platform=linux-x64; claude_sha="${PARAM_runeClaudeSha256X64}"; t3_arch=x64; t3_sha="${PARAM_runeT3Sha256X64}" ;;
    *) echo "no pinned programs for $(uname -m)" >&2; exit 1 ;;
esac

scratch="$(mktemp -d)"
trap 'rm -rf "${scratch}"' EXIT

# fetch <url> <sha256> <file>: the file, only when its sha256 is the pinned one.
fetch() {
    curl -fsSL -o "$3" "$1"
    [[ "$(sha256sum "$3" | cut -d' ' -f1)" == "$2" ]] || { echo "sha256 mismatch: $1" >&2; rm -f "$3"; return 1; }
}

if [[ "$(claude --version 2>/dev/null | awk '{ print $1 }')" != "${PARAM_runeClaudeVersion}" ]]; then
    fetch "https://downloads.claude.ai/claude-code-releases/${PARAM_runeClaudeVersion}/${claude_platform}/claude" \
        "${claude_sha}" "${scratch}/claude"
    chmod +x "${scratch}/claude"
    (cd "${scratch}" && ./claude install "${PARAM_runeClaudeVersion}" </dev/null)
fi

t3_dir="${HOME}/.t3/runtime/versions/${PARAM_runeT3Version}"
if [[ "$(cat "${t3_dir}/.install-complete" 2>/dev/null)" != "${PARAM_runeT3Version}" ]]; then
    fetch "https://github.com/pingdotgg/t3code/releases/download/v${PARAM_runeT3Version}/t3-${PARAM_runeT3Version}-linux-${t3_arch}.tar.gz" \
        "${t3_sha}" "${scratch}/t3.tgz"
    rm -rf "${t3_dir}"
    mkdir -p "${t3_dir}"
    tar -xzf "${scratch}/t3.tgz" -C "${t3_dir}" --strip-components=1
    "${t3_dir}/t3" --version >/dev/null
    printf '%s\n' "${PARAM_runeT3Version}" >"${t3_dir}/.install-complete"
fi
mkdir -p "${HOME}/.local/bin"
printf '#!/bin/sh\nexec %q "$@"\n' "${t3_dir}/t3" >"${scratch}/t3"
cmp -s "${scratch}/t3" "${HOME}/.local/bin/t3" || install -m 755 "${scratch}/t3" "${HOME}/.local/bin/t3"

# merge_json <file> <jq filter> [jq options...]: the file, which starts as {},
# after the filter, written only when the result differs.
merge_json() {
    local file="$1" filter="$2"
    shift 2
    mkdir -p "$(dirname "${file}")"
    [[ -s "${file}" ]] || printf '{}\n' >"${file}"
    jq "$@" "${filter}" "${file}" >"${scratch}/merged.json"
    cmp -s "${scratch}/merged.json" "${file}" || cat "${scratch}/merged.json" >"${file}"
}

merge_json "${HOME}/.t3/userdata/settings.json" '.linkedEnvironmentsEnabled = true'

env_json="$(jq -n --arg endpoint "${PARAM_runeReceiverUrl}" --arg guest "vm-${PARAM_runeVmId}" '
    {DISABLE_AUTOUPDATER: "1"} + (if $endpoint == "" then {} else {
        CLAUDE_CODE_ENABLE_TELEMETRY: "1",
        OTEL_METRICS_EXPORTER: "otlp",
        OTEL_LOGS_EXPORTER: "otlp",
        OTEL_EXPORTER_OTLP_PROTOCOL: "http/protobuf",
        OTEL_EXPORTER_OTLP_ENDPOINT: $endpoint,
        OTEL_RESOURCE_ATTRIBUTES: ("host.name=" + $guest)
    } end)')"
# shellcheck disable=SC2016 # $env is a jq variable
merge_json "${HOME}/.claude/settings.json" '.env = ((.env // {}) + $env)' --argjson env "${env_json}"

mkdir -p "${HOME}/work" "${HOME}/.config/systemd/user"
cat >"${scratch}/t3-code.service" <<'UNIT'
[Unit]
Description=T3 Code server for linked sessions
After=network-online.target

[Service]
WorkingDirectory=%h/work
ExecStartPre=/usr/bin/test -e /run/rune-vm/guard.ok
ExecStart=/bin/bash -lc 'exec t3 serve --lan --port 43773'
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
UNIT
unit="${HOME}/.config/systemd/user/t3-code.service"
cmp -s "${scratch}/t3-code.service" "${unit}" || cat "${scratch}/t3-code.service" >"${unit}"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
systemctl --user daemon-reload
systemctl --user enable --now t3-code.service

# A guest that stops without a shutdown loses files it has not written out.
sync

# The mark of a finished run. The folder is empty at every boot.
touch "${XDG_RUNTIME_DIR}/rune-vm.user"
