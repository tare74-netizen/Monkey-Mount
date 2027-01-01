#![recursion_limit = "512"]

pub mod protocol;
pub mod control_wire;
pub mod control_sync;
pub mod mode_policy;

pub mod config;

pub mod platform;

pub mod catalogue;

pub mod cache;

pub mod reader;

pub mod shared_reads;

pub mod prefetch;

pub mod prefetch_worker;

pub mod connections;

pub mod legacy_connections;

pub mod dispatch;

pub mod data_dispatch;

pub mod server_stats;

pub mod stats_dispatch;

pub mod mirror_advice;

pub mod mirror_history;

pub mod mirror_plan;

pub mod mirror_dispatch;

pub mod mirror_plan_dispatch;

pub mod package_metadata;

pub mod package_catalogue;

pub mod package_transfer;

pub mod package_dispatch;

pub mod server_dispatch;

pub mod read_context;

pub mod tcp_handler;

pub mod tcp_server;

pub mod memory_guard;

pub mod client_registry;

pub mod control_dispatch;

pub mod control_server;

pub mod telemetry_queue;

pub mod telemetry_worker;

pub mod control_handler;
pub mod control_stream;

pub mod control_runtime;

pub mod telemetry_decode;

pub mod learning_session;

pub mod learning_blocks;
pub mod persistent_learning;

pub mod learning_timing;

pub mod ssd_settings;
pub mod ssd_planner;
pub mod ssd_plan_service;

pub mod live_telemetry;

pub mod management_state;

pub mod management_http;

pub const RELEASE_VERSION: &str = "v4.4-dev-rc49free";

pub mod management_settings;

pub mod management_library;

pub mod desktop_model;
