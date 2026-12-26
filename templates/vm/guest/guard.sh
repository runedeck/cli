# shellcheck shell=sh
# The guard of a rune agent VM. The VM tool runs it as root early in every
# boot, before the system and user scripts (Lima: a `mode: boot` script, so
# it has no interpreter line and runs under /bin/sh).
#
#   rules     /etc/rune-vm/firewall.nft from the instance's params: loopback,
#             replies and the VM tool's SSH from its manager address in, and
#             out everything except private and fleet addresses, where only
#             the resolver, the hub and the receiver pass
#   service   rune-vm-guard.service loads those rules and takes away the
#             guest user's sudo before the network and before any guest user
#             process on every later boot; drop-ins on the network service
#             and on user@.service require it
#   now       this boot loads the rules at once. When the load fails, every
#             interface but loopback goes down, so the guest has no network
#             and its readiness check fails
#
# The params are filled in by the VM tool's template engine. An address
# list holds `address:port` items separated by spaces, IPv6 in brackets.
set -eu

conf=/etc/rune-vm
hub='{{.Param.runeHub}}'
receiver='{{.Param.runeReceiver}}'
resolver='{{.Param.runeResolver}}'
manager='{{.Param.runeManager}}'

down() {
    for link in /sys/class/net/*; do
        name="${link##*/}"
        [ "$name" = lo ] || ip link set dev "$name" down 2>/dev/null || true
    done
}

# Any step that fails before the guard loaded leaves the guest without
# network: `loaded` is set only after the load.
loaded=""
trap '[ -n "$loaded" ] || down' EXIT

# allow <address:port list>: one nft rule per item.
allow() {
    for item in $1; do
        case "$item" in
            \[*\]:*)
                address="${item%%]*}"; address="${address#[}"; port="${item##*]:}"
                printf '        ip6 daddr %s tcp dport %s accept\n' "$address" "$port" ;;
            *:*)
                printf '        ip daddr %s tcp dport %s accept\n' "${item%:*}" "${item##*:}" ;;
        esac
    done
}

mkdir -p "$conf"
umask 022
{
    cat <<'HEAD'
flush ruleset
table inet rune_vm {
    chain input {
        type filter hook input priority filter; policy drop;
        iif lo accept
        ct state established,related accept
        udp sport 67 udp dport 68 accept
        icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-advert } accept
HEAD
    printf '        ip saddr %s tcp dport 22 accept\n' "$manager"
    cat <<'MIDDLE'
    }
    chain output {
        type filter hook output priority filter; policy accept;
        oif lo accept
        ct state established,related accept
MIDDLE
    printf '        ip daddr { 255.255.255.255, %s } udp sport 68 udp dport 67 accept\n' "$manager"
    printf '        ip daddr %s udp dport 53 accept\n' "$resolver"
    printf '        ip daddr %s tcp dport 53 accept\n' "$resolver"
    allow "$hub"
    allow "$receiver"
    cat <<'TAIL'
        ip daddr { 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 100.64.0.0/10, 169.254.0.0/16 } reject
        ip6 daddr { fc00::/7, fe80::/10 } reject
    }
}
TAIL
} > "$conf/firewall.nft.new"
mv -f "$conf/firewall.nft.new" "$conf/firewall.nft"

cat > "$conf/guard" <<'GUARD'
#!/bin/sh
# Load the firewall, take away the guest user's sudo, then leave the mark
# that the readiness check and the T3 Code unit need.
set -eu
rm -f /run/rune-vm/guard.ok
nft -f /etc/rune-vm/firewall.nft
rm -f /etc/sudoers.d/90-cloud-init-users /etc/sudoers.d/90-lima-users
mkdir -p /run/rune-vm
touch /run/rune-vm/guard.ok
GUARD
chmod 755 "$conf/guard"

cat > /etc/systemd/system/rune-vm-guard.service <<'UNIT'
[Unit]
Description=Firewall and sudo rule of a rune agent VM
DefaultDependencies=no
Before=network-pre.target user@.service
Wants=network-pre.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/etc/rune-vm/guard

[Install]
WantedBy=sysinit.target
UNIT
for unit in systemd-networkd.service user@.service; do
    mkdir -p "/etc/systemd/system/${unit}.d"
    printf '[Unit]\nRequires=rune-vm-guard.service\nAfter=rune-vm-guard.service\n' \
        > "/etc/systemd/system/${unit}.d/rune-vm-guard.conf"
done
systemctl daemon-reload || true
systemctl enable rune-vm-guard.service >/dev/null 2>&1 || true

"$conf/guard"
loaded=1
