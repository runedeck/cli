## REMOVED Requirements

### Requirement: The seal verifier serves the owner-seal check

**Reason**: No open-seal and no merge-seal exist to verify (owner decision, 2026-11-29).

**Migration**: Verification of one tag or commit signature against the trusted-key file stays.

### Requirement: A copied nonce is reported and does not fail the check

**Reason**: No seal nonce exists.

**Migration**: None.

### Requirement: The check binds one open pull request to the ref

**Reason**: The verifier reads no pull request.

**Migration**: None.

### Requirement: The verifier resolves the ref and KEYS through git

**Reason**: The seal verifier is removed.

**Migration**: The queue still reads the trusted-key file from the protected branch through git.

### Requirement: A merge-seal sits on the reviewed head it names

**Reason**: No merge-seal is written.

**Migration**: None.
