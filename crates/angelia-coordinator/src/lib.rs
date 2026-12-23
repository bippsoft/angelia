//! Library half of `angelia-coordinator`, holding configuration, secrets, storage, telemetry and the client server.

pub mod auth;
pub mod config;
pub mod daemons;
pub mod passkey;
pub mod secret;
pub mod server;
pub mod storage;
pub mod telemetry;
pub mod tenant;
pub mod trace_context;

#[cfg(test)]
mod test_support;
