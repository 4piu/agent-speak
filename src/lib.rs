//! Core library for Agent Speak.

pub mod accounts;
pub mod activity;
pub mod cli;
pub mod cli_edit;
pub mod config;
pub mod control;
pub mod devices;
pub mod engines;
mod history;
pub mod http;
#[cfg(target_os = "macos")]
pub mod macos_runtime;
pub mod mcp;
pub mod net;
pub mod playback;
mod private_file;
pub mod provider;
pub mod store;
#[cfg(test)]
mod test_support;
pub mod web;
