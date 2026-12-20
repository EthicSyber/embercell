<p align="center"><a href="../../README.md"><img src="../../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../../README.md">README</a> · <a href="../../ROADMAP.md">Roadmap</a> · <a href="../../CHANGELOG.md">Changelog</a> · <a href="../../docs/ARCHITECTURE.md">Architecture</a> · <a href="../../docs/CONVENTIONS.md">Conventions</a> · <a href="../../docs/TESTING.md">Testing</a> · <a href="../../docs/THREAT_MODEL.md">Threat model</a> · <a href="../../docs/ERRORS.md">Errors</a> · <a href="../../docs/decisions/README.md">Decisions</a></sub></p>

# 0009: Trapped system registers are listed or refused, never guessed

**Decision.** When a guest's access to a system register traps to
embercell, the vCPU loop looks the register up in an explicit table
(`arch/aarch64/sysreg.rs`). A listed register reads as zero and ignores
writes, and the guest steps past the instruction. Anything not listed stops
the loop with the raw exit, so the register is reported, not emulated. The
table holds the self-hosted debug registers (the OS lock, `MDSCR_EL1`,
breakpoints, watchpoints, claim tags) and the performance monitors.

**Why.**

- *Zero is a truthful answer* for these: no breakpoints set, no watchpoints,
  no counters, the OS lock open. A guest kernel reads or clears them at boot
  and carries on.
- *Guessing is how hypervisors grow bugs.* Reading any unknown register as
  zero would let a guest boot further while hiding what it really needs,
  and some registers (an ID register, a timer, a cache maintenance
  instruction) mean something different at zero. Stopping shows the exact
  encoding, so each new register is added on purpose, with a test.
- *The loop stays small and fuzzed.* The table is a pure function, and the
  `vcpu_loop` fuzz target generates debug and PMU register traps, listed or
  not.

**Cost.** A guest that touches an unlisted trapped register stops until the
register is added here. That is the point: the first Linux boots in 0.3
will show which ones it needs. Debugging a guest from inside it (with
hardware breakpoints) is not possible until embercell emulates these for
real, if ever.
