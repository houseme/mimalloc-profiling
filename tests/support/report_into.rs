use mimalloc_profiling::{
    Error, MimallocConfig, Profiler, SamplingAllocator, mimalloc_stats, pprof::Profile,
};
use prost::Message;
use std::alloc::{GlobalAlloc, Layout};

// Only explicit calls are sampled, so the decoder cannot pollute the next interval.
#[test]
fn report_into_reuses_storage_and_replaces_the_previous_interval() {
    let allocator = SamplingAllocator::with_allocator(super::Provider);
    let layout = Layout::from_size_align(129, 256).unwrap();
    let allocate = || {
        // SAFETY: The layout is nonempty and every returned block is freed by the caller.
        let ptr = unsafe { allocator.alloc(layout) };
        assert!(!ptr.is_null());
        assert_eq!(ptr.addr() % layout.align(), 0);
        ptr
    };
    let before = allocate();
    let mut profiler = Profiler::start(MimallocConfig {
        sample_interval_bytes: 1,
        live_heap_tracking: true,
        ..MimallocConfig::default()
    })
    .unwrap();
    let retained = allocate();
    let mut output = vec![0xff; 256 * 1024];
    let original = output.as_ptr();
    for expected in [[1, 129, 1, 129], [0, 0, 1, 129]] {
        profiler.report_into(&mut output).unwrap();
        assert_eq!(original, output.as_ptr());
        let profile = Profile::decode(output.as_slice()).unwrap();
        assert_eq!(profile.sample.len(), 1);
        assert_eq!(profile.sample[0].value, expected);
    }
    // SAFETY: Each allocation is freed once with its original layout and provider.
    unsafe {
        allocator.dealloc(before, layout);
        allocator.dealloc(retained, layout);
    }
    profiler.report_into(&mut output).unwrap();
    assert!(
        Profile::decode(output.as_slice())
            .unwrap()
            .sample
            .is_empty()
    );
    assert_eq!(original, output.as_ptr());
    assert_eq!(mimalloc_stats().reports, 3);
    assert_eq!(mimalloc_stats().reported_samples, 1);
    profiler.stop();
    let last = output.clone();
    assert_eq!(profiler.report_into(&mut output), Err(Error::Inactive));
    assert_eq!(last, output);
}
