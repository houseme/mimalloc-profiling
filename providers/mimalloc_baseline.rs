//! Bare provider for comparison with the sampling wrapper.

#[path = "mimalloc_benchmark/support.rs"]
mod support;

use support::{WorkloadConfig, print_workload, run_workload};

#[global_allocator]
static ALLOC: provider::MiMalloc = provider::MiMalloc;

fn main() {
    let config = WorkloadConfig::from_env();
    let result = run_workload(config);
    print_workload("mimalloc_baseline", config, result);
}
