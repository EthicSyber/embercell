<p align="center"><a href="../../README.md"><img src="../../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../../README.md">README</a> · <a href="../../ROADMAP.md">Roadmap</a> · <a href="../../CHANGELOG.md">Changelog</a> · <a href="../../docs/ARCHITECTURE.md">Architecture</a> · <a href="../../docs/CONVENTIONS.md">Conventions</a> · <a href="../../docs/TESTING.md">Testing</a> · <a href="../../docs/THREAT_MODEL.md">Threat model</a> · <a href="../../docs/ERRORS.md">Errors</a> · <a href="../../docs/decisions/README.md">Decisions</a></sub></p>

# 0007: A guest fault stops the device, never embercell

**Decision.** When the guest breaks a device's rules (a looping virtqueue, an
index out of range), the device stops: virtio devices set
DEVICE_NEEDS_RESET, raise a configuration interrupt and ignore notifications
until the driver resets them. The fault is kept (`last_fault`) with context
for the host to report. embercell keeps running.

**Why.** This is the VIRTIO specification's answer to a misbehaving driver,
and it keeps one bad device from becoming a denial of service against the
host. Reporting the fault, with its code and values, makes a buggy guest
driver (or an embercell bug) visible instead of silent.

**Cost.** A guest that breaks a device loses that device until it resets
it. A stock Linux guest never does.
