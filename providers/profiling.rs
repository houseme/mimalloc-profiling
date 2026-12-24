use mimalloc_profiling::SamplingAllocator;

#[global_allocator]
static ALLOC: SamplingAllocator<provider::MiMalloc> =
    SamplingAllocator::with_allocator(provider::MiMalloc);

#[path = "../tests/support/profiling.rs"]
mod tests;
