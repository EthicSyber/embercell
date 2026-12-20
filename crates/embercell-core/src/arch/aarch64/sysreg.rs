//! System registers the hypervisor traps, and what embercell does with them.
//!
//! Most system registers belong to the guest and never leave it. Those that
//! trap are the ones the hypervisor owns: self-hosted debug and the
//! performance monitors. A guest kernel touches a few at boot (Linux clears
//! the OS lock and sets up debug state), so embercell gives exactly those a
//! safe meaning: **reads as zero, writes ignored**. Zero is a truthful answer
//! here: no breakpoints, no watchpoints, no counters, the OS lock open.
//!
//! Every other trapped register is refused: the vCPU loop stops and reports
//! the encoding, so a new one is added here deliberately, with a test, and
//! never guessed at.
//!
//! Encodings are `(op0, op1, CRn, CRm, op2)`, from the Arm ARM, section D19.

use core::fmt;

use super::esr::SysRegAccess;

/// A trapped register embercell reads as zero and ignores writes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RazWi {
    /// `OSLAR_EL1`: OS lock access (Linux writes 0 to unlock).
    Oslar,
    /// `OSLSR_EL1`: OS lock status (zero: no OS lock in use).
    Oslsr,
    /// `OSDLR_EL1`: OS double lock.
    Osdlr,
    /// `OSECCR_EL1`: OS lock exception catch.
    Oseccr,
    /// `MDSCR_EL1`: monitor debug system control.
    Mdscr,
    /// `MDCCINT_EL1`: debug communications channel interrupts.
    Mdccint,
    /// `DBGPRCR_EL1`: debug power and reset control.
    Dbgprcr,
    /// `DBGBVR<n>_EL1`: breakpoint value.
    Dbgbvr(u8),
    /// `DBGBCR<n>_EL1`: breakpoint control.
    Dbgbcr(u8),
    /// `DBGWVR<n>_EL1`: watchpoint value.
    Dbgwvr(u8),
    /// `DBGWCR<n>_EL1`: watchpoint control.
    Dbgwcr(u8),
    /// `DBGCLAIMSET_EL1`.
    Dbgclaimset,
    /// `DBGCLAIMCLR_EL1`.
    Dbgclaimclr,
    /// `DBGAUTHSTATUS_EL1` (zero: no debug is authenticated).
    Dbgauthstatus,
    /// A performance monitors register (`PMCR_EL0` and its family).
    Pmu(&'static str),
}

impl fmt::Display for RazWi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use RazWi::*;
        match self {
            Oslar => f.write_str("OSLAR_EL1"),
            Oslsr => f.write_str("OSLSR_EL1"),
            Osdlr => f.write_str("OSDLR_EL1"),
            Oseccr => f.write_str("OSECCR_EL1"),
            Mdscr => f.write_str("MDSCR_EL1"),
            Mdccint => f.write_str("MDCCINT_EL1"),
            Dbgprcr => f.write_str("DBGPRCR_EL1"),
            Dbgbvr(n) => write!(f, "DBGBVR{n}_EL1"),
            Dbgbcr(n) => write!(f, "DBGBCR{n}_EL1"),
            Dbgwvr(n) => write!(f, "DBGWVR{n}_EL1"),
            Dbgwcr(n) => write!(f, "DBGWCR{n}_EL1"),
            Dbgclaimset => f.write_str("DBGCLAIMSET_EL1"),
            Dbgclaimclr => f.write_str("DBGCLAIMCLR_EL1"),
            Dbgauthstatus => f.write_str("DBGAUTHSTATUS_EL1"),
            Pmu(name) => f.write_str(name),
        }
    }
}

/// The register an access names, if embercell handles it.
pub fn lookup(a: &SysRegAccess) -> Option<RazWi> {
    use RazWi::*;
    let reg = match (a.op0, a.op1, a.crn, a.crm, a.op2) {
        // Debug: op0 = 2, op1 = 0.
        (2, 0, 1, 0, 4) => Oslar,
        (2, 0, 1, 1, 4) => Oslsr,
        (2, 0, 1, 3, 4) => Osdlr,
        (2, 0, 0, 6, 2) => Oseccr,
        (2, 0, 0, 2, 2) => Mdscr,
        (2, 0, 0, 2, 0) => Mdccint,
        (2, 0, 1, 4, 4) => Dbgprcr,
        (2, 0, 0, n, 4) => Dbgbvr(n),
        (2, 0, 0, n, 5) => Dbgbcr(n),
        (2, 0, 0, n, 6) => Dbgwvr(n),
        (2, 0, 0, n, 7) => Dbgwcr(n),
        (2, 0, 7, 8, 6) => Dbgclaimset,
        (2, 0, 7, 9, 6) => Dbgclaimclr,
        (2, 0, 7, 14, 6) => Dbgauthstatus,
        // Performance monitors.
        (3, 0, 9, 14, 1) => Pmu("PMINTENSET_EL1"),
        (3, 0, 9, 14, 2) => Pmu("PMINTENCLR_EL1"),
        (3, 3, 9, 12, op2) => Pmu([
            "PMCR_EL0",
            "PMCNTENSET_EL0",
            "PMCNTENCLR_EL0",
            "PMOVSCLR_EL0",
            "PMSWINC_EL0",
            "PMSELR_EL0",
            "PMCEID0_EL0",
            "PMCEID1_EL0",
        ][usize::from(op2 & 7)]),
        (3, 3, 9, 13, 0) => Pmu("PMCCNTR_EL0"),
        (3, 3, 9, 13, 1) => Pmu("PMXEVTYPER_EL0"),
        (3, 3, 9, 13, 2) => Pmu("PMXEVCNTR_EL0"),
        (3, 3, 9, 14, 0) => Pmu("PMUSERENR_EL0"),
        (3, 3, 9, 14, 3) => Pmu("PMOVSSET_EL0"),
        (3, 3, 14, 8..=11, _) => Pmu("PMEVCNTR<n>_EL0"),
        (3, 3, 14, 12..=14, _) => Pmu("PMEVTYPER<n>_EL0"),
        (3, 3, 14, 15, 7) => Pmu("PMCCFILTR_EL0"),
        (3, 3, 14, 15, _) => Pmu("PMEVTYPER<n>_EL0"),
        _ => return None,
    };
    Some(reg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access(op0: u8, op1: u8, crn: u8, crm: u8, op2: u8) -> SysRegAccess {
        SysRegAccess {
            op0,
            op1,
            crn,
            crm,
            op2,
            rt: 0,
            read: true,
        }
    }

    #[test]
    fn linux_boot_registers_are_known() {
        let name = |op0, op1, crn, crm, op2| {
            lookup(&access(op0, op1, crn, crm, op2)).map(|r| r.to_string())
        };
        assert_eq!(name(2, 0, 1, 0, 4).as_deref(), Some("OSLAR_EL1"));
        assert_eq!(name(2, 0, 1, 1, 4).as_deref(), Some("OSLSR_EL1"));
        assert_eq!(name(2, 0, 1, 3, 4).as_deref(), Some("OSDLR_EL1"));
        assert_eq!(name(2, 0, 0, 2, 2).as_deref(), Some("MDSCR_EL1"));
        assert_eq!(name(2, 0, 0, 2, 0).as_deref(), Some("MDCCINT_EL1"));
        assert_eq!(name(2, 0, 0, 6, 2).as_deref(), Some("OSECCR_EL1"));
        assert_eq!(name(2, 0, 1, 4, 4).as_deref(), Some("DBGPRCR_EL1"));
        assert_eq!(name(2, 0, 7, 8, 6).as_deref(), Some("DBGCLAIMSET_EL1"));
        assert_eq!(name(2, 0, 7, 9, 6).as_deref(), Some("DBGCLAIMCLR_EL1"));
        assert_eq!(name(2, 0, 7, 14, 6).as_deref(), Some("DBGAUTHSTATUS_EL1"));
    }

    #[test]
    fn all_sixteen_breakpoints_and_watchpoints() {
        for n in 0..16 {
            assert_eq!(lookup(&access(2, 0, 0, n, 4)), Some(RazWi::Dbgbvr(n)));
            assert_eq!(lookup(&access(2, 0, 0, n, 5)), Some(RazWi::Dbgbcr(n)));
            assert_eq!(lookup(&access(2, 0, 0, n, 6)), Some(RazWi::Dbgwvr(n)));
            assert_eq!(lookup(&access(2, 0, 0, n, 7)), Some(RazWi::Dbgwcr(n)));
        }
        assert_eq!(RazWi::Dbgwcr(15).to_string(), "DBGWCR15_EL1");
    }

    #[test]
    fn performance_monitors_are_known() {
        let name = |op0, op1, crn, crm, op2| {
            lookup(&access(op0, op1, crn, crm, op2)).map(|r| r.to_string())
        };
        assert_eq!(name(3, 3, 9, 12, 0).as_deref(), Some("PMCR_EL0"));
        assert_eq!(name(3, 3, 9, 12, 7).as_deref(), Some("PMCEID1_EL0"));
        assert_eq!(name(3, 3, 9, 13, 0).as_deref(), Some("PMCCNTR_EL0"));
        assert_eq!(name(3, 3, 9, 14, 0).as_deref(), Some("PMUSERENR_EL0"));
        assert_eq!(name(3, 0, 9, 14, 1).as_deref(), Some("PMINTENSET_EL1"));
        assert_eq!(name(3, 3, 14, 15, 7).as_deref(), Some("PMCCFILTR_EL0"));
        assert_eq!(name(3, 3, 14, 8, 0).as_deref(), Some("PMEVCNTR<n>_EL0"));
        assert_eq!(name(3, 3, 14, 12, 3).as_deref(), Some("PMEVTYPER<n>_EL0"));
    }

    #[test]
    fn every_performance_monitor_encoding_has_its_name() {
        let pmu = [
            ((3, 0, 9, 14, 1), "PMINTENSET_EL1"),
            ((3, 0, 9, 14, 2), "PMINTENCLR_EL1"),
            ((3, 3, 9, 12, 0), "PMCR_EL0"),
            ((3, 3, 9, 12, 1), "PMCNTENSET_EL0"),
            ((3, 3, 9, 12, 2), "PMCNTENCLR_EL0"),
            ((3, 3, 9, 12, 3), "PMOVSCLR_EL0"),
            ((3, 3, 9, 12, 4), "PMSWINC_EL0"),
            ((3, 3, 9, 12, 5), "PMSELR_EL0"),
            ((3, 3, 9, 12, 6), "PMCEID0_EL0"),
            ((3, 3, 9, 12, 7), "PMCEID1_EL0"),
            ((3, 3, 9, 13, 0), "PMCCNTR_EL0"),
            ((3, 3, 9, 13, 1), "PMXEVTYPER_EL0"),
            ((3, 3, 9, 13, 2), "PMXEVCNTR_EL0"),
            ((3, 3, 9, 14, 0), "PMUSERENR_EL0"),
            ((3, 3, 9, 14, 3), "PMOVSSET_EL0"),
            ((3, 3, 14, 8, 0), "PMEVCNTR<n>_EL0"),
            ((3, 3, 14, 11, 7), "PMEVCNTR<n>_EL0"),
            ((3, 3, 14, 12, 0), "PMEVTYPER<n>_EL0"),
            ((3, 3, 14, 14, 7), "PMEVTYPER<n>_EL0"),
            ((3, 3, 14, 15, 0), "PMEVTYPER<n>_EL0"),
            ((3, 3, 14, 15, 6), "PMEVTYPER<n>_EL0"),
            ((3, 3, 14, 15, 7), "PMCCFILTR_EL0"),
        ];
        for ((op0, op1, crn, crm, op2), name) in pmu {
            let found = lookup(&access(op0, op1, crn, crm, op2)).map(|r| r.to_string());
            assert_eq!(
                found.as_deref(),
                Some(name),
                "{op0} {op1} {crn} {crm} {op2}"
            );
        }
        // The neighbours that are not performance monitors.
        for (op0, op1, crn, crm, op2) in [
            (3, 3, 9, 13, 3),
            (3, 3, 9, 14, 1),
            (3, 3, 14, 7, 0),
            (3, 0, 9, 14, 3),
        ] {
            assert_eq!(
                lookup(&access(op0, op1, crn, crm, op2)),
                None,
                "{op0} {op1} {crn} {crm} {op2}"
            );
        }
    }

    #[test]
    fn everything_else_is_refused() {
        // The guest's own registers, ID registers, the timer, cache
        // maintenance instructions (op0 = 1) and debug registers not listed.
        for (op0, op1, crn, crm, op2) in [
            (3, 0, 1, 0, 0),  // SCTLR_EL1
            (3, 0, 0, 0, 5),  // MPIDR_EL1
            (3, 0, 0, 4, 0),  // ID_AA64PFR0_EL1
            (3, 3, 14, 3, 1), // CNTV_CTL_EL0
            (1, 3, 7, 14, 1), // DC CIVAC
            (2, 0, 0, 0, 2),  // MDCCINT's neighbour, OSDTRRX_EL1
            (2, 3, 0, 1, 0),  // MDCCSR_EL0
            (3, 0, 9, 14, 0), // not a PMU register
        ] {
            assert_eq!(
                lookup(&access(op0, op1, crn, crm, op2)),
                None,
                "{op0} {op1} {crn} {crm} {op2}"
            );
        }
    }
}
