## REMOVED Requirements

### Requirement: The owner opens a draft with an open-seal

**Reason**: No open-seal exists (owner decision, 2026-11-29). A draft becomes ready without the owner's key.

**Migration**: The session agent or the owner marks the draft ready after a clean verdict.

### Requirement: The open-seal commit names the draft

**Reason**: No open-seal commit is written.

**Migration**: None.

### Requirement: The seal reaches the remote under pinned settings

**Reason**: No seal is pushed. The pinned transport settings stay, for the push of a signed release tag.

**Migration**: None.

### Requirement: The draft carries the nonce

**Reason**: No seal nonce exists.

**Migration**: None.

### Requirement: Open refuses a head that is not a fresh draft

**Reason**: The open step is removed.

**Migration**: None.

### Requirement: Open seals above an owner-signed head and reads the branch's body

**Reason**: The open step is removed.

**Migration**: None.

### Requirement: The owner adopts an outside pull request

**Reason**: The adopt step is removed with the open-seal that it wrote.

**Migration**: The owner fetches the outside head onto a branch and pushes it through the guarded push.

### Requirement: The adopted head is sealed before anything is pushed

**Reason**: The adopt step is removed.

**Migration**: None.
