## REMOVED Requirements

### Requirement: The controller's review scorecard admits a head to the merge-seal

**Reason**: No merge-seal exists (owner decision, 2026-11-29), so nothing is admitted to one.

**Migration**: A pull request merges once its required checks pass.

### Requirement: The verdict binds to the reviewed head and its generation

**Reason**: The signer reads no review scorecard.

**Migration**: None.

### Requirement: The review scorecard comes from the controller app

**Reason**: The signer reads no review scorecard.

**Migration**: None.

### Requirement: Submit checks the artifact and the pull request

**Reason**: The submit step is removed.

**Migration**: None.

### Requirement: The request records the coverage it was admitted on

**Reason**: No request is admitted on a review scorecard.

**Migration**: None.

### Requirement: The owner acknowledges the view before the merge-seal

**Reason**: No merge-seal is signed. The acknowledgment stays for a range and a release tag.

**Migration**: None.

### Requirement: The view names the fields the signature authorizes

**Reason**: The merge-seal view is removed.

**Migration**: None.

### Requirement: The merge-seal names the reviewed head and its generation

**Reason**: No merge-seal is written.

**Migration**: None.
