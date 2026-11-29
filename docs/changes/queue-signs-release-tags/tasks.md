# Tasks

## 1. Implementation

- [x] 1.1 Remove `rune sign open`, `submit`, and `adopt`, the kinds `open` and `merge`, and `open.rs`, `gh.rs`, `ledger.rs`, `seal.rs`, and `verify.rs`
- [x] 1.2 Remove `--seal`, `--pull-request`, and `--keys-ref` from `rune sign --verify`, and the seal commit of `rune sign` alone
- [x] 1.3 Kind `tag` in the store, `--tag` on `rune sign queue`, and the queue refusals
- [x] 1.4 `derive` for a tag request: `stale` once the tag exists or no branch holds the commit, `signed` and `moved` by the tag object
- [x] 1.5 `rune sign next` and `all` for a tag: the remote check, the view, one answer, `git tag --sign` under the pinned gpg settings, the read back, the `KEYS` check, and the push
- [x] 1.6 `--tag` on `rune sign show` and `rune sign drop`, and tag requests in `--prune`
- [x] 1.7 Kind `retired` for an `open` or `merge` record that an earlier version wrote
- [x] 1.8 The help text, the bare help rows and their fixture, and `CHANGELOG.md`
- [x] 1.9 `rune sign --tag` through the queue's sign, verify, and push functions, and `rune sign --amend` as a signed copy written in the transport git

## 2. Verification

- [x] 2.1 Parser tests: `rune sign` alone, each removed form, each kept form, and the tag forms
- [x] 2.2 Unit tests: the tag record, the tag states, a tag request that blocks nothing, and a record of a removed kind
- [x] 2.3 Integration tests in `tests/sign_queue.rs` with a fake gpg: a tag queued, shown, signed, verified, pushed, and pruned. The queue refusals, a drop, both stale cases, a decline, a tag the remote already has, a cancel and a timeout, a key outside `KEYS`, a repository-level gpg program and hook, a signed push, `push.followTags` for the queued and the direct tag push, a tag ref that moves after the check, a transport program and a URL rewrite in the repository's config, and an old seal record
- [x] 2.4 `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, and `cargo test --workspace --all-features`
- [x] 2.5 `rune spec validate queue-signs-release-tags` and `rune docs check`
- [ ] 2.6 Recorded proof under `docs/proofs/queue-signs-release-tags/`: the real `rune` queues and signs a tag, and another model approves the record

## 3. Rollout

- [x] 3.1 A copier sync from the skeleton removes the `owner-seal` workflow, `scripts/verify-seal`, and `scripts/verify-range-signatures` from the root
- [x] 3.2 The embedded skeleton under `templates/skeleton/` and `EMBEDDED_SKELETON_COMMIT` move to skeleton `51a2798e`, which carries no seal check

## 4. Record

- [ ] 4.1 Archive the earlier signing changes first, then this change, so the REMOVED deltas apply
