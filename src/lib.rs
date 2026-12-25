pub mod cli_setup;
pub mod config;
pub mod http;
mod mcp;
pub mod model;
pub mod service;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
