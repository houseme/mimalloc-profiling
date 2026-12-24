//! Sampled allocation and optional live heap profiling for mimalloc.
//!
//! Wrap one provider, such as `mimalloc::MiMalloc` or `rustfs_mimalloc::MiMalloc`,
//! in [`SamplingAllocator`]. The application owns the [`Profiler`] and decides
//! when to collect and upload uncompressed pprof protobuf bytes. Use
//! [`Profiler::report_into`] to reuse storage across intervals.
//! The application-level `no_hooks` feature disables observation for the entire
//! feature-unified dependency graph; [`Profiler::start`] then rejects sessions.
//!
//! ```no_run
//! use mimalloc_profiling::{MimallocConfig, Profiler, SamplingAllocator};
//!
//! #[global_allocator]
//! static ALLOC: SamplingAllocator<std::alloc::System> =
//!     SamplingAllocator::with_allocator(std::alloc::System);
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut profiler = Profiler::start(MimallocConfig {
//!     live_heap_tracking: true,
//!     ..MimallocConfig::default()
//! })?;
//! let retained = vec![0_u8; 2 * 1024 * 1024];
//! std::hint::black_box(&retained);
//! let bytes = profiler.report()?;
//! profiler.stop();
//! std::fs::write("heap.pprof", bytes)?;
//! # Ok(())
//! # }
//! ```
//!
//! Only Rust allocations through the wrapper after session initialization are
//! observed. Requested byte sizes are sampling-weighted, not process RSS or
//! allocator usable sizes. Live tracking is opt-in and bounded; inspect
//! [`mimalloc_stats`] for dropped records. See the crate README for platform,
//! concurrency, and performance limitations.
//!
//! # Native profiling
//! This crate uses the [`std::alloc::GlobalAlloc`] contract and needs no native
//! profiler hooks. Direct C allocations bypass the wrapper. An application's
//! allocator and session owner must use the same instance of this crate.

mod error;
mod memory_pprof;
mod profiler;

/// Standard pprof protobuf types for decoding or consuming reports with `prost`.
pub mod pprof;

pub use error::Error;
pub use profiler::{
    MimallocConfig, MimallocStackCapture, MimallocStats, Profiler, SamplingAllocator,
    last_report_elapsed_micros, mimalloc_stats,
};

/// Result of starting a profiling session or collecting a report.
pub type Result<T> = std::result::Result<T, Error>;
