//! Bounded sampled-pointer tracking. Each pointer belongs to one shard, so
//! cross-thread frees have the same ownership rules as same-thread frees.

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use super::{
    HOT_ALLOCATION_STATE, SampleWeight, StackKey, session_is_current, splitmix64,
    try_lock_for_sample, with_profiler_suppressed,
};
use crate::{Error, Result};

const SHARD_COUNT: usize = 64;
// One 64-byte filter per shard. A negative lookup reads just one word.
const FILTER_WORDS: usize = 8;
const FILTER_BITS: usize = FILTER_WORDS * u64::BITS as usize;
// Zero disables tracking. A published nonzero count is always a power of two.
static ACTIVE_SHARDS: AtomicUsize = AtomicUsize::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static METADATA_PAYLOAD_BYTES: AtomicUsize = AtomicUsize::new(0);
static SHARDS: OnceLock<[LiveShard; SHARD_COUNT]> = OnceLock::new();

// Keep frequently written occupancy counters on separate cache lines.
#[repr(align(64))]
struct LiveShard {
    membership: [AtomicU64; FILTER_WORDS],
    entries: Mutex<LiveMap>,
    count: AtomicUsize,
}

struct LiveMap {
    samples: HashMap<usize, LiveEntry>,
    capacity: usize,
    // Saturation pins a bit until the session is cleared. Extra lookups are
    // safe, whereas clearing a bit too early could lose a tracked removal.
    membership_counts: [u8; FILTER_BITS],
}

#[derive(Copy, Clone)]
struct LiveEntry {
    sample: LiveAllocationSample,
    // Retaining the entry reserves rollback storage and prevents an address
    // reused by another thread from replacing metadata before realloc completes.
    reallocating: bool,
}

#[derive(Debug, Copy, Clone)]
pub(super) struct LiveAllocationSample {
    pub(super) stack: StackKey,
    // Preserve fractional weights until per-stack aggregation. Rounding each
    // pointer's object count would systematically bias similarly sized objects.
    pub(super) weighted_objects: f64,
    pub(super) weighted_bytes: f64,
}

#[inline]
fn active_count() -> usize {
    ACTIVE_SHARDS.load(Ordering::Acquire)
}

#[inline]
pub(super) fn enabled() -> bool {
    active_count() != 0
}

pub(super) fn prepare(enabled: bool, capacity: usize) -> Result<()> {
    clear();
    DROPPED.store(0, Ordering::Relaxed);
    if !enabled {
        return Ok(());
    }
    let shards = SHARDS.get_or_init(|| std::array::from_fn(|_| LiveShard::new()));
    // Config validation guarantees a positive budget. Never hash a pointer
    // into a shard that could not admit even one sample.
    let count = 1 << capacity.min(SHARD_COUNT).ilog2();
    let mut payload_bytes = 0_usize;
    for (index, shard) in shards[..count].iter().enumerate() {
        let shard_capacity = capacity / count + usize::from(index < capacity % count);
        let mut samples = HashMap::new();
        samples.try_reserve(shard_capacity).map_err(|_| {
            Error::MetadataAllocationFailed("mimalloc: cannot reserve live sample metadata")
        })?;
        let mut entries = shard.entries.lock().unwrap_or_else(|err| err.into_inner());
        entries.samples = samples;
        payload_bytes = payload_bytes.saturating_add(
            entries
                .samples
                .capacity()
                .saturating_mul(std::mem::size_of::<(usize, LiveEntry)>()),
        );
        entries.capacity = shard_capacity;
    }
    METADATA_PAYLOAD_BYTES.store(payload_bytes, Ordering::Relaxed);
    ACTIVE_SHARDS.store(count, Ordering::Release);
    Ok(())
}

pub(super) fn clear() {
    ACTIVE_SHARDS.store(0, Ordering::Release);
    if let Some(shards) = SHARDS.get() {
        for shard in shards {
            let mut entries = shard.entries.lock().unwrap_or_else(|err| err.into_inner());
            entries.samples = HashMap::new();
            entries.capacity = 0;
            entries.membership_counts.fill(0);
            shard.count.store(0, Ordering::Release);
            for word in &shard.membership {
                word.store(0, Ordering::Release);
            }
        }
    }
    METADATA_PAYLOAD_BYTES.store(0, Ordering::Relaxed);
}

pub(super) fn shard_and_bit(pointer: usize) -> (usize, usize) {
    let hash = splitmix64(pointer as u64);
    (
        hash as usize % SHARD_COUNT,
        (hash / SHARD_COUNT as u64) as usize % FILTER_BITS,
    )
}

#[inline]
fn active_shards() -> &'static [LiveShard] {
    let count = active_count();
    SHARDS.get().map_or(&[], |shards| &shards[..count])
}

#[inline]
fn shard_for(pointer: usize, count: usize) -> Option<(&'static LiveShard, usize)> {
    let mask = count.checked_sub(1)?;
    let shards = SHARDS.get()?;
    let (index, bit) = shard_and_bit(pointer);
    Some((&shards[index & mask], bit))
}

impl LiveShard {
    fn new() -> Self {
        Self {
            entries: Mutex::new(LiveMap {
                samples: HashMap::new(),
                capacity: 0,
                membership_counts: [0; FILTER_BITS],
            }),
            count: AtomicUsize::new(0),
            membership: [const { AtomicU64::new(0) }; FILTER_WORDS],
        }
    }

    fn maybe_contains(&self, bit: usize) -> bool {
        self.membership[bit / 64].load(Ordering::Acquire) & (1_u64 << (bit % 64)) != 0
    }
}

impl LiveMap {
    fn try_insert(
        &mut self,
        shard: &LiveShard,
        bit: usize,
        pointer: usize,
        sample: LiveAllocationSample,
    ) -> bool {
        // Tombstones can reduce HashMap's insertion capacity after churn.
        // Never let an allocator hook grow or rebuild the backing table.
        if self.samples.len() >= self.capacity || self.samples.len() >= self.samples.capacity() {
            return false;
        }
        let Entry::Vacant(slot) = self.samples.entry(pointer) else {
            return false;
        };
        slot.insert(LiveEntry {
            sample,
            reallocating: false,
        });
        let count = &mut self.membership_counts[bit];
        if *count == 0 {
            shard.membership[bit / 64].fetch_or(1_u64 << (bit % 64), Ordering::Release);
        }
        *count = count.saturating_add(1);
        // Writers are serialized by entries. Readers only need a sizing hint.
        shard.count.store(self.samples.len(), Ordering::Relaxed);
        true
    }

    fn remove_membership(&mut self, shard: &LiveShard, bit: usize) {
        let count = &mut self.membership_counts[bit];
        if *count != u8::MAX {
            *count -= 1;
            if *count == 0 {
                shard.membership[bit / 64].fetch_and(!(1_u64 << (bit % 64)), Ordering::Release);
            }
        }
        shard.count.store(self.samples.len(), Ordering::Relaxed);
    }
}

pub(super) fn record(pointer: usize, stack: StackKey, weight: SampleWeight, generation: u64) {
    let Some((shard, bit)) = shard_for(pointer, active_count()) else {
        return;
    };
    let Some(mut entries) = try_lock_for_sample(&shard.entries) else {
        // Contention drops are only charged to the event's own session: a
        // boundary-crossing in-flight hit must not inflate the successor
        // session's dropped-sample diagnostics (the counter resets in prepare).
        if session_is_current(generation) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
        return;
    };
    if !enabled() || !session_is_current(generation) {
        return;
    }
    if !entries.try_insert(
        shard,
        bit,
        pointer,
        LiveAllocationSample {
            stack,
            weighted_objects: weight.weighted_objects,
            weighted_bytes: weight.weighted_bytes,
        },
    ) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

#[inline]
pub(super) fn remove(pointer: usize) {
    let count = active_count();
    if count != 0 {
        remove_active(pointer, count);
    }
}

// Keep the map lookup out of the allocator shim and reuse the published count.
#[inline(never)]
fn remove_active(pointer: usize, count: usize) {
    let Some((shard, bit)) = shard_for(pointer, count) else {
        return;
    };
    if !shard.maybe_contains(bit) {
        return;
    }
    // Dropping a removal on contention would fabricate a live allocation.
    // This short critical section never allocates or resolves symbols.
    let mut entries = shard.entries.lock().unwrap_or_else(|err| err.into_inner());
    // A different allocation may already reuse the address freed by mimalloc
    // during an in-flight realloc. That allocation was not admitted to this
    // reserved slot, and must not remove the original realloc token's entry.
    if entries
        .samples
        .get(&pointer)
        .is_some_and(|entry| !entry.reallocating)
    {
        entries.samples.remove(&pointer);
        entries.remove_membership(shard, bit);
    }
}

pub(super) struct PendingReallocation {
    pointer: usize,
    generation: u64,
    finished: bool,
}

pub(super) fn begin_reallocation(pointer: usize) -> Option<PendingReallocation> {
    let (shard, bit) = shard_for(pointer, active_count())?;
    if !shard.maybe_contains(bit) {
        return None;
    }
    let mut entries = shard.entries.lock().unwrap_or_else(|err| err.into_inner());
    let entry = entries.samples.get_mut(&pointer)?;
    if entry.reallocating {
        return None;
    }
    entry.reallocating = true;
    Some(PendingReallocation {
        pointer,
        generation: HOT_ALLOCATION_STATE.load(),
        finished: false,
    })
}

impl PendingReallocation {
    pub(super) fn finish(
        mut self,
        new_pointer: usize,
        new_size: u64,
    ) -> Option<(LiveAllocationSample, u64)> {
        self.finished = true;
        let (shard, bit) = shard_for(self.pointer, active_count())?;
        let mut entries = shard.entries.lock().unwrap_or_else(|err| err.into_inner());
        if !enabled() || !session_is_current(self.generation) {
            return None;
        }
        if new_pointer == 0 || new_pointer == self.pointer {
            let entry = entries.samples.get_mut(&self.pointer)?;
            entry.reallocating = false;
            if new_pointer != 0 {
                entry.sample.weighted_bytes = entry.sample.weighted_objects * new_size as f64;
            }
            return None;
        }
        let entry = entries.samples.remove(&self.pointer)?;
        let mut sample = entry.sample;
        entries.remove_membership(shard, bit);
        drop(entries);
        sample.weighted_bytes = sample.weighted_objects * new_size as f64;
        Some((sample, self.generation))
    }
}

impl Drop for PendingReallocation {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        with_profiler_suppressed(|| {
            let Some((shard, _)) = shard_for(self.pointer, active_count()) else {
                return;
            };
            let mut entries = shard.entries.lock().unwrap_or_else(|err| err.into_inner());
            if enabled()
                && session_is_current(self.generation)
                && let Some(entry) = entries.samples.get_mut(&self.pointer)
            {
                entry.reallocating = false;
            }
        });
    }
}

pub(super) fn transfer_sample(pointer: usize, sample: LiveAllocationSample, generation: u64) {
    let Some((shard, bit)) = shard_for(pointer, active_count()) else {
        return;
    };
    let mut entries = shard.entries.lock().unwrap_or_else(|err| err.into_inner());
    if !enabled() || !session_is_current(generation) {
        return;
    }
    if !entries.try_insert(shard, bit, pointer, sample) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(all(test, not(feature = "no_hooks")))]
pub(super) fn snapshot() -> Vec<LiveAllocationSample> {
    let mut samples = Vec::new();
    snapshot_into(&mut samples);
    samples
}

pub(super) fn snapshot_into(samples: &mut Vec<LiveAllocationSample>) {
    samples.clear();
    let shards = active_shards();
    // Occupancy is only a sizing hint: workers can add/remove records while
    // reporting. Stable empty/sparse heaps need no whole-shard reservation.
    samples.reserve_exact(occupancy(shards));
    for shard in shards {
        snapshot_shard(shard, samples, Vec::reserve);
    }
}

fn snapshot_shard(
    shard: &LiveShard,
    samples: &mut Vec<LiveAllocationSample>,
    reserve: impl FnOnce(&mut Vec<LiveAllocationSample>, usize),
) {
    let mut entries = shard.entries.lock().unwrap_or_else(|err| err.into_inner());
    let capacity = entries.capacity;
    let rebuild = entries.samples.capacity() < capacity;
    let mut replacement = None;
    if rebuild || samples.capacity() - samples.len() < entries.samples.len() {
        drop(entries);
        replacement = rebuild.then(|| HashMap::with_capacity(capacity));
        // Any unlock can admit more records. Reserve this shard's full bound
        // before reacquiring it, so the copy and table rebuild cannot allocate.
        reserve(samples, capacity);
        entries = shard.entries.lock().unwrap_or_else(|err| err.into_inner());
    }
    let old = replacement.map(|mut replacement| {
        replacement.extend(
            entries
                .samples
                .iter()
                .map(|(pointer, entry)| (*pointer, *entry)),
        );
        std::mem::replace(&mut entries.samples, replacement)
    });
    samples.extend(entries.samples.values().map(|entry| entry.sample));
    drop(entries);
    // Table deallocation can enter allocator bookkeeping. Release it after
    // unlocking, including when a pending realloc reservation was copied.
    drop(old);
}

pub(super) fn sample_count() -> usize {
    occupancy(active_shards())
}

fn occupancy(shards: &[LiveShard]) -> usize {
    shards
        .iter()
        .map(|shard| shard.count.load(Ordering::Relaxed))
        .sum()
}

pub(super) fn dropped_sample_count() -> u64 {
    DROPPED.load(Ordering::Relaxed)
}

pub(super) fn metadata_payload_bytes() -> usize {
    METADATA_PAYLOAD_BYTES.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturated_filter_bit_never_hides_a_remaining_pointer() {
        let shard = LiveShard::new();
        let mut entries = shard.entries.lock().unwrap();
        let total = usize::from(u8::MAX) + 2;
        entries.capacity = total;
        entries.samples.reserve(total);
        let sample = LiveAllocationSample {
            stack: StackKey::from_parts([0; super::super::MAX_CAPTURE_DEPTH], 0),
            weighted_objects: 1.0,
            weighted_bytes: 128.0,
        };
        let bit = FILTER_BITS - 1;
        for pointer in 1..=total {
            assert!(entries.try_insert(&shard, bit, pointer, sample));
        }
        for pointer in 1..=total {
            assert!(shard.maybe_contains(bit));
            assert!(entries.samples.remove(&pointer).is_some());
            entries.remove_membership(&shard, bit);
            assert_eq!(shard.count.load(Ordering::Relaxed), total - pointer);
        }
        // A saturated bit must not affect the neighboring word.
        assert!(!shard.maybe_contains(bit - 64));
        assert!(entries.try_insert(&shard, bit - 64, 1, sample));
        assert!(shard.maybe_contains(bit - 64));
        entries.samples.remove(&1);
        entries.remove_membership(&shard, bit - 64);
        assert!(!shard.maybe_contains(bit - 64));
    }

    #[test]
    fn dense_filter_rejects_untracked_frees_without_false_negatives() {
        let shards = (0..SHARD_COUNT)
            .map(|_| LiveShard::new())
            .collect::<Vec<_>>();
        let sample = LiveAllocationSample {
            stack: StackKey::from_parts([0; super::super::MAX_CAPTURE_DEPTH], 0),
            weighted_objects: 1.0,
            weighted_bytes: 64.0,
        };
        for shard in &shards {
            let mut entries = shard.entries.lock().unwrap();
            entries.capacity = 256;
            entries.samples.reserve(256);
        }
        // Half the default live budget at a deterministic 64-byte stride.
        let retained = 8192;
        let mut single_word = [0u64; SHARD_COUNT];
        for pointer in 1..=retained {
            let (index, bit) = shard_and_bit(pointer * 64);
            single_word[index] |= 1 << (bit % 64);
            let shard = &shards[index];
            assert!(
                shard
                    .entries
                    .lock()
                    .unwrap()
                    .try_insert(shard, bit, pointer * 64, sample)
            );
        }
        let maybe_tracked = |pointer: usize| {
            let (index, bit) = shard_and_bit(pointer * 64);
            shards[index].maybe_contains(bit)
        };
        assert!((1..=retained).all(maybe_tracked));
        let probes = retained + 1..=retained * 2;
        let control = probes
            .clone()
            .filter(|&p| {
                let (index, bit) = shard_and_bit(p * 64);
                single_word[index] & (1 << (bit % 64)) != 0
            })
            .count();
        let lookups = probes.filter(|&p| maybe_tracked(p)).count();
        eprintln!(
            "untracked={retained} single_word_positives={control} filter_positives={lookups}"
        );
        assert!(lookups < control / 2);
    }

    #[test]
    fn snapshot_reserves_for_admissions_after_its_initial_estimate() {
        let sample = LiveAllocationSample {
            stack: StackKey::from_parts([42; super::super::MAX_CAPTURE_DEPTH], 1),
            weighted_objects: 1.0,
            weighted_bytes: 1024.0,
        };
        let shard = LiveShard {
            entries: Mutex::new(LiveMap {
                samples: (0..8)
                    .map(|pointer| {
                        (
                            pointer,
                            LiveEntry {
                                sample,
                                reallocating: pointer == 0,
                            },
                        )
                    })
                    .collect(),
                capacity: 8,
                membership_counts: [0; FILTER_BITS],
            }),
            count: AtomicUsize::new(8),
            membership: [const { AtomicU64::new(0) }; FILTER_WORDS],
        };
        let mut samples = Vec::with_capacity(1);
        samples.push(sample);
        let mut reserved_capacity = 0;
        snapshot_shard(&shard, &mut samples, |out, capacity| {
            assert!(
                shard.entries.try_lock().is_ok(),
                "reserve outside the shard lock"
            );
            out.reserve(capacity);
            reserved_capacity = out.capacity();
        });
        assert_eq!(
            samples.len(),
            9,
            "retain the prefix and every new admission"
        );
        assert_eq!(
            samples.capacity(),
            reserved_capacity,
            "copying must not grow storage"
        );
        let entries = shard.entries.lock().unwrap();
        assert!(
            entries.samples[&0].reallocating,
            "keep pending realloc state"
        );
        drop(entries);

        samples.clear();
        snapshot_shard(&shard, &mut samples, |_, _| {
            panic!("a preallocated snapshot must use the fast path")
        });
        assert_eq!(samples.len(), 8);

        // A churned table may have less insertion capacity than its logical
        // limit. Force a rebuild and admit another entry during the unlocked gap.
        shard.entries.lock().unwrap().capacity = 32;
        samples.clear();
        snapshot_shard(&shard, &mut samples, |out, capacity| {
            let mut entries = shard.entries.try_lock().expect("rebuild outside the lock");
            entries.samples.insert(
                99,
                LiveEntry {
                    sample,
                    reallocating: true,
                },
            );
            drop(entries);
            out.reserve(capacity);
            reserved_capacity = out.capacity();
        });
        assert_eq!(samples.len(), 9);
        assert_eq!(samples.capacity(), reserved_capacity);
        let entries = shard.entries.lock().unwrap();
        assert!(entries.samples.capacity() >= 32);
        assert!(entries.samples[&0].reallocating && entries.samples[&99].reallocating);
    }
}
