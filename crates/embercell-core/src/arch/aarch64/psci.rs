//! PSCI, the Power State Coordination Interface: how an ARM guest asks
//! firmware (here, embercell) to power off, reset or query what is there.
//!
//! The guest calls with `HVC #0` (or `SMC #0`) under the SMC Calling
//! Convention (SMCCC): the function ID in `w0`, arguments in `x1` to `x3`,
//! the answer back in `x0`. embercell implements PSCI 1.1 over SMCCC 1.1 for
//! one CPU; turning other CPUs on arrives with SMP in 0.6.
//!
//! References: Arm DEN0022 (PSCI) and DEN0028 (SMCCC).

/// SMCCC and PSCI function IDs embercell answers.
pub mod function {
    /// `SMCCC_VERSION`.
    pub const SMCCC_VERSION: u32 = 0x8000_0000;
    /// `SMCCC_ARCH_FEATURES`: which Arm workarounds firmware provides.
    pub const SMCCC_ARCH_FEATURES: u32 = 0x8000_0001;
    /// `PSCI_VERSION`.
    pub const PSCI_VERSION: u32 = 0x8400_0000;
    /// `CPU_SUSPEND`, 32-bit.
    pub const CPU_SUSPEND_32: u32 = 0x8400_0001;
    /// `CPU_OFF`.
    pub const CPU_OFF: u32 = 0x8400_0002;
    /// `CPU_ON`, 32-bit.
    pub const CPU_ON_32: u32 = 0x8400_0003;
    /// `AFFINITY_INFO`, 32-bit.
    pub const AFFINITY_INFO_32: u32 = 0x8400_0004;
    /// `MIGRATE_INFO_TYPE`.
    pub const MIGRATE_INFO_TYPE: u32 = 0x8400_0006;
    /// `SYSTEM_OFF`.
    pub const SYSTEM_OFF: u32 = 0x8400_0008;
    /// `SYSTEM_RESET`.
    pub const SYSTEM_RESET: u32 = 0x8400_0009;
    /// `PSCI_FEATURES`: is a function implemented?
    pub const PSCI_FEATURES: u32 = 0x8400_000a;
    /// `CPU_SUSPEND`, 64-bit.
    pub const CPU_SUSPEND_64: u32 = 0xc400_0001;
    /// `CPU_ON`, 64-bit.
    pub const CPU_ON_64: u32 = 0xc400_0003;
    /// `AFFINITY_INFO`, 64-bit.
    pub const AFFINITY_INFO_64: u32 = 0xc400_0004;
}

/// Return codes, as the 64-bit values placed in `x0`.
pub mod status {
    /// `SUCCESS`.
    pub const SUCCESS: u64 = 0;
    /// `NOT_SUPPORTED` (-1).
    pub const NOT_SUPPORTED: u64 = -1i64 as u64;
    /// `INVALID_PARAMETERS` (-2).
    pub const INVALID_PARAMETERS: u64 = -2i64 as u64;
}

/// PSCI 1.1, as `PSCI_VERSION` reports it: major in bits 31-16.
pub const PSCI_1_1: u64 = 0x0001_0001;
/// SMCCC 1.1, as `SMCCC_VERSION` reports it.
pub const SMCCC_1_1: u64 = 0x0001_0001;
/// `MIGRATE_INFO_TYPE` answer: no Trusted OS, so nothing to migrate.
pub const NO_TRUSTED_OS: u64 = 2;
/// `AFFINITY_INFO` answer for a CPU that is on.
pub const AFFINITY_ON: u64 = 0;

/// What a call asks of the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Put this value in `x0` and resume the guest.
    Return(u64),
    /// Power the VM off.
    SystemOff,
    /// Reset the VM.
    SystemReset,
}

/// Whether embercell implements function `id`, for `PSCI_FEATURES`.
pub fn implemented(id: u32) -> bool {
    use function::*;
    matches!(
        id,
        SMCCC_VERSION
            | PSCI_VERSION
            | AFFINITY_INFO_32
            | AFFINITY_INFO_64
            | MIGRATE_INFO_TYPE
            | SYSTEM_OFF
            | SYSTEM_RESET
            | PSCI_FEATURES
    )
}

/// Answer a call: function ID from `x0` (only `w0` counts) and arguments
/// from `x1` to `x3`. Total: every input has an answer, and an unknown
/// function gets `NOT_SUPPORTED`, as SMCCC requires.
pub fn call(x0: u64, args: [u64; 3]) -> Outcome {
    use function::*;
    let id = x0 as u32;
    match id {
        SMCCC_VERSION => Outcome::Return(SMCCC_1_1),
        PSCI_VERSION => Outcome::Return(PSCI_1_1),
        PSCI_FEATURES => Outcome::Return(if implemented(args[0] as u32) {
            status::SUCCESS
        } else {
            status::NOT_SUPPORTED
        }),
        MIGRATE_INFO_TYPE => Outcome::Return(NO_TRUSTED_OS),
        AFFINITY_INFO_32 | AFFINITY_INFO_64 => {
            // Arguments: target affinity, lowest affinity level. One CPU,
            // MPIDR affinity 0, so only it exists, and it is on.
            let target = if id == AFFINITY_INFO_32 {
                args[0] & 0xffff_ffff
            } else {
                args[0]
            };
            Outcome::Return(if target & MPIDR_AFFINITY_MASK == 0 && args[1] == 0 {
                AFFINITY_ON
            } else {
                status::INVALID_PARAMETERS
            })
        }
        SYSTEM_OFF => Outcome::SystemOff,
        SYSTEM_RESET => Outcome::SystemReset,
        // Not yet: suspending, turning CPUs on and off (0.6), the Arm
        // workaround queries, and anything unknown.
        _ => Outcome::Return(status::NOT_SUPPORTED),
    }
}

/// MPIDR's affinity fields: Aff3 (bits 39-32) and Aff2 to Aff0 (23-0).
const MPIDR_AFFINITY_MASK: u64 = 0xff_00ff_ffff;

#[cfg(test)]
mod tests {
    use super::*;
    use function::*;

    #[test]
    fn status_codes_are_the_specifications_negative_numbers() {
        assert_eq!(status::SUCCESS, 0);
        assert_eq!(status::NOT_SUPPORTED, 0xffff_ffff_ffff_ffff, "-1");
        assert_eq!(status::INVALID_PARAMETERS, 0xffff_ffff_ffff_fffe, "-2");
    }

    #[test]
    fn versions_are_1_1() {
        assert_eq!(
            call(u64::from(PSCI_VERSION), [0; 3]),
            Outcome::Return(0x1_0001)
        );
        assert_eq!(
            call(u64::from(SMCCC_VERSION), [0; 3]),
            Outcome::Return(0x1_0001)
        );
    }

    #[test]
    fn power_off_and_reset() {
        assert_eq!(call(u64::from(SYSTEM_OFF), [0; 3]), Outcome::SystemOff);
        assert_eq!(call(u64::from(SYSTEM_RESET), [0; 3]), Outcome::SystemReset);
    }

    #[test]
    fn only_w0_names_the_function() {
        let junk_above = 0xdead_beef_0000_0000;
        assert_eq!(
            call(junk_above | u64::from(SYSTEM_OFF), [0; 3]),
            Outcome::SystemOff
        );
    }

    #[test]
    fn features_report_exactly_what_is_implemented() {
        let features = |id: u32| call(u64::from(PSCI_FEATURES), [u64::from(id), 0, 0]);
        for id in [
            SMCCC_VERSION,
            PSCI_VERSION,
            AFFINITY_INFO_32,
            AFFINITY_INFO_64,
            MIGRATE_INFO_TYPE,
            SYSTEM_OFF,
            SYSTEM_RESET,
            PSCI_FEATURES,
        ] {
            assert_eq!(features(id), Outcome::Return(status::SUCCESS), "{id:#x}");
        }
        for id in [
            CPU_SUSPEND_32,
            CPU_SUSPEND_64,
            CPU_OFF,
            CPU_ON_32,
            CPU_ON_64,
            SMCCC_ARCH_FEATURES,
            0,
            0x8400_0012,
        ] {
            assert_eq!(
                features(id),
                Outcome::Return(status::NOT_SUPPORTED),
                "{id:#x}"
            );
        }
    }

    #[test]
    fn unimplemented_and_unknown_calls_say_not_supported() {
        for id in [
            CPU_ON_32,
            CPU_ON_64,
            CPU_OFF,
            CPU_SUSPEND_32,
            SMCCC_ARCH_FEATURES,
            0,
            1,
            0xc400_0012,
            u32::MAX,
        ] {
            assert_eq!(
                call(u64::from(id), [1, 2, 3]),
                Outcome::Return(status::NOT_SUPPORTED),
                "{id:#x}"
            );
            assert_eq!(status::NOT_SUPPORTED, u64::MAX, "-1, sign-extended");
        }
    }

    #[test]
    fn affinity_info_knows_only_cpu_0() {
        let info = |id, target, level| call(u64::from(id), [target, level, 0]);
        assert_eq!(info(AFFINITY_INFO_64, 0, 0), Outcome::Return(AFFINITY_ON));
        assert_eq!(info(AFFINITY_INFO_32, 0, 0), Outcome::Return(AFFINITY_ON));
        // MPIDR bits outside the affinity fields (such as bit 31, RES1) do
        // not name another CPU.
        assert_eq!(
            info(AFFINITY_INFO_64, 1 << 31, 0),
            Outcome::Return(AFFINITY_ON)
        );
        assert_eq!(
            info(AFFINITY_INFO_64, 1, 0),
            Outcome::Return(status::INVALID_PARAMETERS)
        );
        assert_eq!(
            info(AFFINITY_INFO_64, 1 << 32, 0),
            Outcome::Return(status::INVALID_PARAMETERS)
        );
        assert_eq!(
            info(AFFINITY_INFO_64, 0, 1),
            Outcome::Return(status::INVALID_PARAMETERS)
        );
        // The 32-bit call only sees the low word of the target.
        assert_eq!(
            info(AFFINITY_INFO_32, 1 << 32, 0),
            Outcome::Return(AFFINITY_ON)
        );
        assert_eq!(
            call(u64::from(MIGRATE_INFO_TYPE), [0; 3]),
            Outcome::Return(2)
        );
    }
}
