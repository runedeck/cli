## REMOVED Requirements

### Requirement: Seal Commit

**Reason**: The owner's key signs releases only (owner decision, 2026-11-29). The signer writes no seal commit.

**Migration**: A session pushes its branch through the guarded push. The owner signs a release tag directly or from the queue.

### Requirement: Seal Freshness

**Reason**: No seal commit exists, so no branch is judged by one.

**Migration**: None.
