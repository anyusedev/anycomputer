//! The MCP layer: offers a [`Computer`](anycomputer_protocol::Computer) to
//! agents as MCP tools. It only translates between the two; what an action
//! does, and whether it is allowed, is up to the computer.
//!
//! * [`ComputerUseServer`]: the tools, for any transport.
//! * [`http`]: Streamable HTTP transport with bearer-token auth.

pub mod http;
mod server;

pub use server::ComputerUseServer;
