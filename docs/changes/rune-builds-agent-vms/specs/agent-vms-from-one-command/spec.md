## ADDED Requirements

### Requirement: One owner command builds and connects a VM

Rune MUST create an agent VM from a template it embeds, prepare the guest, check it, place its hub keys, and print a pairing code, in stages. A second run MUST resume at the first stage that is not done, and MUST change nothing when every stage is done. Each stage that is not done MUST name the next step.

#### Scenario: Second run on a finished VM

- **WHEN** the owner runs the command again for a VM whose stages are all done
- **THEN** rune reports each stage as done
- **AND** the VM, its guest files and rune's state are unchanged

### Requirement: Every start checks the effective configuration

Before any start, rune MUST compare the VM tool's whole configuration of the instance with the embedded template rendered with the instance's own values, and MUST refuse to start when they differ, when a value holds characters its kind does not allow, when a host-wide setting of the VM tool sets any key, or when the instance lacks rune's id. A VM whose configuration differs MUST stay stopped and keep its disk.

#### Scenario: A host-wide override adds a mount

- **WHEN** the VM tool's host-wide override adds a host folder to every instance
- **THEN** rune refuses to start the VM and names the override
- **AND** the VM tool receives no start request

### Requirement: The guest sees no host folder and listens on loopback only

Rune MUST create a VM that mounts no host folder and reaches no service on the host's loopback address. The VM tool MUST forward the guest's T3 Code port to the host's loopback address and no other port.

#### Scenario: The template asks for the instance

- **WHEN** rune creates a VM
- **THEN** the instance's configuration has no mount, blocks host loopback, and forwards one port to the host's loopback address

### Requirement: The firewall comes before the guest network and the guest user

The guest MUST load its firewall before its network starts and before any process of the guest user, on every boot, and MUST deny every private and fleet address except the resolver, the hub and the telemetry receiver. The guest user MUST have no root rights. A firewall that fails to load MUST leave the guest without network.

#### Scenario: The firewall fails to load

- **WHEN** the guest's firewall rules fail to load during a boot
- **THEN** the guest has no network interface up except loopback
- **AND** the start fails at the readiness check

### Requirement: A failed setup fails the start

Rune MUST call a VM ready only when both guest scripts finished in the current boot, the guard loaded, the guest user has no root rights, and the T3 Code server answers through the host's forward. When readiness fails, rune MUST stop the VM, wait until the VM tool reports it stopped, record a hold with the reason, and exit with a failure.

#### Scenario: A guest script fails

- **WHEN** a guest script fails during a start
- **THEN** rune stops the VM and records a hold with the reason
- **AND** the command exits with a failure

### Requirement: The owner places the keys

Rune MUST place a VM's hub keys only when the owner runs the command attached to a terminal, and only into the instance whose id the keys are named for. It MUST read them through its secret reader and never from its own environment, MUST check them at the hub before the guest changes, and MUST keep every key out of argument lists, output, logs and configuration files.

#### Scenario: An unattended run reaches the keys stage

- **WHEN** the command runs without a terminal and the VM's keys are not placed
- **THEN** rune reports the keys stage as pending with the owner's next step
- **AND** rune reads no secret

### Requirement: A supervisor keeps the VM up and honors a hold

Rune MUST offer a supervised start that a job runs, which passes the same checks, refuses a VM that is held or not prepared, and waits while the VM runs. A stop MUST record a hold first, so the job does not start the VM again. A supervised run that ends on a hold MUST exit with success, so the job does not restart it.

#### Scenario: The owner stops a supervised VM

- **WHEN** the owner stops a VM that a job supervises
- **THEN** the VM stays stopped
- **AND** the job does not restart it

### Requirement: A state rune cannot read changes nothing

When the VM tool cannot read an instance's state, rune MUST report the state as unknown and MUST change nothing on the instance.

#### Scenario: Inside a harness sandbox

- **WHEN** a *[harness][HARNESS]* sandbox hides the VM tool's state and the command runs there
- **THEN** rune reports the state as unknown and sends the VM tool no change

[HARNESS]: ../../../../specs/glossary/harness.md
