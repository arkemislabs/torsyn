//! Torsyn: memory and an immune system for AI coding agents.
//!
//! The chat agent records lessons through the MCP server (`torsyn mcp`); the hooks (`torsyn hook <event>`)
//! show them at the right moment and block tool calls that repeat a corrected mistake. No model, no
//! network, no API key.

pub mod areamap;
pub mod background;
pub mod bench;
pub mod checks;
pub mod cli;
pub mod cli_help;
pub mod compiler;
pub mod crew;
pub mod digest;
pub mod error;
pub mod graph;
pub mod hooks;
pub mod immune;
pub mod install;
pub mod lean;
pub mod librarian;
pub mod library;
pub mod mcp;
pub mod memory;
pub mod pyjson;
pub mod pypath;
pub mod pytext;
pub mod record;
pub mod scale;
pub mod setup;
pub mod state;
pub mod timeutil;
pub mod transcript;

/// The package version (`torsyn --version`, the MCP server's serverInfo).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
