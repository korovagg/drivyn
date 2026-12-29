//! Core logic of Drivyn, independent of Tauri so it can be unit-tested without elevation.
//!
//! Modules:
//! - [`wua`] — Windows Update Agent driver search/install;
//! - [`catalog`] — Microsoft Update Catalog driver lookup and install;
//! - [`winget`] — `winget` runner and table parser;
//! - [`hardware`] — WMI device inventory;
//! - [`vendors`] — NVIDIA, AMD and Intel adapters;
//! - [`install`], [`safety`], [`reboot`] — download/verify/run installers, backups, restart detection;
//! - [`model`], [`errors`], [`state`], [`paths`], [`log`], [`http`], [`version`], [`decode`] — shared plumbing.

pub mod auto_update;
pub mod autostart;
pub mod backups;
pub mod catalog;
pub mod clipboard;
pub mod decode;
pub mod devices;
pub mod errors;
pub mod hardware;
pub mod helper;
pub mod history;
pub mod http;
pub mod install;
pub mod job;
pub mod log;
pub mod model;
pub mod notifications;
pub mod paths;
pub mod reboot;
pub mod safety;
pub mod settings;
pub mod state;
pub mod vendors;
pub mod version;
pub mod winget;
pub mod wua;
