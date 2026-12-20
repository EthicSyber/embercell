# 0002: Guest memory is copied, never lent, one atomic byte at a time

**Decision.** `GuestMemory` has no method that returns a reference into
guest RAM. Reads copy bytes out, writes copy them in, and each byte goes
through a relaxed `AtomicU8` load or store.

**Why.** The guest can change its RAM at any moment. A device holding a
reference could check a value and read it again after the guest changed it
(a time-of-check-to-time-of-use bug). With copies, a device only ever sees
the one value it checked. Plain copies were used until 0.0.7, but in Rust's
memory model a plain copy racing with another thread's write is undefined
behaviour, which lets the compiler assume the bytes are stable. Atomic
accesses make every race well defined. One access size (bytes) is used
everywhere, because racing atomic accesses of different sizes are not
allowed either.

**Cost.** Byte-by-byte copying is slower than `memcpy` for large transfers
such as loading a kernel. Relaxed byte atomics compile to plain byte loads
and stores, so the cost is the loop, not synchronisation. If profiling shows
it matters (disk I/O in 0.4), word-sized copies can be added for regions
the guest cannot touch at the same time, with a new record.
