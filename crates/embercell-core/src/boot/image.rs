//! The ARM64 Linux kernel `Image`: its header, and where it goes in RAM.
//!
//! An ARM64 kernel build produces `arch/arm64/boot/Image`, an uncompressed
//! file that starts with a 64-byte header (Linux's
//! `Documentation/arch/arm64/booting.rst`):
//!
//! ```text
//! offset  size  field
//! 0x00    4     code0         executable code (often "MZ" for the EFI stub)
//! 0x04    4     code1         executable code
//! 0x08    8     text_offset   where to place the image past a 2 MiB boundary
//! 0x10    8     image_size    bytes of memory the kernel needs, bss included
//! 0x18    8     flags         endianness, page size, placement
//! 0x20    24    reserved
//! 0x38    4     magic         "ARM\x64" (0x644d5241, little-endian)
//! 0x3c    4     reserved      offset of the PE header (EFI stub)
//! ```
//!
//! Every field is little-endian. The kernel must be loaded at a 2 MiB-aligned
//! address plus `text_offset`, with `image_size` bytes free from there; the
//! part past the end of the file (the bss) must be zero. Execution starts at
//! the first byte.
//!
//! Distributions often ship the kernel compressed (`vmlinuz`): gzip on
//! Debian's ARM64 packages, or an EFI "zboot" wrapper. Those are recognised
//! and reported, so the error says what to do.

use crate::error::{ErrorKind, Result};
use crate::memory::{GuestAddress, GuestMemory};

/// Size of the header.
pub const HEADER_SIZE: usize = 64;
/// The header's magic number, `"ARM\x64"`.
pub const MAGIC: u32 = 0x644d_5241;
/// The required alignment of the load base: 2 MiB.
pub const BASE_ALIGN: u64 = 2 * 1024 * 1024;
/// `text_offset` to assume when `image_size` is zero (kernels before 3.17).
pub const LEGACY_TEXT_OFFSET: u64 = 0x8_0000;

/// The page size a kernel was built for, from the header's flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageSize {
    /// Not stated.
    Unspecified,
    /// 4 KiB pages.
    K4,
    /// 16 KiB pages.
    K16,
    /// 64 KiB pages.
    K64,
}

/// What the header says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageHeader {
    /// Offset from a 2 MiB-aligned base to load the image at.
    pub text_offset: u64,
    /// Bytes of memory the kernel needs from its load address, bss included.
    /// 0 in kernels older than 3.17.
    pub image_size: u64,
    /// The kernel is big-endian (flags bit 0).
    pub big_endian: bool,
    /// The page size it was built for (flags bits 1 and 2).
    pub page_size: PageSize,
    /// The base may be any 2 MiB-aligned address in RAM, rather than as low
    /// as possible (flags bit 3).
    pub place_anywhere: bool,
    /// The header carries a PE header for EFI booting (code0 starts "MZ").
    pub efi_stub: bool,
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from(le32(b, at)) | u64::from(le32(b, at + 4)) << 32
}

impl ImageHeader {
    /// Read the header at the start of `image`.
    pub fn parse(image: &[u8]) -> Result<ImageHeader> {
        if image.starts_with(&[0x1f, 0x8b]) {
            return Err(ErrorKind::KernelGzip.into());
        }
        if image.len() >= 8 && &image[..2] == b"MZ" && &image[4..8] == b"zimg" {
            return Err(ErrorKind::KernelZboot.into());
        }
        let header = image
            .get(..HEADER_SIZE)
            .ok_or(ErrorKind::KernelTruncated { len: image.len() })?;
        let magic = le32(header, 0x38);
        if magic != MAGIC {
            return Err(ErrorKind::KernelNotImage { magic }.into());
        }
        let flags = le64(header, 0x18);
        Ok(ImageHeader {
            text_offset: le64(header, 0x08),
            image_size: le64(header, 0x10),
            big_endian: flags & 1 != 0,
            page_size: match (flags >> 1) & 3 {
                0 => PageSize::Unspecified,
                1 => PageSize::K4,
                2 => PageSize::K16,
                _ => PageSize::K64,
            },
            place_anywhere: flags & (1 << 3) != 0,
            efi_stub: &header[..2] == b"MZ",
        })
    }
}

/// Where a kernel will go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// The load address, which is also where execution starts.
    pub load: GuestAddress,
    /// Bytes reserved from `load`: the kernel's `image_size`, or the file's
    /// length for old kernels that do not state one.
    pub size: u64,
}

impl Placement {
    /// The first address after the kernel.
    pub fn end(&self) -> GuestAddress {
        // Cannot overflow: checked by `plan`.
        GuestAddress(self.load.0 + self.size)
    }
}

/// Decide where a kernel goes in the RAM region `[ram_start, ram_start +
/// ram_size)`: the lowest 2 MiB boundary in RAM plus `text_offset`. Refuses
/// kernels that do not fit, are big-endian, or claim to be smaller than
/// their own file.
pub fn plan(
    header: &ImageHeader,
    file_len: u64,
    ram_start: u64,
    ram_size: u64,
) -> Result<Placement> {
    if header.big_endian {
        return Err(ErrorKind::KernelBigEndian.into());
    }
    let (text_offset, size) = if header.image_size == 0 {
        (LEGACY_TEXT_OFFSET, file_len)
    } else {
        (header.text_offset, header.image_size)
    };
    if size < file_len {
        return Err(ErrorKind::KernelSizeMismatch {
            image_size: size,
            file_len,
        }
        .into());
    }
    let too_big = ErrorKind::KernelTooBig { size, ram_size };
    let ram_end = ram_start.checked_add(ram_size).ok_or(too_big.clone())?;
    let base = ram_start
        .checked_add(BASE_ALIGN - 1)
        .map(|a| a & !(BASE_ALIGN - 1))
        .ok_or(too_big.clone())?;
    let load = base.checked_add(text_offset).ok_or(too_big.clone())?;
    let end = load.checked_add(size).ok_or(too_big.clone())?;
    if end > ram_end {
        return Err(too_big.into());
    }
    Ok(Placement {
        load: GuestAddress(load),
        size,
    })
}

/// Copy a kernel into guest memory at its planned place and zero the rest of
/// its reserved size (the bss). Returns the placement; execution starts at
/// `placement.load`.
pub fn load(
    memory: &GuestMemory,
    image: &[u8],
    ram_start: u64,
    ram_size: u64,
) -> Result<Placement> {
    let header = ImageHeader::parse(image)?;
    let placement = plan(&header, image.len() as u64, ram_start, ram_size)?;
    memory.write(placement.load, image)?;
    let bss = placement.load.0 + image.len() as u64;
    memory.fill(GuestAddress(bss), 0, placement.end().0 - bss)?;
    Ok(placement)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::GRANULE;
    use crate::testutil::Rng;

    const RAM: u64 = 0x4000_0000;
    const MIB: u64 = 1024 * 1024;

    /// A header shaped like a Linux 6.x defconfig kernel's: EFI stub ("MZ"
    /// and a branch), text_offset 0, little-endian, 4 KiB pages, placeable
    /// anywhere (flags 0xa).
    fn header(text_offset: u64, image_size: u64, flags: u64) -> Vec<u8> {
        let mut h = vec![0u8; HEADER_SIZE];
        h[0..4].copy_from_slice(&0xfa40_5a4du32.to_le_bytes());
        h[4..8].copy_from_slice(&0x1400_0000u32.to_le_bytes());
        h[0x08..0x10].copy_from_slice(&text_offset.to_le_bytes());
        h[0x10..0x18].copy_from_slice(&image_size.to_le_bytes());
        h[0x18..0x20].copy_from_slice(&flags.to_le_bytes());
        h[0x38..0x3c].copy_from_slice(&MAGIC.to_le_bytes());
        h[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        h
    }

    #[test]
    fn reads_a_modern_header() {
        let h = ImageHeader::parse(&header(0, 0x2e3_0000, 0xa)).unwrap();
        assert_eq!(
            h,
            ImageHeader {
                text_offset: 0,
                image_size: 0x2e3_0000,
                big_endian: false,
                page_size: PageSize::K4,
                place_anywhere: true,
                efi_stub: true,
            }
        );
    }

    #[test]
    fn reads_every_flag_and_the_high_halves() {
        let parse =
            |flags| ImageHeader::parse(&header(0x1_0008_0000, 0x2_0000_1000, flags)).unwrap();
        let h = parse(0);
        assert_eq!(
            (h.text_offset, h.image_size),
            (0x1_0008_0000, 0x2_0000_1000)
        );
        assert!(!h.big_endian && !h.place_anywhere && h.efi_stub);
        assert_eq!(h.page_size, PageSize::Unspecified);
        assert_eq!(parse(1 << 1).page_size, PageSize::K4);
        assert_eq!(parse(2 << 1).page_size, PageSize::K16);
        assert_eq!(parse(3 << 1).page_size, PageSize::K64);
        assert!(parse(1).big_endian);
        assert!(parse(1 << 3).place_anywhere);
        assert!(
            !parse(!(1u64 << 3)).place_anywhere,
            "only bit 3 means place anywhere"
        );
        assert!(!parse(!1u64).big_endian, "only bit 0 means big-endian");
    }

    #[test]
    fn explains_compressed_kernels() {
        let kind = |r: Result<ImageHeader>| r.unwrap_err().kind().clone();
        let gz = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0];
        assert_eq!(kind(ImageHeader::parse(&gz)), ErrorKind::KernelGzip);
        let err = ImageHeader::parse(&gz).unwrap_err();
        assert!(err.entry().fix.contains("gunzip"), "the fix says how");
        let zboot = *b"MZ\0\0zimg";
        assert_eq!(kind(ImageHeader::parse(&zboot)), ErrorKind::KernelZboot);
        let mut not_image = [0u8; 64];
        not_image[0x38..0x3c].copy_from_slice(b"ELF!");
        assert_eq!(
            kind(ImageHeader::parse(&not_image)),
            ErrorKind::KernelNotImage {
                magic: u32::from_le_bytes(*b"ELF!")
            }
        );
        assert_eq!(
            kind(ImageHeader::parse(&[0u8; 63])),
            ErrorKind::KernelTruncated { len: 63 }
        );
    }

    #[test]
    fn plans_placement_on_a_2mib_boundary() {
        let h = ImageHeader::parse(&header(0x8_0000, 3 * MIB, 0x2)).unwrap();
        // RAM starting off a 2 MiB boundary: the base rounds up.
        let p = plan(&h, 64, RAM + 0x1000, 64 * MIB).unwrap();
        assert_eq!(p.load, GuestAddress(RAM + BASE_ALIGN + 0x8_0000));
        assert_eq!(p.end(), GuestAddress(RAM + BASE_ALIGN + 0x8_0000 + 3 * MIB));
        // Old kernels: no image_size, so text_offset 0x80000 and the file's size.
        let old = ImageHeader::parse(&header(0x1234, 0, 0)).unwrap();
        let p = plan(&old, 5 * MIB, RAM, 64 * MIB).unwrap();
        assert_eq!(p.load, GuestAddress(RAM + LEGACY_TEXT_OFFSET));
        assert_eq!(p.size, 5 * MIB);
    }

    #[test]
    fn refuses_what_cannot_boot() {
        let fits = |size, ram| {
            let h = ImageHeader::parse(&header(0, size, 0xa)).unwrap();
            plan(&h, 64, RAM, ram)
        };
        assert!(fits(4 * MIB, 4 * MIB).is_ok(), "exactly fills RAM");
        let kind = |r: Result<Placement>| r.unwrap_err().kind().clone();
        assert_eq!(
            kind(fits(4 * MIB + 1, 4 * MIB)),
            ErrorKind::KernelTooBig {
                size: 4 * MIB + 1,
                ram_size: 4 * MIB
            }
        );
        let small = ImageHeader::parse(&header(0, 100, 0xa)).unwrap();
        assert_eq!(
            kind(plan(&small, 200, RAM, 64 * MIB)),
            ErrorKind::KernelSizeMismatch {
                image_size: 100,
                file_len: 200
            }
        );
        let be = ImageHeader::parse(&header(0, MIB, 0xb)).unwrap();
        assert_eq!(
            kind(plan(&be, 64, RAM, 64 * MIB)),
            ErrorKind::KernelBigEndian
        );
        let huge = ImageHeader::parse(&header(u64::MAX - 10, MIB, 0xa)).unwrap();
        assert!(plan(&huge, 64, RAM, 64 * MIB).is_err());
        assert!(plan(&small, 64, u64::MAX - MIB, 2 * MIB).is_err());
    }

    #[test]
    fn loads_the_image_and_zeroes_its_bss() {
        let memory = GuestMemory::new(&[(GuestAddress(RAM), 256 * GRANULE)]).unwrap();
        // Dirty the RAM where the bss will be, to prove it gets zeroed.
        memory
            .write(GuestAddress(RAM + 0x2000), &[0xee; 0x100])
            .unwrap();
        let mut image = header(0, 0x3000, 0xa);
        image.extend_from_slice(&[0x11; 0x1000]); // "code"
        let p = load(&memory, &image, RAM, 256 * GRANULE).unwrap();
        assert_eq!(p.load, GuestAddress(RAM));
        assert_eq!(memory.read_u32(GuestAddress(RAM + 0x38)).unwrap(), MAGIC);
        assert_eq!(
            memory.read_le::<1>(GuestAddress(RAM + 0x1000)).unwrap(),
            [0x11]
        );
        assert_eq!(
            memory.read_u64(GuestAddress(RAM + 0x2000)).unwrap(),
            0,
            "bss zeroed"
        );
        assert_eq!(memory.read_u64(GuestAddress(RAM + 0x2ff8)).unwrap(), 0);
    }

    /// Random headers and RAM layouts: never a panic or an overflow, and any
    /// accepted plan lies inside RAM.
    #[test]
    fn random_headers_never_panic() {
        let mut rng = Rng::new(0x1a6e);
        for _ in 0..crate::testutil::scaled(200_000) {
            let mut bytes: Vec<u8> = (0..rng.below(80)).map(|_| rng.next_u64() as u8).collect();
            if rng.below(2) == 0 && bytes.len() >= HEADER_SIZE {
                bytes[0x38..0x3c].copy_from_slice(&MAGIC.to_le_bytes());
            }
            let Ok(h) = ImageHeader::parse(&bytes) else {
                continue;
            };
            let (start, size) = match rng.below(2) {
                0 => (rng.next_u64(), rng.next_u64()),
                _ => (RAM, 1 + rng.below(1 << 34)),
            };
            if let Ok(p) = plan(&h, rng.below(1 << 30), start, size) {
                assert!(p.load.0 >= start && p.end().0 <= start + size);
                let offset = if h.image_size == 0 {
                    LEGACY_TEXT_OFFSET
                } else {
                    h.text_offset
                };
                assert_eq!((p.load.0 - offset) % BASE_ALIGN, 0, "{h:?}");
            }
        }
    }
}
