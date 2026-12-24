//! Portable contracts for Golden Extensions.

mod ai;
mod archive;
mod authored;
mod canonical;
mod canonical_json;
mod compatibility;
mod descriptor;
mod diagnostic;
mod identity;
mod installation;
mod management;
pub mod native_helper;
mod observation;
mod package;
mod packed;
mod payload;
mod presentation;
mod resolution;
mod schema;
mod sdk;
mod service;
mod source;
mod store;
mod view;

pub use ai::*;
pub use archive::{ArchiveLimits, PackagePath};
pub use authored::*;
pub use canonical::{ContentDigest, canonical_bytes};
pub use compatibility::*;
pub use descriptor::*;
pub use diagnostic::*;
pub use identity::*;
pub use installation::*;
pub use management::*;
pub use observation::{
    ProjectFieldChange, ProjectObservationPage, ProjectObservationSnapshot, ProjectObservationSource,
    ProjectObservationTime,
};
pub use package::*;
pub use packed::{MAX_PACKED_BYTES, PackedScalar};
pub use presentation::*;
pub use resolution::*;
pub use schema::*;
pub use sdk::{PublisherDescription, SdkExport};
pub use service::*;
pub use source::*;
pub use store::{ApprovedInstallation, InstallationSnapshot, PackageProfile, PackagePublication, PackageStore};
pub use view::*;
