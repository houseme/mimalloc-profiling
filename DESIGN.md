# Recording and reporting

Applications install `SamplingAllocator<A>` once and choose a single
`GlobalAlloc` provider. All four operations forward the original layout and
pointer to the same provider using static dispatch. Backend selection, the
report schedule, compression, storage and uploads belong to the application.
The native mimalloc profiler is independent of this Rust sampler.

## Session publication

An exclusive owner prepares the global queues and optional live table before
publishing a session. One cache-line-isolated atomic word encodes the lifecycle.

| Epoch | Meaning |
| --- | --- |
| 0 | No successful allocation observed |
| Positive even | Provider observed, recording inactive |
| Odd | Active session with a distinct generation |

The first successful allocation uses compare-exchange to leave zero. A delayed
observer cannot overwrite an already published session. After that transition
only the session owner updates the epoch. A release store publishes the
configuration. The allocation hook reads the epoch once with acquire ordering
before deciding whether to enter thread-local sampling. Stopping advances the
epoch before clearing data. Admission checks the generation again under the
destination lock, so a late stack capture cannot enter a restarted session.

A failed metadata reservation returns `MetadataAllocationFailed` and releases
ownership and partially allocated storage. Stop and drop clear registered
thread buffers and free shared queues and live maps. Workers retain their
fixed-capacity rings until thread exit. A stale owner cannot stop a new session.

## Sampling and overload

For an allocation of size S and mean interval R, the probability of observing
at least one Poisson event is p = 1 − exp(−S/R). A hit contributes 1/p objects
and S/p bytes. The aggregator rounds once per stack. A new exponential
interval begins after each hit, regardless of how many intervals the request
crossed. Unsampled events usually update only a thread-local countdown.

Stack capture runs under a recursion guard outside the queue lock. The first
hit registers a heap-backed FIFO with room for 64 events per thread. Registry
contention rejects the event and increments the drop counter. A full FIFO
tries one handoff to a bounded global shard. A worker exiting the process can
try each shard once. A reporter drains registered rings directly, including
those of idle workers. Drain budgets alternate between local and shared
sources. A growing output vector releases the source lock before reserving
space and checks availability again after reacquiring it.

## Live allocations

A sampled address belongs to one of up to 64 shards. For budgets below 64
the largest power of two within the budget determines the shard count.
Each active shard has at least one slot and uses a 512-bit membership
filter. A negative lookup avoids the map lock. Colliding addresses share
a counter, and saturation keeps the bit set until cleanup to avoid false
negatives. Admission has a bounded retry budget. Removing a tracked address
may wait for its shard lock and completes before the provider can reuse it.

Reallocation reserves the original entry until the provider returns.
Failure restores the entry. An in-place resize preserves its stack and
updates the size. A move independently samples the replacement. Reallocation
tokens carry the session generation. A snapshot copies one shard at a time,
so concurrent changes may appear on either side of the report boundary.
Live admissions and interval events have independent capacity limits and
drop counters.

## Encoding

The reporter suppresses self-sampling on its own thread while resolving
symbols, collecting mappings and emitting pprof. Resolution is shared across
stacks within the report. Encoding reuses a protobuf sample row and appends
the metadata tables once. `report_into` clears the caller's vector only after
checking the active session and writes the next profile directly into that
storage. `report` uses the same path with a new vector. The event and live
snapshot scratch vectors each retain up to 4 MiB between reports.

The sample label `__delta__="false"` identifies allocation data as interval
values. Live data describes current retained samples. Repeated live snapshots
do not count as additional reported allocation events.
