---
status: proposed
---

# Queue signs release tags

## Why

On 2026-11-29 the owner decided that the hardware key signs releases only. Agents push their own pull requests, and later they may merge them. The skeleton change `retire-review-seals` removes the open-seal, the merge-seal, the `owner-seal` check, and the signature check on a direct push to `main`. `rune sign` still carried the commands that wrote and checked the two seals.

The owner kept `rune sign` and its signing queue, and chose to put release tags into the queue. A session prepares work for the key, and the owner signs it in one sitting. A release tag is the work that now needs the key, and a session could not queue one.

## What Changes

- `rune sign open`, `rune sign submit`, and `rune sign adopt` are removed, with the request kinds `open` and `merge`.
- `rune sign --verify` loses `--seal`, `--pull-request`, and `--keys-ref`. It still checks one tag or commit signature against `KEYS`.
- `rune sign` alone prints its help and writes no commit. It wrote an empty signed seal commit and pushed it.
- `rune sign queue --tag <TAG> <COMMIT> --receipt <FILE>` records a `tag` request. At `rune sign next` or `rune sign all` the owner sees the tag and the commit and answers once. The queue then does what `rune sign --tag <TAG> <COMMIT>` does: it creates the signed annotated tag, verifies it against `KEYS`, and pushes that one tag to `origin`.
- `rune sign show --tag <TAG>` and `rune sign drop --tag <TAG>` select a tag request. `rune sign queue --prune` removes tag requests as it removes the others. A tag request is stale once the tag exists or no branch holds the commit.
- `queue`, `next`, `all`, `show`, `drop`, `--prune`, the `head` and `range` kinds, `--amend`, `--tag`, and `--verify` stay.

## Capabilities

### New Capabilities

- `queue-signs-release-tags`: a session queues a release tag with a receipt, the owner signs it from the queue, and the queue verifies and pushes it. The signer writes nothing when a call names no request.

### Modified Capabilities

- `owner-key-seals-merges`: loses Seal Commit and Seal Freshness. Tag Sealing and Verification stay.
- `protect-signing-with-mutex`, `queue-signs-whole-ranges`, and `sign-with-trusted-keys`: one or two requirements each named a seal. Each is removed and added again without the seal.

### Removed Capabilities

- `owner-key-marks-draft-ready`
- `scorecard-admits-the-merge`
- `every-seal-gets-verified`

## Impact

- `src/cli/sign/seal.rs`, `src/cli/sign/verify.rs`, and `src/cli/sign/queue/{open,gh,ledger}.rs` are deleted. `src/cli/sign/queue/tag.rs` is new. The Windows-only `getrandom` dependency goes with the seal nonce.
- The request record gains kind `tag` and an optional `tag` field, and a tag request writes no `bookmark` field. A queue directory from an earlier version may hold `open` or `merge` records. They read as kind `retired`, list as `stale`, and prune.
- The JSON line of `rune sign queue <bookmark> --json` no longer carries a `coverage` key, which only a merge request filled.
- No capability in this change has a canonical specification yet: each one lives in a change that is not archived. The validator cannot apply a MODIFIED delta to such a capability, so this change uses REMOVED and ADDED deltas only. Archive the earlier signing changes first. If this change is archived first, its REMOVED deltas are skipped, and the later archives add the seal requirements again.
- The copier sync to skeleton `2c8fb6c0` on this branch removes the `owner-seal` workflow, `scripts/verify-seal`, and `scripts/verify-range-signatures` from the root of this repository. That workflow ran `scripts/verify-seal`, and no workflow called `rune sign --verify --seal`.
- The embedded skeleton under `templates/skeleton/` stays at `d7c9bdf7` and still carries the `owner-seal` workflow, both scripts, and a ruleset that requires `owner-seal`. So `rune init` still writes the seal checks into a new project, and no `rune` can write the seals they ask for. A separate change updates the embedded copy and `EMBEDDED_SKELETON_COMMIT`.
- CLI-0042 Sealed Review Ceremony Commands describes removed commands, and CLI-0041 Signing Queue names `submit` in its audit note. Both records stay as history.
- The recorded proofs under `docs/proofs/` for the seal changes stay as records. Their scenes call commands that no longer exist, so a new run of those proofs fails.
