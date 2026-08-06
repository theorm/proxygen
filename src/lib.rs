/// Short Git revision embedded when the binary is compiled.
pub const GIT_HASH: &str = env!("GIT_HASH");

pub mod api_admin;
pub mod api_public;
pub mod cache;
pub mod client;
pub mod config;
pub mod transform;
