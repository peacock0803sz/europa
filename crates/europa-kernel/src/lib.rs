//! Kernel adapter for Europa.
//!
//! The crate exposes the [`KernelClient`] window, the local kernel behind
//! it, and [`kill_all_kernels`] for emergency cleanup. Callers drive kernels
//! through the trait and read [`europa_core::KernelEvent`] values from the
//! `std::sync::mpsc` channel, so the UI can swap the real kernel for a scripted one
//! without changing its code.
//!
//! [`discover_python`] finds the interpreter to pass as
//! [`europa_core::KernelLaunch::python`]; [`LocalKernel`] does not search by
//! itself.
#![deny(missing_docs)]

mod client;
mod connection;
mod convert;
mod discover;
mod handshake;
mod heartbeat;
mod local;
mod process;
mod registry;
#[cfg(test)]
mod testing;
mod wire;

pub use client::KernelClient;
pub use discover::discover_python;
pub use local::LocalKernel;
pub use registry::kill_all_kernels;
