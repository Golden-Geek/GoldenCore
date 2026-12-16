//! App-neutral video execution contracts.
//!
//! Plans describe logical textures and generic operations, without native interfaces, engine
//! nodes or product policy. Preparation validates and compiles them before a renderer admits
//! actual resources. Project/channel authoring and endpoint selection remain in the application.

#![warn(missing_docs)]

#[cfg(feature = "browser-preview")]
pub mod browser;
mod color;
#[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
pub mod compute;
#[cfg(any(feature = "extensions", all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
#[path = "compute/declaration.rs"]
mod compute_declaration;
#[cfg(feature = "ffmpeg")]
pub mod decode;
#[cfg(feature = "extensions")]
pub mod extension;
mod identity;
pub mod image;
#[cfg(all(windows, target_arch = "x86_64", feature = "ndi"))]
pub mod ndi;
mod ndi_name;
pub mod plan;
pub mod preview;
#[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
pub mod procedure;
pub mod qualification;
pub mod readback;
mod resource;
pub mod runtime;
pub mod scheduling;

#[cfg(all(windows, feature = "d3d11"))]
pub mod native;
pub mod shader;
pub mod web;
#[cfg(feature = "wgpu-backend")]
pub mod wgpu_backend;

pub use color::{ColorError, LinearColor, Opacity};
pub use identity::{OutputId, PassId, TextureId};
pub use ndi_name::{normalize_ndi_sender_name, valid_ndi_sender_name};
pub use resource::{AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor, TextureError};
