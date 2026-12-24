# mimalloc-profiling

[![Crates.io](https://img.shields.io/crates/v/mimalloc-profiling.svg)](https://crates.io/crates/mimalloc-profiling)
[![Documentation](https://docs.rs/mimalloc-profiling/badge.svg)](https://docs.rs/mimalloc-profiling)
[![CI](https://github.com/houseme/mimalloc-profiling/actions/workflows/ci.yml/badge.svg)](https://github.com/houseme/mimalloc-profiling/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-stable-orange.svg)](#rust-toolchain-compatibility)

Find which Rust call sites allocate the most memory and which allocations
remain live. `mimalloc-profiling` wraps a single `GlobalAlloc` implementation
and returns uncompressed [pprof](https://github.com/google/pprof) protobufs.
Your application decides when to record, save or upload each report.

[Configuration](#configuration) · [Diagnostics](#diagnostics) ·
[Design](DESIGN.md) · [Changelog](CHANGELOG.md)

## Try it locally

Run the [example](examples/profile.rs) from the repository root. It uses
`std::alloc::System`, keeps a 2 MiB buffer alive through the snapshot and
writes `heap.pprof` in the current directory.

```sh
cargo run --locked --example profile
pprof -top -sample_index=inuse_space heap.pprof
```

The second command requires the optional `pprof` CLI. Use
`-sample_index=alloc_space` to inspect allocation traffic instead.

## Add it to an application

Add the profiler and one allocator to your `Cargo.toml`. This example
uses Microsoft's `mimalloc` bindings.

```toml
[dependencies]
mimalloc-profiling = "0.1.0"
mimalloc = "3.7.3"
```

To use the RustFS bindings, replace only the `mimalloc` line. The alias keeps
the Rust imports unchanged.

```toml
mimalloc = { package = "rustfs-mimalloc", version = "0.8.2" }
```

For a local checkout beside your application, replace the profiler dependency
with `mimalloc-profiling = { path = "../mimalloc-profiling" }`.

Both native providers declare `links = "mimalloc"`. Choose one per dependency
graph and rebuild to switch. The profiler itself has no allocator dependency.
It forwards allocation, zeroing, resizing and deallocation to the provider
using static dispatch.

### Capture a live heap snapshot

Install the wrapper once in the application binary. Replace the example
allocation with the work you want to measure.

```rust
use mimalloc::MiMalloc;
use mimalloc_profiling::{MimallocConfig, Profiler, SamplingAllocator};

#[global_allocator]
static GLOBAL: SamplingAllocator<MiMalloc> = SamplingAllocator::with_allocator(MiMalloc);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut profiler = Profiler::start(MimallocConfig {
        sample_interval_bytes: 64 * 1024,
        live_heap_tracking: true,
        ..Default::default()
    })?;

    let retained = vec![0_u8; 2 * 1024 * 1024];
    let mut bytes = Vec::new();
    profiler.report_into(&mut bytes)?;
    std::hint::black_box(&retained);
    profiler.stop();

    std::fs::write("heap.pprof", bytes)?;
    Ok(())
}
```

For a single report, `profiler.report()?` returns an owned `Vec<u8>`.
For periodic reports, consume the bytes before the next `report_into` call
replaces them. The vector retains its capacity. To decode a report in Rust,
use `mimalloc_profiling::pprof::Profile` with `prost::Message` from `prost 0.14`.

Only one session can run per process. Collect the final report before
`stop()` or drop, since both discard pending samples. Calling `stop()` again
is safe. A stopped profiler returns `Error::Inactive` and leaves the output
buffer untouched.

## Interpret a report

The sampler estimates requested bytes and object counts from allocations
that pass through the wrapper during the session. Direct C allocations,
pre-existing objects and process RSS are outside its scope.

| Sample types | What they measure | Default view |
| --- | --- | --- |
| `alloc_objects`, `alloc_space` | New allocation events drained for this report | `alloc_space` |
| `inuse_objects`, `inuse_space` | Sampled objects still live when their shard was read | `inuse_space` when live tracking is enabled |

For example, a retained buffer can appear in two consecutive live snapshots
while contributing allocation traffic only to the first. Freeing it on
another thread removes it from subsequent snapshots. An in-place resize
keeps the original allocation stack. A move samples the replacement
independently, and a failed resize preserves the old entry.

The `__delta__="false"` label tells compatible collectors that allocation
values already describe intervals. A drain limit can defer events to later
reports. A live snapshot reads one shard at a time while workers continue
to allocate and free memory.

## Configuration

Start with `MimallocConfig::default()` and override the fields you need.

| Field | Default | Effect |
| --- | --- | --- |
| `sample_interval_bytes` | 1 MiB | Mean spacing of Poisson samples. Smaller values capture more stacks and increase CPU cost. |
| `max_depth` | 64 | Maximum stack depth, from 1 to 64. |
| `stack_capture` | `Portable` | Use `MimallocStackCapture::Native` on Linux with glibc for native stack capture. |
| `ring_capacity` | 512 | Shared event capacity, in addition to 64 records per sampling thread. |
| `report_drain_limit` | 1,000,000 | Maximum allocation events per report. Live snapshots have their own budget. |
| `live_heap_tracking` | `false` | Track sampled pointers across reports. Freeing a tracked pointer may wait for its shard lock. |
| `max_live_samples` | 16,384 | Preallocated live entry budget shared across up to 64 shards. Small budgets use fewer shards. |

The interval, ring capacity and drain limit must be positive. Live tracking
also requires a positive live budget. Workers allocate their thread-local
rings on the first sample and retain the storage until thread exit.

The application-only `no_hooks` feature compiles the wrapper down to plain
allocator forwarding in optimized builds. It disables profiling for every
consumer of the same feature-unified crate. Native mimalloc profiling
options operate independently of this sampler.

## Diagnostics

`mimalloc_stats()` reads counters without allocating or waiting for a busy
registry or ring. Compare successive snapshots to spot growing losses.

| Signal | What to check |
| --- | --- |
| `buffered_samples` | `Some(n)` estimates the backlog. `None` means a lock was busy. Retry before assuming the queue is empty. |
| `dropped_samples` | Check queue pressure and contention. Report more often, increase `ring_capacity` or sample less frequently. |
| `dropped_live_samples` | Check the live budget and shard contention. A single shard can fill before the total budget is exhausted. |
| `reported_samples` | Counts drained allocation records before stack aggregation. Repeated live snapshots do not increase it. |
| `live_metadata_payload_bytes` | Preallocated live entry storage, excluding table overhead and allocator bookkeeping. |
| `last_pprof_encode_elapsed_micros` | Mapping collection and encoding time. Compare with `last_report_elapsed_micros()` for the full report cost. |

### If startup fails

- `AllocatorNotObserved` means the wrapper has not yet seen a successful
  allocation. Check the global allocator and make sure the application and
  its profiler adapter use the same instance of this crate. The older
  `rustfs-mimalloc-profiling` package has separate recorder state.
- `AlreadyActive` means an existing session owns the recorder. Stop or drop
  that owner before starting another session.
- `InvalidConfig` can indicate an invalid bound, unsupported capture mode
  or enabled `no_hooks` feature. Check the error message for the specific cause.
- `MetadataAllocationFailed` releases session ownership. Retry with smaller
  event or live capacities.

## Rust toolchain compatibility

This crate uses Rust 2024. CI tests stable Rust on Linux and macOS with
both providers. The manifest declares no minimum Rust version.

Portable capture is the default. Native capture requires Linux with glibc.
Linux, macOS and iOS builds collect executable mappings and build IDs where
available. Preserve debug information for file and line resolution. Keep
sampled code loaded through reporting and avoid concurrent image loading
or unloading on Apple platforms.

## Validation and overhead

The [CI workflow](https://github.com/houseme/mimalloc-profiling/actions/workflows/ci.yml) tests the core and each provider
in separate Cargo workspaces. Run session tests serially because they share
the process recorder. Stress tests create their own concurrent workers.

```sh
export RUST_TEST_THREADS=1
cargo test --locked
cargo test --locked --features no_hooks
cargo test --locked --release --test pressure -- --include-ignored
for backend in upstream rustfs; do
    manifest="providers/$backend/Cargo.toml"
    cargo test --locked --manifest-path "$manifest" -- --include-ignored
    cargo test --locked --manifest-path "$manifest" --release --test mimalloc_release --test report_into
    cargo test --locked --manifest-path "$manifest" --examples
done
```

Compare bare allocation, inactive hooks, active sampling and live tracking
with the same provider and build settings.

```sh
manifest=providers/upstream/Cargo.toml
cargo run --release --locked --manifest-path "$manifest" --example mimalloc_baseline
cargo run --release --locked --manifest-path "$manifest" --example mimalloc_overhead
for mode in active live; do
    MIMALLOC_BENCH_MODE="$mode" MIMALLOC_BENCH_REPORT_INTERVAL_MS=25 \
    MIMALLOC_BENCH_RING_CAPACITY=65536 \
    cargo run --release --locked --manifest-path "$manifest" --example mimalloc_overhead
done
```

Use `providers/rustfs/Cargo.toml` for the RustFS provider. Set
`MIMALLOC_BENCH_PPROF_PATH=last.pprof.gz` to export the last active or live
report. Check repeatability, pending samples and both drop counters before
drawing conclusions from throughput.

## Releases

The [Release workflow](https://github.com/houseme/mimalloc-profiling/actions/workflows/release.yml) runs the Linux and
macOS checks for both allocators.
Use **Actions → Release → Run workflow** on `main` for a credentials-free
`cargo publish --dry-run`. Branch pushes run CI only.

1. Configure the repository Actions secret `CARGO_REGISTRY_TOKEN` with
   permission to publish `mimalloc-profiling` on crates.io.
2. Set the release version in `Cargo.toml` and move the corresponding
   changes from `Unreleased` to a dated entry in [CHANGELOG.md](CHANGELOG.md).
   Run `cargo check` at the root and with each `providers/*/Cargo.toml`
   manifest. Commit the version, changelog and updated lockfiles to `main`
   and wait for CI to pass.
3. Push a matching tag from the tested commit, for example
   `git tag -a v0.1.0 -m v0.1.0` followed by `git push origin v0.1.0`.

Only a version tag pointing to a commit on `main` can trigger publication.
The workflow checks the registry archive against the local SHA-256 digest,
then creates a GitHub Release with generated notes and the verified crate.
For a partial failure, rerun the same workflow on the original tag. An
existing, non-yanked version is reused only if its checksum matches.

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
