//! Shared lightweight desktop UI primitives, embedded PDF viewer with
//! in-document `Ctrl+F` search, native PDF/document text extraction & folder
//! search, and automatic inactivity workspace locking.
//!
//! Deliberately depends on neither `office-core` nor `gideon` so that
//! `gideon-office`, `gideon-intake`, and `gideon-desktop` can all share one
//! consistent pure-CPU PDF viewer, search engine, lock guard, and visual theme.

#![allow(
    clippy::unreadable_literal,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]

pub mod lock;
pub mod pdf_folder_search;
pub mod pdf_search;
pub mod pdf_viewer;
pub mod theme;
