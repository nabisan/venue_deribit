//! Deribit JSON-RPC v2 adapter for venue.

#![forbid(unsafe_code)]

mod adapter;
mod auth;
mod channel;
mod conn;
mod credentials;
mod instrument;
mod rpc;
#[cfg(feature = "suite")]
mod sim;
mod wire;

pub use adapter::{CAPS, Deribit, Settings};
pub use auth::Secret;
pub use conn::{Ws, connect};
pub use credentials::{Account, Credentials};
pub use instrument::Ticks;
#[cfg(feature = "suite")]
pub use sim::DeribitSim;
