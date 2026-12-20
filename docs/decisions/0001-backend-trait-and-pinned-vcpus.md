<p align="center"><a href="../../README.md"><img src="../../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../../README.md">README</a> · <a href="../../ROADMAP.md">Roadmap</a> · <a href="../../CHANGELOG.md">Changelog</a> · <a href="../../docs/ARCHITECTURE.md">Architecture</a> · <a href="../../docs/CONVENTIONS.md">Conventions</a> · <a href="../../docs/TESTING.md">Testing</a> · <a href="../../docs/THREAT_MODEL.md">Threat model</a> · <a href="../../docs/ERRORS.md">Errors</a> · <a href="../../docs/decisions/README.md">Decisions</a></sub></p>

# 0001: One backend trait; vCPUs pinned to their threads

**Decision.** Every hypervisor (Hypervisor.framework, KVM, the mock) sits
behind the `Backend`, `Vm` and `Vcpu` traits. A vCPU is created on the thread
that runs it, and `Vcpu` types are `!Send`, so the compiler refuses to move
one.

**Why.** Devices, boot code and the vCPU loop are written once and work on
every host. Hypervisor.framework requires a vCPU to stay on its thread; the
type system enforces that instead of a comment. The host's main thread stays
free for brightkiln's event loop on macOS.

**Cost.** Code that wants to hand a vCPU to another thread cannot; it sends
a request to the vCPU's thread instead (`Vm::request_exit`).
