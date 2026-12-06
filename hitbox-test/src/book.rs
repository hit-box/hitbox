//! The Rust examples of the book in `docs/`, as documentation tests.
//!
//! A page that this file includes becomes the documentation of an item, and
//! `cargo test-book` compiles the `rust` code blocks of that page. A test in
//! `tests/integration/book.rs` makes sure that no page with a `rust` block is
//! missing here.

#[doc = include_str!("../../docs/src/configuration/quick-start.md")]
pub mod quick_start {}
