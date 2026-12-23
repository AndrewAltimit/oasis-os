//! Layout engine: box tree construction and geometry calculation.
//!
//! Implements CSS 2.1 visual formatting model with block formatting
//! contexts, inline formatting contexts, line breaking, and text
//! measurement. Operates at the PSP-native virtual resolution of
//! 480x272.

pub mod block;
pub mod box_model;
pub mod container_query;
pub mod flex;
pub mod float;
pub mod grid;
pub mod inline;
pub(crate) mod intrinsic;
pub mod multicol;
pub mod positioning;
pub(crate) mod sticky;
pub mod table;
pub mod text;
pub mod text_cache;
