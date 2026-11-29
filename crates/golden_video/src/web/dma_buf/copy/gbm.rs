use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::FileTypeExt;
use std::ptr::NonNull;
use std::rc::Rc;

use libloading::Library;

use super::super::{Image, PlaneLayout};
use crate::{PixelFormat, TextureDescriptor};

type GbmPointer = *mut c_void;

const RENDERING: u32 = 1 << 2;
const LINEAR: u32 = 1 << 4;

pub(super) fn fourcc(format: PixelFormat) -> u32 {
    match format {
        PixelFormat::Bgra8Unorm => u32::from_le_bytes(*b"AR24"),
        PixelFormat::Rgba8Unorm => u32::from_le_bytes(*b"AB24"),
        _ => unreachable!("only browser RGBA/BGRA formats are admitted"),
    }
}

struct Api {
    create_device: unsafe extern "C" fn(RawFd) -> GbmPointer,
    destroy_device: unsafe extern "C" fn(GbmPointer),
    create_buffer: unsafe extern "C" fn(GbmPointer, u32, u32, u32, u32) -> GbmPointer,
    destroy_buffer: unsafe extern "C" fn(GbmPointer),
    plane_count: unsafe extern "C" fn(GbmPointer) -> i32,
    export_plane: unsafe extern "C" fn(GbmPointer, i32) -> RawFd,
    stride: unsafe extern "C" fn(GbmPointer, i32) -> u32,
    offset: unsafe extern "C" fn(GbmPointer, i32) -> u32,
    modifier: unsafe extern "C" fn(GbmPointer) -> u64,
    _library: Library,
}

impl Api {
    fn load() -> Result<Self, String> {
        // SAFETY: these are the named functions and signatures from libgbm's public C ABI.
        unsafe {
            let library = Library::new("libgbm.so.1").map_err(|error| format!("Load libgbm: {error}"))?;
            macro_rules! load {
                ($name:literal) => {
                    *library
                        .get(concat!($name, "\0").as_bytes())
                        .map_err(|error| format!("Load {}: {error}", $name))?
                };
            }
            Ok(Self {
                create_device: load!("gbm_create_device"),
                destroy_device: load!("gbm_device_destroy"),
                create_buffer: load!("gbm_bo_create"),
                destroy_buffer: load!("gbm_bo_destroy"),
                plane_count: load!("gbm_bo_get_plane_count"),
                export_plane: load!("gbm_bo_get_fd_for_plane"),
                stride: load!("gbm_bo_get_stride_for_plane"),
                offset: load!("gbm_bo_get_offset"),
                modifier: load!("gbm_bo_get_modifier"),
                _library: library,
            })
        }
    }
}

pub(super) struct Device {
    api: Api,
    raw: NonNull<c_void>,
    _file: File,
}

impl Device {
    pub fn open(render_node: u16) -> Result<Rc<Self>, String> {
        if render_node < 128 {
            return Err("Browser DMA-BUF copying requires a DRM render node".into());
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!("/dev/dri/renderD{render_node}"))
            .map_err(|error| format!("Open DRM render node {render_node}: {error}"))?;
        if !file
            .metadata()
            .map_err(|error| error.to_string())?
            .file_type()
            .is_char_device()
        {
            return Err("Browser DMA-BUF render node is not a character device".into());
        }
        let api = Api::load()?;
        // SAFETY: the open render node is retained until after the GBM device is destroyed.
        let raw = NonNull::new(unsafe { (api.create_device)(file.as_raw_fd()) }).ok_or("Create GBM device")?;
        Ok(Rc::new(Self { api, raw, _file: file }))
    }

    pub fn raw(&self) -> GbmPointer {
        self.raw.as_ptr()
    }

    pub fn allocate(self: &Rc<Self>, descriptor: TextureDescriptor) -> Result<Buffer, String> {
        let create = |usage| {
            // SAFETY: the device is live and the size and format are admitted by CopyDevice.
            NonNull::new(unsafe {
                (self.api.create_buffer)(
                    self.raw(),
                    descriptor.extent.width(),
                    descriptor.extent.height(),
                    fourcc(descriptor.format),
                    usage,
                )
            })
        };
        let (raw, linear) = create(RENDERING | LINEAR)
            .map(|raw| (raw, true))
            .or_else(|| create(RENDERING).map(|raw| (raw, false)))
            .ok_or("Allocate browser DMA-BUF copy texture")?;
        Ok(Buffer {
            device: self.clone(),
            raw,
            linear,
        })
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: the owning Rc prevents the device from outliving any buffer referring to it.
        unsafe { (self.api.destroy_device)(self.raw()) };
    }
}

pub(super) struct Buffer {
    device: Rc<Device>,
    raw: NonNull<c_void>,
    linear: bool,
}

impl Buffer {
    pub fn export(&self, descriptor: TextureDescriptor) -> Result<Image, String> {
        let raw = self.raw.as_ptr();
        let api = &self.device.api;
        // SAFETY: this exclusively managed GBM buffer remains live throughout the export.
        unsafe {
            if (api.plane_count)(raw) != 1 {
                return Err("The DRM driver did not allocate a single-plane export texture".into());
            }
            let modifier = match (api.modifier)(raw) {
                super::DRM_MOD_INVALID | u64::MAX if self.linear => 0,
                super::DRM_MOD_INVALID | u64::MAX => {
                    return Err("The DRM driver did not report the export texture layout".into());
                }
                modifier => modifier,
            };
            let fd = (api.export_plane)(raw, 0);
            if fd < 0 {
                return Err("Export browser copy texture as DMA-BUF".into());
            }
            // gbm_bo_get_fd_for_plane returns a new descriptor owned by the caller.
            Image::new(
                descriptor,
                modifier,
                vec![PlaneLayout {
                    pitch: (api.stride)(raw, 0),
                    offset: u64::from((api.offset)(raw, 0)),
                }],
                vec![OwnedFd::from_raw_fd(fd)],
            )
            .map_err(|error| error.to_string())
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: this owner is the only one that destroys the native buffer.
        unsafe { (self.device.api.destroy_buffer)(self.raw.as_ptr()) };
    }
}
