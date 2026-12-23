//! The interface, written directly against AppKit.

pub mod actions;
pub mod app;
pub mod canvas;
pub mod control;
pub mod delegate;
pub mod dialogs;
pub mod layout;
pub mod menu_bar;
pub mod pages;
pub mod parts;
#[cfg(debug_assertions)]
mod snapshots;
pub mod state;
pub mod status;
pub mod table;
pub mod theme;
pub mod window;
