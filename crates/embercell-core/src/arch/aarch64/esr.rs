//! The exception-syndrome register (`ESR_EL2`): what the guest did.
//!
//! When a guest does something the hypervisor must handle, the CPU stops it
//! and records why in `ESR_EL2`. Hypervisor.framework hands that raw value
//! over, and [`decode`] turns it into an [`Exception`].
//!
//! # Layout (Arm Architecture Reference Manual, `ESR_ELx`)
//!
//! ```text
//!  63        32 31    26 25 24                              0
//! ┌────────────┬────────┬──┬────────────────────────────────┐
//! │ ISS2       │   EC   │IL│              ISS               │
//! └────────────┴────────┴──┴────────────────────────────────┘
//! ```
//!
//! - **EC**, the exception class: which kind of event (data abort, HVC, ...).
//! - **IL**, instruction length: 1 for a 32-bit instruction, always so for
//!   ARM64 code.
//! - **ISS**, the instruction-specific syndrome: details whose meaning depends
//!   on EC. Each class's fields are decoded below.
//! - **ISS2**: extra details for newer features; not used yet.
//!
//! The decoder is total: every one of the 2^64 inputs gives an answer and
//! none panics, since the syndrome comes from what the guest did.

use core::fmt;

/// Exception-class numbers this decoder knows.
pub mod class {
    /// Unknown reason.
    pub const UNKNOWN: u8 = 0x00;
    /// A trapped `WFI`, `WFE`, `WFIT` or `WFET`.
    pub const WFX: u8 = 0x01;
    /// A trapped floating-point or SIMD access.
    pub const FP_ASIMD: u8 = 0x07;
    /// `HVC` from AArch64.
    pub const HVC64: u8 = 0x16;
    /// `SMC` from AArch64.
    pub const SMC64: u8 = 0x17;
    /// A trapped `MSR`, `MRS` or system instruction from AArch64.
    pub const SYSREG64: u8 = 0x18;
    /// Instruction abort from a lower exception level (the guest).
    pub const IABT_LOWER: u8 = 0x20;
    /// Data abort from a lower exception level (the guest).
    pub const DABT_LOWER: u8 = 0x24;
    /// `BRK` from AArch64.
    pub const BRK64: u8 = 0x3c;
}

const EC_SHIFT: u32 = 26;
const IL_BIT: u64 = 1 << 25;
const ISS_MASK: u64 = 0x01ff_ffff;

/// The exception class (bits 31:26).
pub fn exception_class(esr: u64) -> u8 {
    ((esr >> EC_SHIFT) & 0x3f) as u8
}

/// The instruction-specific syndrome (bits 24:0).
pub fn iss(esr: u64) -> u32 {
    (esr & ISS_MASK) as u32
}

/// Whether the trapped instruction was 32 bits long (bit 25).
pub fn is_32bit_instruction(esr: u64) -> bool {
    esr & IL_BIT != 0
}

fn bit(value: u32, n: u32) -> bool {
    (value >> n) & 1 != 0
}

fn field(value: u32, low: u32, width: u32) -> u32 {
    (value >> low) & ((1 << width) - 1)
}

/// What an exception was, decoded from its syndrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exception {
    /// Reason unknown (EC 0x00), such as an undefined instruction.
    Unknown,
    /// A trapped wait instruction.
    Wait(WaitKind),
    /// A trapped floating-point or SIMD instruction.
    FpAccess,
    /// `HVC #imm`: a call to the hypervisor. PSCI uses `HVC #0`.
    Hvc {
        /// The instruction's immediate.
        imm: u16,
    },
    /// `SMC #imm`: a call to secure firmware, trapped.
    Smc {
        /// The instruction's immediate.
        imm: u16,
    },
    /// A trapped system-register access (`MSR`/`MRS`) or system instruction.
    SysReg(SysRegAccess),
    /// The guest fetched an instruction from an address it may not.
    InstructionAbort(InstructionAbort),
    /// The guest read or wrote an address it may not, such as a device.
    DataAbort(DataAbort),
    /// `BRK #imm`, a software breakpoint.
    Breakpoint {
        /// The instruction's immediate.
        imm: u16,
    },
    /// A class this decoder does not know yet.
    Other {
        /// The exception class.
        class: u8,
        /// The raw syndrome bits.
        iss: u32,
    },
}

/// Decode a raw `ESR_EL2` value. Never panics.
pub fn decode(esr: u64) -> Exception {
    let iss = iss(esr);
    match exception_class(esr) {
        class::UNKNOWN => Exception::Unknown,
        class::WFX => Exception::Wait(WaitKind::from_ti(field(iss, 0, 2))),
        class::FP_ASIMD => Exception::FpAccess,
        class::HVC64 => Exception::Hvc {
            imm: field(iss, 0, 16) as u16,
        },
        class::SMC64 => Exception::Smc {
            imm: field(iss, 0, 16) as u16,
        },
        class::SYSREG64 => Exception::SysReg(SysRegAccess::from_iss(iss)),
        class::IABT_LOWER => Exception::InstructionAbort(InstructionAbort::from_iss(iss)),
        class::DABT_LOWER => Exception::DataAbort(DataAbort::from_iss(iss)),
        class::BRK64 => Exception::Breakpoint {
            imm: field(iss, 0, 16) as u16,
        },
        class => Exception::Other { class, iss },
    }
}

/// Which wait instruction trapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitKind {
    /// `WFI`: wait for interrupt. A guest CPU with nothing to do.
    Wfi,
    /// `WFE`: wait for event. Used in spinlocks.
    Wfe,
    /// `WFIT`: `WFI` with a timeout.
    Wfit,
    /// `WFET`: `WFE` with a timeout.
    Wfet,
}

impl WaitKind {
    fn from_ti(ti: u32) -> WaitKind {
        match ti {
            0 => WaitKind::Wfi,
            1 => WaitKind::Wfe,
            2 => WaitKind::Wfit,
            _ => WaitKind::Wfet,
        }
    }
}

/// Why a memory access faulted: the fault status code (DFSC or IFSC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultStatus {
    /// The address was too large for the configured address size, at a
    /// translation level (-1 to 3).
    AddressSize(i8),
    /// No translation exists for the address, at a translation level (-1 to
    /// 3). For a guest access to an address that is not guest RAM, this is
    /// the stage-2 fault the hypervisor sees, so device accesses arrive as
    /// translation faults.
    Translation(i8),
    /// The access flag was clear, at a translation level.
    AccessFlag(i8),
    /// The access was not permitted, at a translation level.
    Permission(i8),
    /// A synchronous external abort: the memory system reported an error.
    SyncExternal,
    /// The address was not suitably aligned.
    Alignment,
    /// A code this decoder does not name.
    Other(u8),
}

impl FaultStatus {
    /// Decode a 6-bit fault status code.
    pub fn from_code(code: u8) -> FaultStatus {
        let level = (code & 3) as i8;
        match code & 0x3f {
            0x00..=0x03 => FaultStatus::AddressSize(level),
            0x04..=0x07 => FaultStatus::Translation(level),
            0x08..=0x0b => FaultStatus::AccessFlag(level),
            0x0c..=0x0f => FaultStatus::Permission(level),
            0x10 => FaultStatus::SyncExternal,
            0x21 => FaultStatus::Alignment,
            0x29 => FaultStatus::AddressSize(-1),
            0x2b => FaultStatus::Translation(-1),
            other => FaultStatus::Other(other),
        }
    }

    /// The 6-bit code for this status, the inverse of
    /// [`from_code`](FaultStatus::from_code) for well-formed values.
    pub fn code(self) -> u8 {
        let lvl = |l: i8| (l as u8) & 3;
        match self {
            FaultStatus::AddressSize(-1) => 0x29,
            FaultStatus::Translation(-1) => 0x2b,
            FaultStatus::AddressSize(l) => lvl(l),
            FaultStatus::Translation(l) => 0x04 | lvl(l),
            FaultStatus::AccessFlag(l) => 0x08 | lvl(l),
            FaultStatus::Permission(l) => 0x0c | lvl(l),
            FaultStatus::SyncExternal => 0x10,
            FaultStatus::Alignment => 0x21,
            FaultStatus::Other(c) => c & 0x3f,
        }
    }
}

/// A data abort: the guest's load or store hit an address it may not use.
///
/// When [`syndrome_valid`](DataAbort::syndrome_valid) is true, the CPU has
/// also described the instruction (size, register, direction), so the
/// hypervisor can emulate it without reading guest code. When it is false,
/// the size, sign, register and width fields are meaningless.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataAbort {
    /// ISV: the instruction fields below are valid.
    pub syndrome_valid: bool,
    /// SAS: access size in bytes, 1, 2, 4 or 8.
    pub access_size: u8,
    /// SSE: a load sign-extends the value.
    pub sign_extend: bool,
    /// SRT: the register transferred, 0 to 31. 31 is the zero register
    /// (`XZR`/`WZR`): stores write 0, loads discard the value.
    pub register: u8,
    /// SF: the register is 64 bits wide (`Xn`) rather than 32 (`Wn`).
    pub sixty_four_bit: bool,
    /// AR: the access has acquire or release semantics.
    pub acquire_release: bool,
    /// FnV: the fault address register is not valid.
    pub fault_address_invalid: bool,
    /// EA: an external abort.
    pub external_abort: bool,
    /// CM: from a cache-maintenance instruction, not a load or store.
    pub cache_maintenance: bool,
    /// S1PTW: the fault happened while walking the guest's own page tables.
    pub stage1_walk: bool,
    /// WnR: a write (store) rather than a read (load).
    pub write: bool,
    /// Why it faulted.
    pub status: FaultStatus,
}

impl DataAbort {
    fn from_iss(iss: u32) -> DataAbort {
        DataAbort {
            syndrome_valid: bit(iss, 24),
            access_size: 1 << field(iss, 22, 2),
            sign_extend: bit(iss, 21),
            register: field(iss, 16, 5) as u8,
            sixty_four_bit: bit(iss, 15),
            acquire_release: bit(iss, 14),
            fault_address_invalid: bit(iss, 10),
            external_abort: bit(iss, 9),
            cache_maintenance: bit(iss, 8),
            stage1_walk: bit(iss, 7),
            write: bit(iss, 6),
            status: FaultStatus::from_code(field(iss, 0, 6) as u8),
        }
    }

    /// Build the full `ESR_EL2` value for this abort (32-bit instruction).
    /// Used by tests and the mock backend to stand in for real hardware.
    pub fn to_esr(&self) -> u64 {
        let sas = u64::from(self.access_size.max(1).trailing_zeros().min(3));
        let flag = |b: bool, n: u32| u64::from(b) << n;
        (u64::from(class::DABT_LOWER) << EC_SHIFT)
            | IL_BIT
            | flag(self.syndrome_valid, 24)
            | (sas << 22)
            | flag(self.sign_extend, 21)
            | (u64::from(self.register & 0x1f) << 16)
            | flag(self.sixty_four_bit, 15)
            | flag(self.acquire_release, 14)
            | flag(self.fault_address_invalid, 10)
            | flag(self.external_abort, 9)
            | flag(self.cache_maintenance, 8)
            | flag(self.stage1_walk, 7)
            | flag(self.write, 6)
            | u64::from(self.status.code())
    }

    /// A plain device access the hypervisor can emulate from the syndrome
    /// alone: valid syndrome, a translation fault (the address is not guest
    /// RAM), and none of the special cases (external abort, cache
    /// maintenance, page-table walk).
    pub fn is_emulatable_access(&self) -> bool {
        self.syndrome_valid
            && matches!(self.status, FaultStatus::Translation(_))
            && !self.external_abort
            && !self.cache_maintenance
            && !self.stage1_walk
    }

    /// The value a load puts in its register, from the `access_size` bytes
    /// the device returned: sign-extended when SSE is set, and cut to 32 bits
    /// for a `Wn` register (writing `Wn` clears the top half of `Xn`).
    pub fn load_value(&self, raw: u64) -> u64 {
        let bits = u32::from(self.access_size.clamp(1, 8)) * 8;
        let mut value = if bits >= 64 {
            raw
        } else {
            raw & ((1u64 << bits) - 1)
        };
        if self.sign_extend && bits < 64 {
            let shift = 64 - bits;
            value = (((value << shift) as i64) >> shift) as u64;
        }
        if !self.sixty_four_bit {
            value &= 0xffff_ffff;
        }
        value
    }
}

/// An instruction abort: the guest fetched code from an address it may not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstructionAbort {
    /// FnV: the fault address register is not valid.
    pub fault_address_invalid: bool,
    /// EA: an external abort.
    pub external_abort: bool,
    /// S1PTW: during a walk of the guest's own page tables.
    pub stage1_walk: bool,
    /// Why it faulted.
    pub status: FaultStatus,
}

impl InstructionAbort {
    fn from_iss(iss: u32) -> InstructionAbort {
        InstructionAbort {
            fault_address_invalid: bit(iss, 10),
            external_abort: bit(iss, 9),
            stage1_walk: bit(iss, 7),
            status: FaultStatus::from_code(field(iss, 0, 6) as u8),
        }
    }
}

/// A trapped system-register access, `MSR`/`MRS` or a system instruction.
///
/// The register is named by its five-part encoding, as in Arm's manual:
/// `S<op0>_<op1>_C<crn>_C<crm>_<op2>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysRegAccess {
    /// Op0, 0 to 3.
    pub op0: u8,
    /// Op1, 0 to 7.
    pub op1: u8,
    /// CRn, 0 to 15.
    pub crn: u8,
    /// CRm, 0 to 15.
    pub crm: u8,
    /// Op2, 0 to 7.
    pub op2: u8,
    /// Rt: the general register transferred, 31 meaning the zero register.
    pub rt: u8,
    /// A read (`MRS`) rather than a write (`MSR`).
    pub read: bool,
}

impl SysRegAccess {
    fn from_iss(iss: u32) -> SysRegAccess {
        SysRegAccess {
            op0: field(iss, 20, 2) as u8,
            op2: field(iss, 17, 3) as u8,
            op1: field(iss, 14, 3) as u8,
            crn: field(iss, 10, 4) as u8,
            rt: field(iss, 5, 5) as u8,
            crm: field(iss, 1, 4) as u8,
            read: bit(iss, 0),
        }
    }

    /// Build the full `ESR_EL2` value for this access. Used by tests.
    pub fn to_esr(&self) -> u64 {
        let iss = (u64::from(self.op0 & 3) << 20)
            | (u64::from(self.op2 & 7) << 17)
            | (u64::from(self.op1 & 7) << 14)
            | (u64::from(self.crn & 15) << 10)
            | (u64::from(self.rt & 31) << 5)
            | (u64::from(self.crm & 15) << 1)
            | u64::from(self.read);
        (u64::from(class::SYSREG64) << EC_SHIFT) | IL_BIT | iss
    }
}

impl fmt::Display for SysRegAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "S{}_{}_C{}_C{}_{}",
            self.op0, self.op1, self.crn, self.crm, self.op2
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Rng;

    fn store(size: u8, register: u8) -> DataAbort {
        DataAbort {
            syndrome_valid: true,
            access_size: size,
            sign_extend: false,
            register,
            sixty_four_bit: size == 8,
            acquire_release: false,
            fault_address_invalid: false,
            external_abort: false,
            cache_maintenance: false,
            stage1_walk: false,
            write: true,
            status: FaultStatus::Translation(2),
        }
    }

    /// `str w1, [x0]` to an address that is not RAM, decoded by hand from
    /// the manual: EC 0x24, IL, ISV, SAS word, SRT 1, WnR, DFSC 0x06.
    #[test]
    fn decodes_a_word_store() {
        assert_eq!(decode(0x9381_0046), Exception::DataAbort(store(4, 1)));
        assert_eq!(store(4, 1).to_esr(), 0x9381_0046);
        assert!(store(4, 1).is_emulatable_access());
    }

    #[test]
    fn decodes_calls_and_breakpoints() {
        assert_eq!(decode(0x5a00_0000), Exception::Hvc { imm: 0 });
        assert_eq!(decode(0x5e00_1234), Exception::Smc { imm: 0x1234 });
        assert_eq!(decode(0xf200_0800), Exception::Breakpoint { imm: 0x800 });
        assert_eq!(decode(0x0200_0000), Exception::Unknown);
        assert_eq!(decode(0x1e00_0000), Exception::FpAccess);
        assert_eq!(decode(0x0600_0000), Exception::Wait(WaitKind::Wfi));
        assert_eq!(decode(0x0600_0001), Exception::Wait(WaitKind::Wfe));
        assert_eq!(decode(0x0600_0002), Exception::Wait(WaitKind::Wfit));
        assert_eq!(decode(0x0600_0003), Exception::Wait(WaitKind::Wfet));
        assert_eq!(
            decode(0x8a00_0000),
            Exception::Other {
                class: 0x22,
                iss: 0
            },
            "PC alignment fault is not named yet"
        );
    }

    /// `mrs x3, MIDR_EL1` (S3_0_C0_C0_0).
    #[test]
    fn decodes_a_sysreg_read() {
        let midr = SysRegAccess {
            op0: 3,
            op1: 0,
            crn: 0,
            crm: 0,
            op2: 0,
            rt: 3,
            read: true,
        };
        let esr = midr.to_esr();
        assert_eq!(esr, 0x6230_0061);
        assert_eq!(decode(esr), Exception::SysReg(midr));
        assert_eq!(midr.to_string(), "S3_0_C0_C0_0");
    }

    #[test]
    fn fault_codes_round_trip() {
        for code in 0u8..64 {
            let status = FaultStatus::from_code(code);
            assert_eq!(status.code(), code, "{status:?}");
        }
        assert_eq!(FaultStatus::from_code(0x2b), FaultStatus::Translation(-1));
    }

    #[test]
    fn data_aborts_round_trip() {
        let mut rng = Rng::new(0x0e5e);
        for _ in 0..crate::testutil::scaled(100_000) {
            let iss = (rng.next_u64() as u32) & 0x01ff_ffff;
            // Bits 13 and 12:11 (VNCR, SET) are not modelled; clear them.
            let iss = iss & !(0b111 << 11);
            let esr = (u64::from(class::DABT_LOWER) << 26) | (1 << 25) | u64::from(iss);
            let Exception::DataAbort(abort) = decode(esr) else {
                panic!("{esr:#x}")
            };
            assert_eq!(abort.to_esr(), esr, "{abort:?}");
        }
    }

    #[test]
    fn sysreg_accesses_round_trip() {
        let mut rng = Rng::new(0x5e5);
        for _ in 0..crate::testutil::scaled(100_000) {
            let iss = (rng.next_u64() as u32) & 0x003f_ffff;
            let esr = (u64::from(class::SYSREG64) << 26) | (1 << 25) | u64::from(iss);
            let Exception::SysReg(access) = decode(esr) else {
                panic!("{esr:#x}")
            };
            assert_eq!(access.to_esr(), esr, "{access:?}");
        }
    }

    /// Every class, random syndromes and random top halves: never panics,
    /// and the class always comes from bits 31:26.
    #[test]
    fn decode_is_total() {
        let mut rng = Rng::new(0xdec0de);
        for _ in 0..crate::testutil::scaled(1_000_000) {
            let esr = rng.next_u64();
            let exception = decode(esr);
            if let Exception::Other { class, iss: bits } = exception {
                assert_eq!(class, exception_class(esr));
                assert_eq!(bits, iss(esr));
            }
        }
    }

    #[test]
    fn loads_extend_like_the_cpu() {
        let mut load = store(1, 2);
        load.write = false;

        // ldrb w2: zero-extended byte.
        load.sixty_four_bit = false;
        assert_eq!(load.load_value(0xffff_ffff_ffff_ff80), 0x80);

        // ldrsb w2: sign-extended into 32 bits, top half of x2 cleared.
        load.sign_extend = true;
        assert_eq!(load.load_value(0x80), 0xffff_ff80);

        // ldrsb x2: sign-extended into 64 bits.
        load.sixty_four_bit = true;
        assert_eq!(load.load_value(0x80), 0xffff_ffff_ffff_ff80);
        assert_eq!(load.load_value(0x7f), 0x7f);

        // ldrsw x2.
        load.access_size = 4;
        assert_eq!(load.load_value(0x8000_0000), 0xffff_ffff_8000_0000);

        // ldr x2: all 64 bits, no extension possible.
        load.access_size = 8;
        assert_eq!(
            load.load_value(0x8000_0000_0000_0000),
            0x8000_0000_0000_0000
        );
    }

    #[test]
    fn only_plain_device_accesses_are_emulatable() {
        let ok = store(4, 1);
        assert!(ok.is_emulatable_access());
        let cases = [
            DataAbort {
                syndrome_valid: false,
                ..ok
            },
            DataAbort {
                external_abort: true,
                ..ok
            },
            DataAbort {
                cache_maintenance: true,
                ..ok
            },
            DataAbort {
                stage1_walk: true,
                ..ok
            },
            DataAbort {
                status: FaultStatus::Permission(3),
                ..ok
            },
            DataAbort {
                status: FaultStatus::Alignment,
                ..ok
            },
        ];
        for case in cases {
            assert!(!case.is_emulatable_access(), "{case:?}");
        }
    }
}
