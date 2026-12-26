## 1. First slice

- [x] 1.1 Embedded Lima template, guest scripts and pins under `templates/vm/`, each pin with its source
- [x] 1.2 `rune vm` list, `up` with the created, prepared, ready, keys and link stages, `doctor`, and `stop`, with `--json`
- [x] 1.3 The checked start: the instance's configuration against the rendered template, the host-wide overrides, the lock, `prepared` and `held`
- [x] 1.4 `--supervised`: refuse a held or unprepared VM, start in the foreground, wait while it runs, exit 0 on a hold
- [x] 1.5 Keys only in a terminal: the secret reader without the process environment, the hub's model list, `keys.sh`, settings that name the key link
- [x] 1.6 Tests with a stand-in `limactl` and `secretspec` and no VM and no network: a second run changes nothing, a host override is refused, a failed readiness holds, an unattended run reads no secret, no key reaches output

## 2. Guest and release

- [ ] 2.1 The aarch64 Linux target in the release workflow
- [ ] 2.2 rune in the guest from its release with a pinned sha256, and a user timer that runs the session sweep
- [ ] 2.3 The apt snapshot pin, once a run proves the snapshot option in the guest image
- [ ] 2.4 T3 Code's default of full access for new threads in the guest, once its settings key is read in T3 Code's source

## 3. Checks from inside the guest

- [ ] 3.1 `doctor` from the guest: the hub and the receiver answer, a listener on the host's network address that the host reaches does not, `sudo -n true` fails
- [ ] 3.2 `doctor` from the host: the forward listens on loopback only, and a request without a token to a protected T3 Code operation is refused
- [ ] 3.3 `up` clones the repositories the owner names into `~/work/<repository>` and registers each as a T3 Code project in the guest, so it groups with the host's project by repository

## 4. More VM tools

- [ ] 4.1 Proxmox: the operations of the design's table, the host's firewall, start on boot off
- [ ] 4.2 cua: map each operation, or name the one it lacks

## 5. Acceptance and cutover

- [ ] 5.1 Real run on a fresh machine from an empty cache: every stage passes, a forced firewall failure fails the start, a second `up` writes nothing
- [ ] 5.2 After a supervised restart, through the owner's link, each harness runs a command its normal profile would ask about; the hub names `agent@vm-<id>`; each native session copy holds the distinct prompt and result values
- [ ] 5.3 The provisioning repository's VM recipes and scripts retire; it keeps Lima and the job
- [ ] 5.4 README, CHANGELOG, `docs/Command Map.md`
