## REMOVED Requirements

### Requirement: The signer names each commit through the commit id function

**Reason**: The requirement names a seal, which is no longer a kind of request.

**Migration**: The first requirement below states the same rule for a head and a range.

### Requirement: A rewritten request is signed again

**Reason**: The requirement gives a rule for a rewritten seal, and no seal exists.

**Migration**: The second requirement below keeps the rule for a head and a range.

## ADDED Requirements

### Requirement: The signer names each head and range commit through the commit id function

The signer MUST name each commit it signs, for a head or a range, through the signing tool's commit id function. A bookmark or a tag whose name is the commit id MUST NOT change what is signed.

#### Scenario: Bookmark named after the commit id

- **WHEN** a bookmark whose name is the head's commit id points at another commit
- **THEN** the signer signs the head and leaves the other commit unsigned

### Requirement: A rewritten head or range request is signed again

A signed head or range request whose bookmark carries the recorded identity under a new id was rewritten, as signing an ancestor does. It MUST show as `current` and be signed again, never as `moved` or `signed`.

#### Scenario: Ancestor signed after the request

- **WHEN** a head request was signed and the queue then signs its ancestor, which rewrites the head without a signature
- **THEN** the listing shows `current` for the request, and the next run signs it again
