//! The Windows calls Fortress needs that have no safe binding: session and power notifications,
//! the time since the last input, process hardening, memory kept out of the page file, DPAPI and
//! Windows Hello. Every `unsafe` block of the workspace lives here, behind a safe API.
#![deny(unsafe_op_in_unsafe_fn)]

pub mod clipboard;
pub mod dpapi;
pub mod hello;
pub mod input;
pub mod keyed_hash;
pub mod memory;
pub mod nearby;
pub mod process;
pub mod session;
