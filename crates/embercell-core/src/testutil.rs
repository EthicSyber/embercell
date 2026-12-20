//! Helpers shared by the core's tests.

/// `n` normally; far fewer under Miri, which runs code about a hundred times
/// slower while checking it for undefined behaviour.
pub fn scaled(n: u64) -> u64 {
    if cfg!(miri) { (n / 1000).max(5) } else { n }
}

/// A small, seeded, in-house random generator (xorshift64*) for randomized
/// tests. The same seed always gives the same sequence, so a failure can be
/// replayed. Real fuzz targets come with version 0.1's fuzz harness.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A value in `0..bound`, or 0 when `bound` is 0.
    pub fn below(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            0
        } else {
            self.next_u64() % bound
        }
    }
}
