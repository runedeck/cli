---
adr: docs/changes/rune-builds-agent-vms/adr.md
status: proposed
decisions: ["Agent VMs come from rune"]
---

# Rune builds agent VMs

## Why

A coding agent that runs without approval checks needs a machine of its own. Today a set of shell
scripts in a provisioning repository builds such a Linux VM with Lima: Ubuntu, Claude Code, Codex and
T3 Code, no host folder, and the guest's T3 Code server forwarded to the host's loopback address. The
scripts work on one kind of machine and live outside the tool that already holds the launch
profiles, the secret reader and session capture. The owner wants one rune command that creates,
checks and connects such a VM on any machine of a fleet, with room for a second VM tool.

## What Changes

- `rune vm up NAME` creates a VM from a template that rune embeds, prepares the guest once, checks
  it, places the VM's hub keys when the owner runs it in a terminal, and prints a pairing code for
  T3 Code. A second run resumes at the first stage that is not done and writes nothing when all are
  done.
- Every start compares the VM tool's effective configuration with the embedded template and refuses
  any difference, a host folder, a host-wide override, or a forward other than T3 Code's.
- The guest loads a firewall before its network and before any guest user process, and the guest
  user has no root to change it. The guest reaches the internet, the model hub and the telemetry
  receiver, and no other private or fleet address and no host loopback service.
- `rune vm doctor NAME` checks every stage and changes nothing. `rune vm stop NAME` holds the VM
  stopped. `rune vm` lists the VMs that carry rune's id.
- A supervisor job, which the provisioning repository registers, runs `rune vm up NAME
  --supervised` and keeps the VM up through the same checks.

## First slice

This branch carries the template, the guest scripts, the pins, `list`, `up` with its stages,
`--supervised`, `doctor`, `stop`, and tests with a stand-in `limactl` and `secretspec`. The rune
build for aarch64 Linux, capture in the guest, the guest network probes of `doctor`, Proxmox and
cua, and the acceptance run follow in `tasks.md`.

## Capabilities

- agent-vms-from-one-command (new)

## Impact

- New command module `src/cli/vm/`, routed from `src/cli/mod.rs`, and a `vm` section in the user
  configuration (`vm.profiles`, `vm.tool`).
- New embedded files under `templates/vm/`.
- State under `~/.local/state/rune/vm/`: the lock, `prepared` and `held` of each VM.
- README, CHANGELOG, `docs/Command Map.md`, and the help text.
- The provisioning repository's VM recipes and scripts retire after the acceptance run; it keeps
  installing Lima and registering the job.
- Out of scope: making hub clients and keys, which the owner does on the hub; deleting a VM;
  upgrading a VM in place; a VM of another account; computer use in the guest.
