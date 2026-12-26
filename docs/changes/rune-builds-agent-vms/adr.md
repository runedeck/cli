---
title: "Agent VMs come from rune"
description: "rune builds, checks and connects agent VMs from a template it embeds per VM tool, with one checked start path, a guest firewall that the agent cannot change, and an owner-run key step"
type: adr
category: cli
tags:
    - cli
    - vm
    - lima
    - isolation
status: proposed
created: 2026-12-02
updated: 2026-12-02
author: "Claude Opus 5.5 (claude-opus-5-5)"
project: rune-cli
related:
    - "CLI-0015 Git-Style External Command Dispatch"
    - "CLI-0028 Setup Plan and Apply"
    - "CLI-0045 Launch Secrets Through Secretspec"
responsible: []
accountable: []
consulted: ["gpt-6.2-astra", "gpt-6.2-sol"]
informed: []
upstream:
    - "https://lima-vm.io/docs/templates/"
---

# Agent VMs come from rune

## Context and Problem Statement

An agent that runs without approval checks needs its own machine: a guest that sees no host folder,
reaches no host service, and can be rebuilt. Shell scripts in a provisioning repository build such a
guest with Lima and prove the flow on one kind of machine. They sit outside the tool that already
holds launch profiles, secrets and session capture, and they know one VM tool only.

## Decision Drivers

- One command that a fresh machine can repeat, and a second run that changes nothing
- Code and checks decide; a model is never needed to build or check a VM
- No host folder, loopback only, no key in arguments, logs or repositories, and a failed setup that
  fails the start
- rune's existing launch profiles, secret reader, model check and output contract
- A second VM tool fits without a second path for each feature

## Considered Options

1. **A built-in command family with an embedded template per VM tool.**
2. **An external `rune-vm` command** through git-style dispatch, shipped beside the templates.
3. **Keep the provisioning scripts** and call them from rune.

## Decision Outcome

Option 1. The owner wants VM creation in the rune CLI on every machine, and the feature needs rune's
launch profiles, secret reader, model check, `--json` contract and exit codes. External dispatch is
for verbs that a module or a user owns, and rune ships none itself. Option 3 keeps a second home for
the flow and its tests.

The word for Lima, Proxmox and cua is **VM tool**, because "provider" already has two meanings in
rune. A VM tool supplies a fixed set of operations; every feature uses only those. The tool's own
instance metadata is the record of a VM, so rune keeps no second copy that can drift.

## Consequences

- A start refuses any difference between the instance and the embedded template, so a template
  change in a later rune leaves older VMs stopped and intact until the owner creates new ones.
- The guest user has no `sudo`. An agent that needs a system package asks the owner, who adds it to
  the template.
- The guest reaches the internet. Only private and fleet addresses are limited, so a model can still
  send data to a public address.
- Session records stay in the guest until capture may pull from another host, which needs its own
  change.
- rune adds an aarch64 Linux build to its releases, so that the guest can run rune.
