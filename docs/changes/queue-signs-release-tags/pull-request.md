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

## Testing

- [x] `cargo test --locked --workspace --all-features`: 2980 passed, 0 failed, 1 ignored. `tests/sign_queue.rs` covers each removed form refusing and a tag request through queue, show, drop, prune, and a signing run with a fake gpg.
- [x] `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` and `cargo fmt --all --check` clean.
- [x] `rune spec validate queue-signs-release-tags` and `rune docs check` pass.
- [ ] A recorded proof: the real `rune` queues and signs a tag, and another model approves the record.

## Release Notes

- **Breaking:** Remove `rune sign open`, `submit`, and `adopt`, and queue release tags with `rune sign queue --tag`.
