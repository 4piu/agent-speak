//! Core library for Agent Speak.

pub mod accounts;
pub mod activity;
pub mod cli;
pub mod config;
pub mod control;
pub mod devices;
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
pub mod web;
