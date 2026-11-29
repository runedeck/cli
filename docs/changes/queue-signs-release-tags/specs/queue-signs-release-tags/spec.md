## ADDED Requirements

### Requirement: A session queues a release tag request

When a session asks, the queue MUST record a request for a release tag on a commit that the session names. The request MUST carry a request id, the tag name, the commit's identity fields, the receipt path with its digest, and the request time. The receipt MUST name the commit and end with a passing exit line, as the receipt of a head request does. Recording MUST NOT write a tag and MUST NOT sign anything.

#### Scenario: Tag queued after a passing check

- **WHEN** a session queues tag `v1.2.3` on a commit with a receipt that names the commit and ends with `exit=0`
- **THEN** a request exists for the tag with the commit's identity fields and the receipt digest
- **AND** no tag of that name exists, and the output names the owner's signing step

### Requirement: The queue refuses a tag request it cannot trust

The queue MUST refuse a tag request that names no receipt, a receipt that does not name the commit, or a receipt whose last line is not a passing exit line. It MUST refuse a name that is not a valid tag name, a tag that already exists, and a commit that no branch holds. It MUST refuse a tag that already has a request that is not stale. A refusal MUST record nothing.

#### Scenario: Tag already exists

- **WHEN** a session queues a tag whose name the repository already has
- **THEN** the queue exits nonzero, names the existing tag, and records nothing

#### Scenario: Receipt checked a different commit

- **WHEN** the receipt does not contain the id of the commit to tag
- **THEN** the queue exits nonzero, names the commit, and records nothing

### Requirement: The signer asks the remote before the key

Before the owner's key is used for a tag request, the signer MUST confirm that the remote has no tag of that name and that a push to the remote can authenticate. When either check fails, the signer MUST sign nothing and MUST leave the request current.

#### Scenario: Remote already has the tag

- **WHEN** the remote holds a tag of the requested name and the repository does not
- **THEN** the signer names the remote tag, writes no tag, and does not use the key

### Requirement: The signer reaches the remote with the owner's settings alone

A session controls the repository's configuration. When the signer lists, fetches from, or pushes to the remote, it MUST read no transport setting from that configuration: no program for either side of the connection, no rewrite of the address, and no proxy. It MUST take the remote's address from the configuration as data, show that address to the owner before the key, and push to the same address.

#### Scenario: Repository names a transport program and rewrites the address

- **WHEN** the repository's configuration names a program for the connection and rewrites the remote's address to another repository
- **THEN** the program never runs, the view names the recorded address, and the tag reaches that address alone

### Requirement: A direct request takes the queue's protection

The owner can ask the signer directly for a release tag, or for a new signature on the head commit, with no request in the queue. For both, the signer MUST sign with the owner's program and key, MUST run no program or hook that the repository configures, and MUST reach the remote with the owner's settings alone. It MUST verify the result against the trusted-key file before it publishes anything, and MUST push the object it verified.

#### Scenario: Repository configures a signing program for a direct tag

- **WHEN** the owner signs a tag directly in a repository whose configuration names a signing program, a hook, and a transport program
- **THEN** the owner's program signs, none of the three runs, and the remote receives the verified tag

#### Scenario: Direct signature from another key

- **WHEN** the new signature of a direct request does not match a key in the trusted-key file
- **THEN** the signer publishes nothing, and the tag or the branch is as it was

### Requirement: The owner signs a queued tag at the key

For a tag request the signer MUST show the tag, the commit with its author and subject, the remote, and the receipt, and MUST read one acknowledgment. Then it MUST create an annotated tag on the recorded commit, signed with the owner's key. The signing program and the key MUST come from the owner's user-scope configuration. The signer MUST NOT run a signing program or a hook that the repository configures. The retry rule of a head request applies.

#### Scenario: Owner declines

- **WHEN** the owner answers anything other than yes
- **THEN** no tag exists, the request stays current, and the signer exits nonzero

#### Scenario: Repository names a signing program

- **WHEN** the repository's own configuration names a signing program and installs a hook
- **THEN** the owner's program signs the tag, and neither the repository's program nor its hook runs

### Requirement: A signed tag is verified and pushed

After signing, the signer MUST confirm that the tag is an annotated tag on the recorded commit. It MUST verify the tag's signature against the trusted-key file of the protected branch. It MUST then push that one tag to the remote, and record the signed tag under the request id. A tag that fails a check MUST be removed, and the request recorded as failed. A push that fails MUST be recorded as a failure that names the step the owner takes by hand.

#### Scenario: Tag signed and pushed

- **WHEN** the owner acknowledges a current tag request and the key signs
- **THEN** the signed annotated tag exists on the recorded commit and on the remote
- **AND** the remote received that one tag and nothing else

#### Scenario: Signature from another key

- **WHEN** the signature on the new tag does not match a key in the trusted-key file
- **THEN** the signer removes the tag, pushes nothing, records the request as failed, and exits nonzero

#### Scenario: Tag name moved after the check

- **WHEN** another session points the tag name at another object after the signer verified the signature
- **THEN** the remote receives the object that the signer verified

### Requirement: A tag request goes stale when its tag exists or its commit is gone

A queued tag request MUST show as `stale` once a tag of its name exists, or once no branch holds its commit. The signer MUST skip a stale tag request, report it, and exit nonzero. A signed tag request MUST show as `signed` while the tag names the signed object, and as `moved` after that. A tag request rewrites no commit, so it MUST NOT block another request.

#### Scenario: Tag made by hand

- **WHEN** a tag of the requested name appears after the request was recorded
- **THEN** the request lists as `stale`, and the signer skips it and leaves the tag as it is

#### Scenario: Commit rewritten

- **WHEN** a rewrite takes every branch off the commit that the request names
- **THEN** the request lists as `stale` and no tag is written

### Requirement: Tag requests are inspected, withdrawn, and pruned

Inspection and withdrawal MUST select a tag request by its tag name or by its request id. A tag name MUST NOT select the request of a bookmark with the same name. Inspection MUST print the tag, the commit, the receipt, and the state. Pruning MUST remove stale, signed, moved, and failed tag requests, each with the queue's copy of its receipt, and MUST report each removal.

#### Scenario: Tag request withdrawn

- **WHEN** a session withdraws the request for tag `v1.2.3`
- **THEN** the request and the queue's copy of its receipt are gone, and no tag was written

#### Scenario: Stale tag request pruned

- **WHEN** the owner prunes the queue while a tag request is stale
- **THEN** pruning removes the request and names the tag

### Requirement: The signer does nothing without a request

The signer MUST accept a release tag request, a request to sign the head commit again, a verification request, or a queue step. Called with none of them, it MUST print its usage and MUST write no commit and no tag. It MUST refuse a request to open, submit, or adopt a pull request, and a request to verify a seal, as a usage error.

#### Scenario: Call names no request

- **WHEN** the owner calls the signer with no option and no queue step
- **THEN** the signer prints its usage, exits nonzero, and writes no commit

#### Scenario: Call names a removed seal request

- **WHEN** a session calls the signer with a request to open, submit, or adopt a pull request, or to verify a seal
- **THEN** the signer exits nonzero with a usage error and changes nothing

### Requirement: A request of a removed kind stays readable

A queue written by an earlier version can hold an open-seal or a merge-seal request. The queue MUST list such a request as `stale`. The signer MUST NOT sign it. Withdrawal and pruning MUST remove it, and no step for another request may fail because of it.

#### Scenario: Seal request left in the queue

- **WHEN** the queue holds a request of a seal kind beside a current head request
- **THEN** the listing shows the seal request as `stale`, the signer signs the head request, and pruning removes the seal request
