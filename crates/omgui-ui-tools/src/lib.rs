//! The tools feature: built-in tools, MCP servers, remote hosts, plugins and agent interop (delegation).
//! Upcalls to features above it go through [`hooks::Hooks`].


pub mod hooks;
pub mod tools;
