#!/bin/bash
# The guest's part of the key stage, run by `bash -c` as the guest user.
# stdin holds two lines, `claude <key>` and `codex <key>`, and nothing else
# reaches it. With no argument the script writes a new key folder of mode
# 700, each key in a file of mode 600, and swaps the link
# ~/.config/agent/keys to it with one rename, so both harnesses switch at
# once. It prints one word: present when the link already holds both keys,
# wrote otherwise. It prints no key.
set -eu -o pipefail
umask 077
dir="${HOME}/.config/agent"
link="${dir}/keys"
claude="" codex=""
while read -r role key; do
    case "${role}" in
        claude) claude="${key}" ;;
        codex) codex="${key}" ;;
        *) echo "unknown role"; exit 1 ;;
    esac
done
[[ -n "${claude}" && -n "${codex}" ]] || { echo "two keys needed"; exit 1; }
mkdir -p "${dir}"
chmod 700 "${dir}"
if [[ -L "${link}" && "$(cat "${link}/claude.key" 2>/dev/null)" == "${claude}" \
    && "$(cat "${link}/codex.key" 2>/dev/null)" == "${codex}" ]]; then
    echo present
    exit 0
fi
# Leftovers of an interrupted run: staged links, and key folders that the
# link does not name.
current="$(readlink "${link}" 2>/dev/null || true)"
rm -f "${dir}"/.keys.next.*
for old in "${dir}"/keys.*; do
    if [[ -e "${old}" && "${old##*/}" != "${current}" ]]; then rm -rf "${old}"; fi
done
staged="$(mktemp -d "${dir}/keys.XXXXXX")"
next="${dir}/.keys.next.${staged##*.}"
trap 'rm -f "${next}"; [[ "$(readlink "${link}" 2>/dev/null)" == "${staged##*/}" ]] || rm -rf "${staged}"' EXIT
printf '%s' "${claude}" >"${staged}/claude.key"
printf '%s' "${codex}" >"${staged}/codex.key"
chmod 600 "${staged}/claude.key" "${staged}/codex.key"
ln -s "${staged##*/}" "${next}"
mv -T "${next}" "${link}"
[[ -z "${current}" ]] || rm -rf "${dir:?}/${current}"
echo wrote
