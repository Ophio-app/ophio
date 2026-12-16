// SPDX-License-Identifier: Apache-2.0
//! A client for the Agent Client Protocol (ACP): JSON-RPC 2.0 over an
//! agent's standard input and output, one message per line. Google's
//! Antigravity CLI (`agy acp`) is the first agent driven through it.
pub mod antigravity;
mod io;
