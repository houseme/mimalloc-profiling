#![cfg(not(feature = "no_hooks"))]

use mimalloc_profiling::{MimallocConfig, Profiler, SamplingAllocator, mimalloc_stats};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct CountAllocations;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: Every block is allocated and freed by System with the original
// layout. The counter is thread-local, allocation-free and teardown safe.
unsafe impl GlobalAlloc for CountAllocations {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|count| count.set(count.get().saturating_add(1)));
        // SAFETY: The caller provided a valid, nonempty layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: This allocator returned the block from System.
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static GLOBAL: SamplingAllocator<CountAllocations> =
    SamplingAllocator::with_allocator(CountAllocations);

#[test]
fn reading_stats_with_registered_samples_does_not_allocate() {
    let mut profiler = Profiler::start(MimallocConfig {
        sample_interval_bytes: 1,
        ..Default::default()
    })
    .unwrap();
    let bytes = std::hint::black_box(vec![0u8; 512]);
    let buffered = mimalloc_stats().buffered_samples.unwrap();
    assert!(buffered > 0);
    let start = ALLOCATIONS.get();
    for _ in 0..1000 {
        assert_eq!(
            std::hint::black_box(mimalloc_stats()).buffered_samples,
            Some(buffered)
        );
    }
    let extra = ALLOCATIONS.get() - start;
    profiler.stop();
    std::hint::black_box(bytes);
    assert_eq!(extra, 0);
}
