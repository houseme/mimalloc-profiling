# Changelog

## [Unreleased]

## [0.1.0] - 2026-12-24

First standalone release of `mimalloc-profiling`. Applications choose their
allocator and receive uncompressed pprof reports without an uploader.

### Added

- Introduced `SamplingAllocator<A>` for Rust `GlobalAlloc` providers. A
  `Profiler` session records sampled allocations and optional live heap
  snapshots, including cross-thread frees and reallocations. Use `report()`
  for owned pprof bytes or `report_into()` to reuse a buffer. The `no_hooks`
  feature compiles out observation in optimized builds. ([5b6ecb7])
- Added isolated tests and overhead benchmarks for `mimalloc 3.7.3` and
  `rustfs-mimalloc 0.8.2`. Both providers use the same sampling core. ([5353206])
- Added Linux and macOS CI, manual release dry runs, and tag-driven
  publication to crates.io and GitHub Releases with archive checksum
  verification. ([797443b])

### Changed

- `mimalloc_stats()` now reads pending sample counts without allocating or
  waiting for locks. If the registry or a thread buffer is busy,
  `buffered_samples` returns `None`. ([0c607e7])
- Live tracking now reads the active shard count once per deallocation and
  reuses it for the pointer lookup. ([40c946f])

### Fixed

- Fixed a case where an empty live table could reject a sample when
  `max_live_samples` was below 64. Every address now maps to a shard
  with at least one slot, even with a one-sample budget. ([8172a15])

[5b6ecb7]: https://github.com/houseme/mimalloc-profiling/commit/5b6ecb78c50bf0706ab28c124eaf6c8842cf635c
[5353206]: https://github.com/houseme/mimalloc-profiling/commit/535320604f540c9d0025b6b40a205012bf6ec412
[797443b]: https://github.com/houseme/mimalloc-profiling/commit/797443b78dc8feac95dc1c7a9e45a480cd58f2f1
[0c607e7]: https://github.com/houseme/mimalloc-profiling/commit/0c607e7e94cdf8315cb8d49b6e6db9c50e40dce8
[40c946f]: https://github.com/houseme/mimalloc-profiling/commit/40c946fba924b9e67c3f26628132114fe84e9363
[8172a15]: https://github.com/houseme/mimalloc-profiling/commit/8172a15f3729bba6333ea4576a956930e80043b5

[Unreleased]: https://github.com/houseme/mimalloc-profiling/compare/v0.1.0...main
[0.1.0]: https://github.com/houseme/mimalloc-profiling/releases/tag/v0.1.0
