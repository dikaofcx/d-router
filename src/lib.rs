//! Reusable native D-router logic.
//!
//! The HTTP binary exposes selected operations through authenticated routes; this
//! library also makes the provider-neutral validators and state primitives usable
//! without running the gateway.

pub mod json_schema;
pub mod native_catalog;
pub mod native_mcp;
pub mod native_media;
pub mod native_optimizer;
pub mod native_prompt;
pub mod native_search;
pub mod native_token_count;
pub mod native_usage;
