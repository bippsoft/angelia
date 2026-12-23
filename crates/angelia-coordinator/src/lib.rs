//! Library half of `angelia-coordinator`, holding configuration, secrets and telemetry.

pub mod config;
pub mod secret;
pub mod telemetry;
pub mod trace_context;

#[cfg(test)]
mod test_support;
