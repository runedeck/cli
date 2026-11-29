## REMOVED Requirements

### Requirement: The ceremony command and the queue do not mix

**Reason**: The requirement names the seal and the amended seal, which no longer exist.

**Migration**: The requirement below states the same rule for the requests that stay.

## ADDED Requirements

### Requirement: The direct requests and the queue steps do not mix

The owner's direct requests (the tag, the head commit signed again, and the verification) and the queue share one entry point. The two MUST keep their meaning apart. The signer MUST read a bare word after a direct request as the commit to tag, never as a queue step. The signer MUST reject an option that a queue step does not define, with an error.

#### Scenario: Tag option before a queue step name

- **WHEN** the owner names a tag and then the bare word `next`
- **THEN** the signer tags the commit named `next` and never touches the queue

#### Scenario: Queue step given a tag option

- **WHEN** the owner names the queue step `next` and then a tag option
- **THEN** the signer exits nonzero and names the unexpected option
