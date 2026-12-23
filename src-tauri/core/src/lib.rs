//! File sharing over the local network, independent of any UI.
//!
//! The user-facing app name is passed in through [`SessionConfig`], never hard-coded here.

pub mod adapters;
pub mod filename;
pub mod inbox;
pub mod library;
pub mod range;
pub mod server;
pub mod settings;
pub mod token;
pub mod transfers;

pub use inbox::{CheckedFolder, Inbox};
pub use library::{Library, SharedFile};
pub use server::{Session, SessionConfig, StartError};
pub use settings::{Settings, SettingsStore};
pub use transfers::{Direction, Progress, TransferState, TransferView};
