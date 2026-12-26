//! The emulator runtime. Modules call each other directly; only SDK and PRX
//! entry points cross a C ABI boundary.
mod amm;
#[cfg(feature = "mem_report")]
mod blackbox;
mod command_buffer;
mod equeue;
pub(crate) mod exports;
mod fd_cache;
pub(crate) mod heap;
mod hook;
mod index;
mod index_file;
pub(crate) mod index_memory;
mod index_view;
mod libc_exports;
pub(crate) mod pack;
#[cfg(feature = "mem_report")]
mod probe;
mod reactor;
mod runtime_memory;
mod rw;
mod save;
mod services;
pub(crate) mod stats;
pub mod sync;
pub mod sys;
mod thread_stack;
pub(crate) mod thread_hooks;
pub(crate) mod tune;

// Pure telemetry is shared by the console and host tests.
#[path = "banana_network/telemetry.rs"]
pub(crate) mod telemetry;

// Shared pure filesystem-space decoder, also host-tested.
#[cfg(any(test, target_os = "freebsd"))]
#[path = "banana_network/ssd_space.rs"]
pub(crate) mod ssd_space;

#[cfg(all(not(test), target_os = "freebsd"))]
pub(crate) mod banana_network;
// banana_network needs libkernel; its pure parts are also tested on the host.
#[cfg(any(test, target_os = "freebsd"))]
#[path = "banana_network/ssd_copy.rs"]
pub(crate) mod ssd_copy;

#[cfg(test)]
#[path = "banana_network/usb_gate.rs"]
mod usb_gate;

#[cfg(test)]
#[path = "banana_network/ssd_map.rs"]
mod ssd_map;

#[cfg(test)]
#[path = "banana_network/free_adaptive.rs"]
mod free_adaptive;
#[cfg(test)]
#[path = "banana_network/dual_config.rs"]
mod dual_config;
#[cfg(test)]
#[path = "banana_network/vectored.rs"]
mod vectored;
