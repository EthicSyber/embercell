# 0003: Device accesses to nothing read as zero

**Decision.** A guest load or store to an address with no device behind it
reads as zero and is otherwise ignored. It is counted (`LoopStats::unmapped`).

**Why.** Guests probe for hardware at addresses that may be empty; real
buses often behave this way, and stopping the VM would turn an ordinary probe
into a crash. Silently succeeding is safe because no host state is touched.

**Cost.** Real ARM hardware may instead raise an external abort, which some
guest code relies on to detect missing devices. If a guest needs that, the
loop can inject an SError for chosen ranges; that would be a new record.
