//! Portable contracts for Golden Extensions.

mod authored;
mod canonical;
mod descriptor;
mod diagnostic;
mod identity;
mod payload;
mod schema;

pub use authored::*;
pub use canonical::{ContentDigest, canonical_bytes};
pub use descriptor::*;
pub use diagnostic::*;
pub use identity::*;
pub use schema::*;
