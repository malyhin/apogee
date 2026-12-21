//! The manager's side of Satellite: its identity, the devices it has paired with, finding devices on the network,
//! and sessions with them. Used by the desktop app now and by the web version later.

pub mod discovery;
pub mod session;
pub mod store;

pub use satellite_proto as proto;
pub use session::{Incoming, Session};
pub use store::{KnownDevice, Store, DESCRIPTION_MAX};
