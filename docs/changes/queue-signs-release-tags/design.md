# Queue signs release tags: design

## Approach

The [proposal](proposal.md) states the scope. The [delta specification](specs/queue-signs-release-tags/spec.md) states the behavior in role terms. This file maps each requirement to the command, the flags, and the strings that implement it.

A tag request is a head request that names a commit and no bookmark. The receipt check, the queue's copy of the receipt, the claim, the repository lock, the retry rule, and the `KEYS` check apply unchanged. What differs is the object the key signs: an annotated tag, which jj does not write. So git signs it, with the owner's gpg program and key pinned on the command line.

## Flag shape

`rune sign --tag <TAG> [COMMIT]` already names the tag with a flag and the commit with the positional argument. The queue form keeps that order and adds the receipt that every queued request needs.

| Step | Command |
| --- | --- |
| A session queues a tag | `rune sign queue --tag <TAG> <COMMIT> --receipt <FILE> [--repo <DIR>] [--json]` |
| The owner signs | `rune sign next`, `rune sign all` |
| Inspect one tag request | `rune sign show --tag <TAG> [--repo <DIR>] [--json]`, or `rune sign show --id <REQUEST>` |
| Withdraw one tag request | `rune sign drop --tag <TAG> [--repo <DIR>]`, or `rune sign drop --id <REQUEST>` |
| Remove finished and stale requests | `rune sign queue --prune` |

- The positional argument of `rune sign queue` is `<BOOKMARK|COMMIT>`. Without `--tag` it is the bookmark of a head or range request. With `--tag` it is the commit to tag.
- `<COMMIT>` is required. The direct command defaults to `HEAD`, and a queue shared by several workspaces has no `HEAD` that belongs to the session. `<COMMIT>` is a commit id, in full or as a prefix of seven or more characters, or a bookmark. The request records the full commit id.
- `--tag` on `queue` conflicts with `--range` and `--prune`. `--tag` on `show` and `drop` conflicts with the bookmark argument and with `--id`.
- A tag request and a bookmark request are different subjects. `rune sign show v1.2.3` selects a bookmark named `v1.2.3`, and `rune sign show --tag v1.2.3` selects the tag request.
- Every line that named a bookmark prints `tag <TAG>` for a tag request: `queued <id> tag v1.2.3 at <short id>`, `signed tag v1.2.3 <tag object id>`, `skipped: stale tag v1.2.3`, `pruned <id> tag v1.2.3 (stale)`, `dropped <id> tag v1.2.3`. A ref name holds no space, so no bookmark prints that way.

## Request kinds

| Kind | Queued by | At the key | Pushed by |
| --- | --- | --- | --- |
| `head` | `rune sign queue <BOOKMARK>` | `jj sign` of the head, in place | the owner |
| `range` | `rune sign queue <BOOKMARK> --range` | one `jj sign` run over the range, after one answer | the owner |
| `tag` | `rune sign queue --tag <TAG> <COMMIT>` | `git tag --sign`, after one answer | the queue, that one tag, to `origin` |
| `retired` | an earlier version, as `open` or `merge` | never signed | never |

The record of a tag request holds `"kind": "tag"`, `"tag": "<TAG>"`, the commit's identity in `head`, and the receipt. It holds no `bookmark` field. After the key, `signed_commit` holds the id of the signed tag object.

## Commands

| Role | Command |
| --- | --- |
| The queue resolves the commit | `jj git export`, then `git rev-parse --verify <id>^{commit}`, else `git rev-parse --verify refs/heads/<name>^{commit}` |
| The queue checks the name | `git check-ref-format refs/tags/<TAG>`, and a refusal of a name that starts with `-` |
| The queue checks that a branch holds the commit | `git for-each-ref --count=1 --contains <commit> refs/heads/ refs/remotes/` |
| The signer reads the destination | `git config --get-all remote.origin.pushurl`, else `git config --get-all remote.origin.url`. One value is the destination. No value, several values, or a value that starts with `-` is a refusal |
| The signer asks the remote | `gh auth status --hostname <host>` for an HTTPS URL, and `git ls-remote --refs <url> refs/tags/<TAG>` through the transport git |
| The owner answers | one `y` from `/dev/tty`, or from the file `RUNE_SIGN_TTY` names in tests |
| The signer signs the tag | `git -c core.hooksPath=<empty dir> -c gpg.program=<owner's program> -c gpg.openpgp.program=<owner's program> -c gpg.format=openpgp tag --sign --message=<TAG> --local-user=<owner's key> <TAG> <commit id>` |
| The signer reads the tag back | `git rev-parse refs/tags/<TAG>`, `git cat-file -t <object>`, `git rev-parse <object>^{commit}` |
| The signer verifies the tag | `git verify-tag --raw <object>` with the same gpg pins, and the fingerprint looked up in `KEYS` of `refs/remotes/origin/<main\|master\|trunk>` |
| The signer takes back a bad tag | `git update-ref -d refs/tags/<TAG> <object>` |
| The signer pushes | `git push --no-follow-tags --no-signed --recurse-submodules=no <url> <object>:refs/tags/<TAG>` through the transport git. `<url>` is the text the view showed. `<object>` is the id of the tag object that the signer verified, so a ref that moved after the check changes nothing that is sent. The three options override `push.followTags`, `push.gpgSign`, and `push.recurseSubmodules`, so the push sends that one tag and runs no gpg program |
| The signer refreshes `KEYS` | `git fetch --no-tags --no-write-fetch-head <url> +refs/heads/<main\|master\|trunk>:refs/rune/fetched` through the transport git, then `git update-ref refs/remotes/origin/<branch> <commit>` in the repository with no hooks |

The owner's program and key come from `signing.backends.gpg.program` and `signing.key` at the user scope of the jj config, as they do for `jj sign`. Without a `signing.key`, git selects the key, and the `KEYS` check refuses a signature from any other key.

## The transport git

The repository's git config belongs to the session, and git reads many transport settings from it. `remote.<name>.uploadpack` and `remote.<name>.receivepack` name a program for each side of a connection. `url.<base>.insteadOf` rewrites the address. `http.proxy` and `http.sslVerify` change the route and the TLS check. A pin for each key is always one key behind the next git release.

So the queue does not run a listing, a fetch, or a push in the repository. It makes a git directory of its own for each call, in a temporary folder, with `HEAD`, a config that holds `core.bare` alone, and an empty `hooks/` folder. It runs `git --git-dir <that folder>` with `GIT_OBJECT_DIRECTORY` set to the repository's object store. That git reads the owner's system and user config and no config of the repository. A fetch writes its objects into the repository's object store, and a push reads them from there.

| Setting | Value | Why |
| --- | --- | --- |
| The remote | the URL, never the name `origin` | No `remote.<name>` section applies to a URL that the config does not name |
| `GIT_ALLOW_PROTOCOL` | `file:git:http:https:ssh` | A URL such as `ext::<command>` or `<helper>::<address>` would start a program that the URL names |
| `gc.auto`, `maintenance.auto`, and `--no-auto-maintenance` on the fetch | `0`, `false` | The object store is the repository's, and this git directory holds almost none of its refs. An automatic gc would judge the repository's objects unreachable and prune them |
| `core.hooksPath` | the empty `hooks/` folder | No hook runs, the owner's own hooks included |
| `core.sshCommand`, `core.askPass`, `core.gitProxy` | `ssh`, empty, empty | As before this change |
| `credential.helper` | the system and user helpers, then `gh auth git-credential` | As before this change |
| `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_COMMON_DIR`, `GIT_NAMESPACE`, `GIT_ALTERNATE_OBJECT_DIRECTORIES` | removed | A variable that names another repository would bring its config or objects back |

The URL comes from the repository's config as data. The view shows it as `push to origin <url>`, and the push takes the same text, so a config that changes while the owner reads moves nothing. An `insteadOf` rule in the owner's own user config still applies, because the owner wrote it.

## The direct forms

`rune sign --tag <TAG> [COMMIT]` and `rune sign --amend` are the owner's commands with no request in the queue. They read no setting of the repository's git config where the queue reads none. Both open the repository as a jj workspace when the folder is one, and as a plain git checkout otherwise.

| Part | `rune sign --tag` | `rune sign --amend` |
| --- | --- | --- |
| The gpg program and key | The owner's: the user-scope jj config in a jj workspace, the user-scope git config in a plain checkout | The same |
| The signing | `git tag --sign` with the gpg pins and no hooks, the function the queue calls | `git commit-tree -S` in the transport git: the same tree, parents, author, and message, with the owner as committer |
| The check | The tag object is an annotated tag on the commit, and its signature is from a key in `KEYS` of the protected branch on `origin`. A tag that fails is removed | The new commit's signature is from a key in `KEYS`, before the branch moves. A commit that fails changes nothing |
| The destination | The URL of the push remote, read as data. The command prints it before it signs | The same |
| The push | The verified tag object by its id, through the transport git | The new commit by its id, through the transport git, under a lease on the commit the remote held at the last fetch |
| The prompt | None: the owner named the tag and the commit | None |

`rune sign --tag` shares the function `create_verify_push` in `tag.rs` with the queue, so the two cannot drift apart. `COMMIT` is a commit id or a bookmark, as in the queue, or else a revision of the checkout such as `HEAD`, which is the default.

`rune sign --amend` does not run `git commit --amend`. That command reads the index, the work tree, the hooks, the filters, and the gpg program of the repository's config. The signer writes a signed copy of the head with `git commit-tree`, then moves the branch from the old commit to the copy with one compare-and-swap. The tree is the same, so the index and the work tree need no change, and staged changes stay staged. `HEAD` is detached in a jj workspace, so `--amend` works in a plain git checkout only. In a jj workspace the owner queues the head.

## States

- `current`: no tag of that name exists, and a bookmark or a remote branch holds the commit.
- `stale`: a tag of that name exists, or no bookmark and no remote branch holds the commit, or the workspace is gone. A rewrite of the commit, as signing it in place makes, takes every branch off the old id. `rune sign show --tag` prints `exists <object>` when the tag is the reason.
- `claimed`, `failed`: as for a head request.
- `signed`: the tag still names the object the key signed. `moved`: it does not.
- A tag request never lists as `blocked` or `unverified`, and it blocks no other request, because it rewrites no commit.

## Messages

- `sign.tag_exists`: `tag <TAG> already exists at <short id>`.
- Queue refusals: `<TAG> is not a tag name git accepts`, `no commit <COMMIT> in <workspace>: name a commit id or a bookmark`, `commit <short id> is on no bookmark and no remote branch: tag a commit that a branch holds`, `tag <TAG> already has request <id>: drop it or let it go stale`.
- The view has `tag`, `commit` with the author and the subject on the next line, `workspace`, `push to origin <url>`, `proof`, `kept`, and `exit`. The prompt is `sign tag <TAG> on <short id>? [y/N]`. A decline reports `declined`.
- Before the key: `stale: origin already has tag <TAG> at <short id>`, `cannot read the tags of origin: <error>`, `no credential for <url>: ...`, `no remote origin in <workspace>: a signed tag is pushed to origin`, `origin has <n> push URLs: the queue pushes a tag to one`, and `the URL of origin starts with a hyphen, and git would read it as an option`. The request stays current.
- After the key: `signature from key <fingerprint> is not in KEYS. The tag was removed`, `<short id> is not an annotated tag`, `tag object <short id> does not name commit <short id>`, and `tag <TAG> is signed at <short id> and not pushed: <error>. Push it with git push <url> <object>:refs/tags/<TAG>`. Each is recorded as a failure.
- `--json` on `queue --tag` prints `"kind": "tag"` and `"tag"`, and no `"bookmark"`. `--json` on `next` and `all` prints `"tag"`, `"commit"` (the tagged commit), `"object"` (the tag object), and `"pushed": "origin"`.

## Removed commands and code

| Removed | Path | Why nothing else needs it |
| --- | --- | --- |
| `rune sign open`, `rune sign adopt`, kind `open`, the draft flip, the nonce | `src/cli/sign/queue/open.rs`, `src/cli/sign/seal.rs` | Only the open-seal used them. The hook wrapper used the hex helper of `seal.rs` and now formats its digest itself. |
| `rune sign submit`, kind `merge`, the scorecard admission | `src/cli/sign/queue/ledger.rs`, `submit` and `merge_seal` in `src/cli/sign/queue/mod.rs` | Only the merge-seal used them. |
| Every `gh pr` and `gh api` call | `src/cli/sign/queue/gh.rs` | Only the two seals and the seal verifier read a pull request. `gh auth status` stays in `repo.rs`. |
| `rune sign --verify --seal`, `--pull-request`, `--keys-ref` | `src/cli/sign/verify.rs` | It checked the two seals. The `owner-seal` workflow ran `scripts/verify-seal`, and no workflow called this form. |
| The seal commit of `rune sign` alone | `seal_branch` in `src/cli/sign/mod.rs` | `rune sign` alone now prints its help, through `arg_required_else_help`. |
| The seal view, the empty seal commit, the bookmark moves | `view`, `seal_above`, `check_seal` in `ceremony.rs`. `empty_commit`, `move_bookmark`, `create_bookmark`, `fetch_pull_head`, `diff_stat`, `remote_url`, `file_at`, `range_subjects`, `open_for_reading` in `repo.rs` | Only the seal flows called them. |

`ceremony.rs` keeps the retry rule as `retry_at_the_key`, which `jj sign` and `git tag --sign` both run under. `owner_keys` moves from `open.rs` to `mod.rs`.

## Risks

- git signs the tag, so the gpg shim that guards `jj sign` does not see the payload. The risk the shim closes does not apply: git builds the tag object from the tag name and the full commit id that the queue passes, and no revset or alias stands between them. The signer reads the tag back and checks the commit it names.
- The tagger line of the tag takes `user.name` and `user.email` from the owner's own git config when it names them. When it names neither, git reads the repository's config, which a session can write. The signature is still the owner's. The view shows the commit and does not show the tagger.
- A push that fails after the key leaves a signed, verified tag in the repository and a failed request. The message names the push command. The checks before the key make this rare: the remote answered, it had no such tag, and the push could authenticate.
- The URL of `origin` is the session's to set. The view shows it, and the owner approves it with the tag. A URL that is a local path is a repository on the owner's machine, and its own receive hooks run when the push arrives there. The listing before the key runs no hook of that repository.
- The `KEYS` refresh reads the URL of `origin` too, before the key and with no view. A session that points `origin` at another repository changes which `KEYS` the check reads. The owner's own gpg program and key still sign, so a wrong `KEYS` can make the check fail or pass, and it cannot change who signed.
- `rune sign --verify` still reads `KEYS` from the work tree and runs `git verify-tag` or `git verify-commit` with the repository's config, its gpg program included. It signs nothing and pushes nothing.
- `rune sign --amend` rebuilds the commit from its tree, parents, author, and message. A commit with another header, such as `encoding` or the `change-id` that jj writes, is refused, because the copy would drop that header.
- A partial clone keeps its promisor remote in the repository's config, which the transport git does not read. A push from a partial clone that lacks an object fails with git's own error.
- A release tag on a commit that only a local bookmark holds publishes that commit with the tag. The queue does not require the commit to be on the remote, as `rune sign --tag` does not. The owner sees the commit before the key.
- The retry after a timeout reads gpg's own output from git's error text. git 2.54.0 prints it, and the tests ran on that version. A git that prints only `gpg failed to sign the data` gives the signer no way to tell a timeout from another failure, so it does not retry, and the request stays current.
