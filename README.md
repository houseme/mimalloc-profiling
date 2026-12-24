# mimalloc-profiling

Collect sampled Rust allocations and live heap snapshots as uncompressed
[pprof](https://github.com/google/pprof) protobufs. The application selects one
global allocator and owns the reporting schedule. The library starts no
background threads and performs no uploads.

## Choose one allocator

For a checkout next to your application, use the official Microsoft bindings
with this manifest.

```toml
[dependencies]
mimalloc-profiling = { path = "../mimalloc-profiling" }
mimalloc = "3.7.3"
```

For the RustFS bindings, replace the last dependency with this alias. The Rust
code stays the same.

```toml
mimalloc = { package = "rustfs-mimalloc", version = "0.8.2" }
```

Both native crates declare `links = "mimalloc"`. Keep exactly one provider
in a Cargo dependency graph. The profiling library has no allocator dependency
and also accepts `std::alloc::System` or another `GlobalAlloc` implementation.
Switching providers requires rebuilding the application.

## Record a profile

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

Use `report()` for an owned vector. For periodic snapshots, consume each
report before the next `report_into(&mut bytes)` replaces its contents.
Reusing the vector retains its capacity. The caller may shrink it after
an unusually large report. A stopped session returns `Error::Inactive` and
leaves the vector untouched. Only one session can run at a time. Collect a
final report before calling `stop()` or dropping the owner.

The same library instance must supply the global wrapper and the session.
Adapters using the older `rustfs-mimalloc-profiling` package own separate
recorder state. Migrate both ends together or pass the encoded bytes to a
consumer directly. Direct C allocations and allocations made before startup
are outside the sampling window.

## Reading the data

- `alloc_objects` and `alloc_space` estimate newly allocated objects and
  requested bytes in the drained interval. The `__delta__="false"` label
  tells compatible collectors that these are already interval values.
- `live_heap_tracking` adds `inuse_objects` and `inuse_space` for retained
  sampled allocations. The live snapshot spans individual shards and can
  observe concurrent changes. Estimates do not measure RSS.
- `mimalloc_stats()` exposes pending records, drops, report timing and live
  metadata size. A bounded drain can leave work for the next report. Inspect
  both drop counters when tuning the sample interval or buffer capacities.
  Statistics read the registered rings without allocating. A busy registry
  or ring yields `buffered_samples: None`. Retry later before assuming the
  queue is empty.
- `MimallocStackCapture::Portable` is the default. `Native` uses glibc
  backtrace on Linux GNU and returns a configuration error elsewhere.
  Linux and Apple builds collect image mappings and build IDs. Preserve
  debug information for file and line resolution. Keep sampled code loaded
  through reporting and avoid concurrent image loading on Apple platforms.
- The application-only `no_hooks` feature removes recording from optimized
  allocation paths. It disables session startup for all users of this crate
  in the feature-unified graph. Native mimalloc profiling options have no
  effect on this Rust sampler.

See [DESIGN.md](DESIGN.md) for the sampling estimator, queue bounds and
session synchronization.

## Validation and overhead

Run the core and the two isolated provider workspaces with stable Rust.
The process-wide sampler requires serial test cases. Individual stress tests
create their own concurrent workers.

```sh
cargo test --locked -- --test-threads=1
cargo test --locked --features no_hooks
cargo test --locked --release --test pressure -- --include-ignored --test-threads=1
for backend in upstream rustfs; do
    manifest="providers/$backend/Cargo.toml"
    cargo test --locked --manifest-path "$manifest" -- --include-ignored --test-threads=1
    cargo test --locked --manifest-path "$manifest" --release --test mimalloc_release
done
```

The small [profile example](examples/profile.rs) uses the system allocator.
The provider workspaces share benchmarks for bare allocation, inactive
hooks, allocation profiling and live heap tracking.

```sh
manifest=providers/upstream/Cargo.toml
cargo run --release --locked --manifest-path "$manifest" --example mimalloc_baseline
cargo run --release --locked --manifest-path "$manifest" --example mimalloc_overhead
MIMALLOC_BENCH_MODE=active MIMALLOC_BENCH_REPORT_INTERVAL_MS=25 \
MIMALLOC_BENCH_RING_CAPACITY=65536 \
cargo run --release --locked --manifest-path "$manifest" --example mimalloc_overhead
```

Use `MIMALLOC_BENCH_MODE=live` to include live tracking and
`MIMALLOC_BENCH_PPROF_PATH=last.pprof.gz` to export the last report.
Keep allocator, build flags, sample interval and workload constant when
comparing builds. Check repeatability, pending samples and losses before
drawing conclusions from throughput.

## Releases

The Release workflow runs the Linux and macOS checks for both allocators.
Use **Actions → Release → Run workflow** on `main` for a credentials-free
`cargo publish --dry-run`. Branch pushes run CI only.

1. Configure the repository Actions secret `CARGO_REGISTRY_TOKEN` with
   permission to publish `mimalloc-profiling` on crates.io.
2. Bump the package version in `Cargo.toml`. Run `cargo check` at the root
   and with each `providers/*/Cargo.toml` manifest. Commit the manifest and
   all three lockfiles to `main` and wait for CI to pass.
3. Push a matching tag from the tested commit, for example
   `git tag -a v0.1.0 -m v0.1.0` followed by `git push origin v0.1.0`.

Only a version tag pointing to a commit on `main` can trigger publication.
The workflow checks the registry archive against the local SHA-256 digest,
then creates a GitHub Release with generated notes and the verified crate.
For a partial failure, rerun the same workflow on the original tag. An
existing, non-yanked version is reused only if its checksum matches.

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
