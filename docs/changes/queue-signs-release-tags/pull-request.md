Remove the two review seals from `rune sign`, keep the signing queue, and let a session queue a release tag for the owner's key.

## Plan

The owner's key signs releases only, and pull requests no longer carry an open-seal or a merge-seal. The queue stays: a session prepares the work, and the owner signs it in one sitting. A release tag is now the work that needs the key, so it becomes a queue request.

## Changes

- Remove `rune sign open`, `submit`, and `adopt`, the `open` and `merge` request kinds, and `--seal`, `--pull-request`, and `--keys-ref` from `rune sign --verify`.
- Print the help for `rune sign` alone instead of writing a signed seal commit.
- Add `rune sign queue --tag <TAG> <COMMIT> --receipt <FILE>`. At `next` or `all` the owner answers once, and the queue creates the signed annotated tag, verifies it against `KEYS`, and pushes it to `origin`.
- Add `--tag` to `rune sign show` and `rune sign drop`, and prune a tag request once the tag exists or no branch holds the commit.
- Read an `open` or `merge` record from an older queue as `retired`, which lists as stale and prunes.
- Delete `src/cli/sign/seal.rs`, `verify.rs`, and `queue/{open,gh,ledger}.rs`, add `queue/tag.rs`, and drop the Windows-only `getrandom` dependency.
- Add `docs/changes/queue-signs-release-tags/` with REMOVED and ADDED deltas.
- Sync the ceremony files to skeleton `2c8fb6c0` through `copier update`: no `owner-seal` workflow, no `scripts/verify-seal`, and no signature check on a direct push to `main`.
- Merge main at 0.8.0. `## [Unreleased]` holds the entries of this change above the 0.8.0 section.

The embedded skeleton under `templates/skeleton/` is not part of this change. It stays at `d7c9bdf7` and still writes the `owner-seal` workflow into a project that `rune init` creates. A separate change updates it.

## Testing

All on the merged tree, in a mirror of the branch.

- [x] `cargo test --locked --workspace --all-features`: 2980 passed, 0 failed, 1 ignored, in 56 test binaries. `tests/sign_queue.rs` (54 tests) covers each removed form refusing and a tag request through queue, show, drop, prune, and a signing run with a fake gpg.
- [x] `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` and `cargo fmt --all --check` clean.
- [x] `rune spec validate queue-signs-release-tags` and `rune docs check` pass.
- [ ] A recorded proof: the real `rune` queues and signs a tag, and another model approves the record.

## Release Notes

- **Breaking:** Remove `rune sign open`, `submit`, and `adopt`, and queue release tags with `rune sign queue --tag`.
