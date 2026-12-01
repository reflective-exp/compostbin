#![cfg_attr(feature = "strict", deny(warnings))]
//! Run with `cargo nextest run --profile integration`; its setup script builds
//! the base image the tests boot.

mod lock;
mod output;
mod poll;
mod ports;
mod project;
mod signing;
mod store;
mod terminal;

pub use crate::lock::{Lock, exclusive};
pub use crate::output::{code, stderr, stdout};
pub use crate::poll::poll_until;
pub use crate::ports::unused_port;
pub use crate::project::{Project, Running};
pub use crate::signing::signed_binary;
pub use crate::store::prepare;
pub use crate::terminal::Terminal;
