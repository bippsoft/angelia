//! Library half of `angelia-coordinator`, holding configuration, secrets, storage and telemetry.

pub mod config;
pub mod secret;
pub mod storage;
pub mod telemetry;
pub mod trace_context;

#[cfg(test)]
mod test_support;
