#!/bin/bash
# The readiness check of a rune agent VM, as the guest user: the guard loaded
# the firewall in this boot, both guest scripts finished in this boot, the
# guest user has no sudo, and the T3 Code server answers on port 43773.
set -eu -o pipefail
test -e /run/rune-vm/guard.ok
test -e /run/rune-vm.system
test -e "/run/user/$(id -u)/rune-vm.user"
if sudo -n true 2>/dev/null; then exit 1; fi
curl -fsS -m 5 -o /dev/null http://127.0.0.1:43773/
