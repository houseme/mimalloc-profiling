#![cfg(not(feature = "no_hooks"))]

use std::alloc::System as Provider;

#[path = "support/report_into.rs"]
mod tests;
