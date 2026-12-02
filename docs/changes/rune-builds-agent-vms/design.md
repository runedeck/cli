# Rune builds agent VMs: design

## Commands

| Command | Who | Does |
| --- | --- | --- |
| `rune vm` (= `list`) | any session of the account | each VM with rune's id: VM tool, state, label, port |
| `rune vm up NAME [--port P] [--pair]` | the owning account | the stages below, resuming at the first that is not done |
| `rune vm up NAME --supervised` | the supervisor job only | the checked start of a prepared VM, then it waits while the VM runs |
| `rune vm doctor NAME` | any session of the account | read-only: every check of every stage |
| `rune vm stop NAME` | the owning account | hold, stop, and wait until the VM tool reports it stopped |

The stages of `up`, each `ok` or the exact next step:

1. **created**: the instance exists with rune's id (8 random hex characters).
2. **prepared**: the first boot ran the guest scripts and readiness passed once.
3. **ready**: this boot's marks, the guard's mark, and the T3 Code server answers on the forward.
4. **keys**: both harness settings already hold what rune writes, and the hub lists each profile's
   model to its key file, asked from the guest. Only `up` in a terminal places keys. Otherwise the
   stage is pending.
5. **link**: once the keys are in place and no code was printed yet, `up` prints a T3 Code pairing
   link for the owner to enter in the host's T3 Code. T3 Code names the guest's own address, which
   the host cannot reach, so rune puts the forward's `127.0.0.1:<port>` in its place; only such a
   link of T3 Code's output leaves the guest. `--pair` prints a new one. rune never reports the
   link as verified.

## Stored files

| What | Where | Note |
| --- | --- | --- |
| Lima template | `templates/vm/lima/agent-linux.yaml` | pinned images by digest, `vmType: vz`, `hostLoopback: false`, one forward and two `ignore` rules |
| Guest scripts | `templates/vm/guest/{guard,system,user,ready,keys}.sh` | shared by every VM tool |
| Pins | `templates/vm/pins.yaml` | each version and sha256 with its source; copied into a new instance's params |
| Instance record | the VM tool's own metadata | id, label, port, hub and receiver addresses, pins |
| State | `~/.local/state/rune/vm/<name>.lock`, `<id>.created`, `<id>.prepared`, `<id>.paired`, `<id>.held` | digests of the configuration at create and at the first readiness, the mark of a printed pairing code, the reason of a hold |
| Config | `vm.profiles` (one launch profile per harness), `vm.tool` | the hub address and the key names come from the profiles |

The receiver is `launch.middleware.otel.endpoint` when it is not a loopback address; otherwise the
guest sends no telemetry. The VM's keys are read under the profile's key name with `_VM_<ID>`
appended, through rune's secret reader, manifest and profile; `up` prints both names for the owner
to declare. The reader never consults the process environment or the env file for them.

## VM tools

| Operation | Lima 2.3 | Proxmox (later) | cua (later) |
| --- | --- | --- | --- |
| inspect: state, id, configuration | `limactl list --json`, the instance's `lima.yaml`, `$LIMA_HOME/_config` | the API's VM config | missing |
| create from the template | the rendered template on stdin to `limactl create --name NAME -` | clone a cloud-init template | missing |
| start | `limactl start NAME`; under the job `limactl start --foreground NAME` | the API, start on boot off | missing |
| stop | `limactl stop NAME` | the API | missing |
| exec a fixed script as argument, stdin for data | `limactl shell --workdir / NAME bash -c SCRIPT` | SSH with a key that the clone carries | missing |
| endpoint on host loopback | the template's forward | an SSH forward that the job keeps | missing |

A VM tool with a missing operation cannot create a VM. A command finds a VM by its id across every
installed tool, and a name on two tools is an error.

## The checked start

One operating-system file lock per name serializes every start and stop; it holds while its process
lives, however long a first boot takes. A start refuses when the instance lacks rune's id; when its
whole configuration differs from the embedded template rendered with its own values, so an added
key such as `ssh` or `plain` is a difference too; when a param holds a value its kind does not
allow, because params reach root's firewall and shell lines; when `$LIMA_HOME/_config/default.yaml`
or `override.yaml` sets any key; or when the configuration differs from the digest rune recorded at
create (`created`) or at the first readiness (`prepared`). The supervised start checks `held`
first, so a held VM ends the job with success before any other check. Readiness is the guest's
check and an HTTP answer through the host's forward. A failed readiness stops the VM, waits for
"stopped", writes `held` with the reason, and names each cleanup step that failed. The owner's `up`
without a job uses the normal start, which keeps the VM up after the terminal closes.

## Keys

The owner makes the hub client `agent@vm-<id>` and places its two keys in the owning account's store.
`up` in a terminal, with the ready stage passed, reads each key, asks the hub for its model list with
it, and reports a failure by stage, profile and category, never with response text. `keys.sh` takes
both keys on stdin, writes a new folder of mode 700 with files of mode 600, and swaps the link
`~/.config/agent/keys` to it with one rename. The Claude Code settings get the hub address and an
`apiKeyHelper` that reads the link; the Codex config gets the hub provider and an auth command that
reads it. Neither file holds a key.

## Network

| Direction | Rule |
| --- | --- |
| host to guest | the T3 Code port only, on the host's 127.0.0.1 |
| guest inbound | loopback, replies, and the VM tool's SSH from its manager address |
| guest to host loopback | none |
| guest to private and fleet addresses | only the resolver, the hub and the receiver; 10/8, 172.16/12, 192.168/16, 100.64/10, 169.254/16, fc00::/7 and fe80::/10 are denied |
| guest to internet | allowed: packages and git remotes |

`guard.sh` runs as root early in every boot, before the system and user scripts. It writes the rules,
a `rune-vm-guard.service` that loads them and removes the guest user's sudo rule, and drop-ins that
make the network service and `user@.service` require it. A failed load takes every interface but
loopback down. The guard writes `/run/rune-vm/guard.ok`, which readiness and the T3 Code unit need.

## Projects

T3 Code's client groups the projects of every linked environment under one key when the grouping
mode is "repository", its default. The server derives that key from the checkout's normalized git
remote URL (`RepositoryIdentityResolver`, `projectGrouping.ts`). A guest checkout cloned from the
same remote therefore joins the host's project, once the guest's T3 Code has a project for that
folder. A later task lets `up` clone named repositories into `~/work/<repository>` and register
each as a project in the guest. Cloning a private repository needs a guest git credential.

## Owner decisions this design leaves open

- Fresh owner authorization for the key step beyond a terminal.
- Whether a packet may leave during the first boot before the guard runs.
- Host and fleet addresses outside the denied ranges, such as a public address of the host.
- Where VM keys live: the owning account's store, or a store address per client.
- Which repositories a VM clones, and which git credential the guest gets for them.
