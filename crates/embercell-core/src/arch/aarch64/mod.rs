//! ARM64 (AArch64) definitions.
//!
//! - Registers ([`Reg`]) and the entry processor state.
//! - [`esr`]: the exception-syndrome decoder.

pub mod esr;
pub mod psci;
pub mod sysreg;

use crate::error::{Error, ErrorKind, Result};

/// A guest CPU register that a backend can read or write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reg {
    /// A general-purpose register, `X0` to `X30`.
    X(u8),
    /// The program counter.
    Pc,
    /// The processor state (`CPSR` in Apple's API, `PSTATE` in Arm's manual).
    Pstate,
}

impl Reg {
    /// Number of general-purpose registers (`X0` to `X30`).
    pub const GPR_COUNT: u8 = 31;

    /// Build `Xn`, checking `n` is 0 to 30.
    pub fn x(n: u8) -> Result<Reg> {
        if n < Self::GPR_COUNT {
            Ok(Reg::X(n))
        } else {
            Err(Error::from(ErrorKind::InvalidRegister))
        }
    }

    /// A dense index for storing registers in an array: `X0`..`X30` are 0..30,
    /// then `Pc` is 31 and `Pstate` is 32.
    pub fn index(self) -> Result<usize> {
        match self {
            Reg::X(n) if n < Self::GPR_COUNT => Ok(usize::from(n)),
            Reg::X(_) => Err(Error::from(ErrorKind::InvalidRegister)),
            Reg::Pc => Ok(31),
            Reg::Pstate => Ok(32),
        }
    }

    /// How many slots [`Reg::index`] uses.
    pub const INDEX_COUNT: usize = 33;
}

/// The processor state a Linux kernel expects at entry: EL1 using SP_EL1
/// (`EL1h`), with debug, SError, IRQ and FIQ masked.
pub const PSTATE_EL1H_MASKED: u64 = 0x3c5;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_registers_are_checked() {
        assert_eq!(Reg::x(0), Ok(Reg::X(0)));
        assert_eq!(Reg::x(30), Ok(Reg::X(30)));
        assert_eq!(Reg::x(31), Err(Error::from(ErrorKind::InvalidRegister)));
        assert_eq!(
            Reg::X(31).index(),
            Err(Error::from(ErrorKind::InvalidRegister))
        );
    }

    #[test]
    fn indices_are_dense_and_distinct() {
        let mut seen = [false; Reg::INDEX_COUNT];
        let all = (0..Reg::GPR_COUNT)
            .map(Reg::X)
            .chain([Reg::Pc, Reg::Pstate]);
        for reg in all {
            let i = reg.index().unwrap();
            assert!(!seen[i], "{reg:?} reuses index {i}");
            seen[i] = true;
        }
        assert!(seen.iter().all(|&s| s));
    }
}
