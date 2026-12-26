# Command Map

How the overlapping command families relate, so the right tool is obvious.

## Running coding tools and skill scripts

- `launch` opens an interactive coding-tool session. It inherits terminal input and output, forwards native arguments, and permits terminal wrappers such as tmux.
- `run` executes a coding tool noninteractively. It reuses launch profiles and middleware, applies an explicit access mode, captures the final answer, and supervises the child process group. No timeout is applied unless requested.
- `exec` runs a script bundled with a skill through the runtime contract declared by that skill.
- `ask` sends a judging model a question set about one text and prints typed answers. A judging model is not a harness: it runs no process and keeps no conversation, so `run` and `launch` refuse it by name.

Use `launch` when a person will interact with the provider, `run` when automation needs a provider answer, `ask` when a step needs typed answers about a text, and `exec` when the executable belongs to a skill.

## Deploying content

`install` is the user-facing verb: it assembles, deploys, and prunes in one
pass. The rest are its plumbing, useful when one stage is being debugged:

- `assemble`: transforms source into `build/` and stops. Builds into a
  staging tree and swaps only on success, so a failed run keeps the previous
  `build/` intact.
- `deploy`: copies an existing `build/` into provider targets and updates
  each target's `.manifest`.
- `copy`: verbatim copy with provenance but no transforms. For content that
  must land byte-identical.

Mutating commands hold a per-target lock. See [Exit Codes](Exit%20Codes.md).

## Checking health

The five check commands form a ladder. Run them in this order when something
looks wrong:

1. `validate`: is the source well-formed? (schemas, lint)
2. `status`: what does the deck intend? (specs, changes, deployments)
3. `drift`: does the deployment match the build? (diffs, missing files)
4. `doctor`: is the deployment intact? (`--verify` to fail CI. Doctor never
   writes, it names `rune repair` when something is repairable)
5. `provenance`: where did this deployed file come from? (forensics)

`bench doctor`, `spec doctor`, and `adopt doctor` are the same idea scoped to
their own subsystems. `adopt doctor` verifies pending external sessions and
reviewed adopt sidecar digests, and requires the sidecar holder and its
recorded `subject.name` to agree. Legacy review ledgers are migration
warnings, not final authority.

`repair` is the one command that writes to fix doctor findings: it trashes
orphan reviewed sidecars into `.trash/<stamp>/`, rewrites stale subject
names, restores missing managed files from a digest-matching build, and
quarantines deployment orphans. `--dry-run` prints the plan. A reviewed
subject whose bytes changed is not a repair. `adopt reseal --artifact <path>`
endorses the edit instead. `move <from> <to>` relocates one reviewed
artifact with its sidecars and records `transferredFrom: <artifact>@<commit>`.

## Keeping sessions

- `session capture`: one harness session into the data folder, scoped by
  id when the caller knows it. The `session-capture` hook handler starts it
  detached, and `run` and `launch` call it after the harness exits.
- `session sweep`: every source, the plans, the daily database backup, and
  the debt reconciliation. launchd runs it every hour.
- `session debt`: the records of session files whose copy failed, open
  first. `doctor` prints their count.

## Reaching interfaces

- `interface list`: the programs that start harness sessions, and whether
  each is on this machine. T3 Code is the first.
- `interface status t3code`: the provider instances in T3 Code's settings
  file, and the models that the launch profiles would own.
- `interface enable t3code --dry-run`: the plan of an installation. This
  release writes nothing, and `enable` without `--dry-run` refuses.

## Bringing content in

- `import`: one-shot: fetch, align, write provenance sidecars, done.
- `adopt`: the reviewed path over the same import: a block-by-block external
  session (`start`, `next`, `verdict`, `finalize`) that seals final digests and
  concise review metadata into adopt/v1 sidecars, then removes the temporary
  block state. Content that will ship to other people goes through `adopt`.
  scratch experiments can use `import`.

## Running agent VMs

- `vm up NAME`: the owner's one command. It creates a Linux VM from the
  template that rune embeds, prepares the guest on its first boot, checks
  readiness, places the VM's hub keys when it runs in a terminal, and
  prints a T3 Code pairing code. A second run resumes at the first stage
  that is not done. `--supervised` is the start that a supervisor job runs.
- `vm doctor NAME`: every check of every stage. It writes nothing.
- `vm stop NAME`: holds the VM, so its job does not start it, then stops it.
- `vm`: the VMs that carry rune's id.

Every start compares the VM tool's configuration of the instance with the
template and refuses any difference, a host folder, or a host-wide
override. Lima is the first VM tool.
