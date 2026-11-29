//! Copy the browser's borrowed DMA-BUF into a Golden-owned GBM buffer using EGL and GLES.

use std::ffi::c_void;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::ptr;
use std::rc::Rc;

use glow::HasContext;
use khronos_egl as egl;

use super::{Image, PlaneLayout};
use crate::{Extent2D, PixelFormat, TextureDescriptor};

mod gbm;

const PLATFORM_GBM: egl::Enum = 0x31d7;
const LINUX_DMA_BUF: egl::Enum = 0x3270;
const LINUX_DRM_FOURCC: egl::Attrib = 0x3271;
const DRM_MOD_INVALID: u64 = (1 << 56) - 1;
const FD: [egl::Attrib; 4] = [0x3272, 0x3275, 0x3278, 0x3440];
const OFFSET: [egl::Attrib; 4] = [0x3273, 0x3276, 0x3279, 0x3441];
const PITCH: [egl::Attrib; 4] = [0x3274, 0x3277, 0x327a, 0x3442];
const MODIFIER_LO: [egl::Attrib; 4] = [0x3443, 0x3445, 0x3447, 0x3449];
const MODIFIER_HI: [egl::Attrib; 4] = [0x3444, 0x3446, 0x3448, 0x344a];

type Egl = egl::DynamicInstance<egl::EGL1_5>;
type BindEglImage = unsafe extern "system" fn(u32, *const c_void);

/// Borrowed native pixmap supplied by the browser for one paint callback.
pub struct BorrowedImage<'a> {
    /// Coded extent, including any padding outside the visible region.
    pub extent: Extent2D,
    /// Image byte order.
    pub format: PixelFormat,
    /// GPU-specific tiling/compression modifier from the browser.
    pub modifier: u64,
    /// Plane metadata and descriptors valid through the copy.
    pub planes: &'a [(PlaneLayout, BorrowedFd<'a>)],
}

/// One Linux GPU command context, exclusively used on the CEF callback thread.
pub struct CopyDevice {
    context: Context,
    gl: glow::Context,
    bind_image: BindEglImage,
    modifiers: bool,
}

/// An independently owned and exportable GPU copy destination.
pub struct Target {
    attachment: Attachment,
    image: Image,
    _buffer: gbm::Buffer,
}

impl Target {
    /// The shareable completed GPU image.
    pub fn image(&self) -> &Image {
        &self.image
    }
}

struct Context {
    egl: Egl,
    display: egl::Display,
    context: Option<egl::Context>,
    gbm: Rc<gbm::Device>,
}

impl Context {
    fn enter(&self) -> Result<Option<Current<'_>>, String> {
        let api = self.egl.query_api();
        let display = self.egl.get_current_display();
        let context = self.egl.get_current_context();
        if api == egl::OPENGL_ES_API && display == Some(self.display) && context == self.context {
            return Ok(None);
        }
        let previous = Current {
            owner: self,
            api,
            display,
            context,
            draw: self.egl.get_current_surface(egl::DRAW),
            read: self.egl.get_current_surface(egl::READ),
        };
        self.egl
            .bind_api(egl::OPENGL_ES_API)
            .map_err(|error| format!("Select GLES API: {error}"))?;
        self.egl
            .make_current(self.display, None, None, self.context)
            .map_err(|error| format!("Activate browser GPU copy context: {error}"))?;
        Ok(Some(previous))
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        if let Some(context) = self.context.take() {
            let _ = self.egl.destroy_context(self.display, context);
        }
        let _ = self.egl.terminate(self.display);
    }
}

struct Current<'a> {
    owner: &'a Context,
    api: egl::Enum,
    display: Option<egl::Display>,
    context: Option<egl::Context>,
    draw: Option<egl::Surface>,
    read: Option<egl::Surface>,
}

impl Drop for Current<'_> {
    fn drop(&mut self) {
        if self.api != egl::OPENGL_ES_API {
            let _ = self.owner.egl.make_current(self.owner.display, None, None, None);
        }
        let _ = self.owner.egl.bind_api(self.api);
        let _ = self.owner.egl.make_current(
            self.display.unwrap_or(self.owner.display),
            self.draw,
            self.read,
            self.context,
        );
    }
}

impl CopyDevice {
    /// Open a GPU context associated with the renderer's DRM render node.
    pub fn open(render_node: u16) -> Result<Rc<Self>, String> {
        let gbm = gbm::Device::open(render_node)?;
        // SAFETY: the process loads the platform EGL library using its public 1.5 ABI, and
        // the GBM pointer remains valid through termination of this display.
        let (egl, display) = unsafe {
            let egl = Egl::load_required().map_err(|error| format!("Load EGL 1.5: {error}"))?;
            let display = egl
                .get_platform_display(PLATFORM_GBM, gbm.raw(), &[egl::ATTRIB_NONE])
                .map_err(|error| format!("Open EGL GBM display: {error}"))?;
            (egl, display)
        };
        egl.initialize(display)
            .map_err(|error| format!("Initialize EGL GBM display: {error}"))?;
        let mut context = Context {
            egl,
            display,
            context: None,
            gbm,
        };
        let extensions = context
            .egl
            .query_string(Some(display), egl::EXTENSIONS)
            .map_err(|error| format!("Query EGL display extensions: {error}"))?
            .to_string_lossy();
        let supports = |extension| extensions.split_ascii_whitespace().any(|name| name == extension);
        if !supports("EGL_EXT_image_dma_buf_import") {
            return Err("The DRM adapter does not support EGL DMA-BUF imports".into());
        }
        let modifiers = supports("EGL_EXT_image_dma_buf_import_modifiers");
        let config = context
            .egl
            .choose_first_config(display, &[egl::RENDERABLE_TYPE, egl::OPENGL_ES3_BIT, egl::NONE])
            .map_err(|error| format!("Choose EGL browser copy format: {error}"))?
            .ok_or("No EGL GLES 3 copy configuration")?;
        let previous_api = context.egl.query_api();
        context
            .egl
            .bind_api(egl::OPENGL_ES_API)
            .map_err(|error| format!("Select GLES API: {error}"))?;
        let created = context
            .egl
            .create_context(display, config, None, &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE]);
        let _ = context.egl.bind_api(previous_api);
        context.context = Some(created.map_err(|error| format!("Create browser GPU copy context: {error}"))?);
        let (gl, bind_image) = {
            let _current = context.enter()?;
            let function = context
                .egl
                .get_proc_address("glEGLImageTargetTexture2DOES")
                .ok_or("Missing GLES EGL-image import")?;
            // SAFETY: GLES is current and this loader uses the platform ABI; the typed function
            // matches the GLES extension declaration.
            unsafe {
                let gl = glow::Context::from_loader_function(|name| {
                    context
                        .egl
                        .get_proc_address(name)
                        .map_or(ptr::null(), |function| function as *const c_void)
                });
                let bind_image = std::mem::transmute::<extern "system" fn(), BindEglImage>(function);
                (gl, bind_image)
            }
        };
        Ok(Rc::new(Self {
            context,
            gl,
            bind_image,
            modifiers,
        }))
    }

    /// Allocate a private destination. Its DMA-BUF can be exported once a copy completes.
    pub fn allocate(self: &Rc<Self>, descriptor: TextureDescriptor) -> Result<Target, String> {
        if !matches!(descriptor.format, PixelFormat::Bgra8Unorm | PixelFormat::Rgba8Unorm) {
            return Err("Unsupported browser GPU copy texture format".into());
        }
        let buffer = self.context.gbm.allocate(descriptor)?;
        let image = buffer.export(descriptor)?;
        let planes = image.planes().collect::<Vec<_>>();
        let attachment = self.attach(BorrowedImage {
            extent: descriptor.extent,
            format: descriptor.format,
            modifier: image.modifier(),
            planes: &planes,
        })?;
        Ok(Target {
            attachment,
            image,
            _buffer: buffer,
        })
    }

    /// Copy the viewport region and finish reading the borrowed source before returning.
    pub fn copy(self: &Rc<Self>, source: BorrowedImage<'_>, origin: [u32; 2], target: &Target) -> Result<(), String> {
        let descriptor = target.image.descriptor();
        let [x, y] = origin;
        let width = descriptor.extent.width();
        let height = descriptor.extent.height();
        if !Rc::ptr_eq(self, &target.attachment.device)
            || source.format != descriptor.format
            || u64::from(x) + u64::from(width) > u64::from(source.extent.width())
            || u64::from(y) + u64::from(height) > u64::from(source.extent.height())
        {
            return Err("Invalid browser DMA-BUF copy region".into());
        }
        let _current = self.context.enter()?;
        let source = self.attach(source)?;
        // SAFETY: both framebuffers belong to the current GLES context, the source is valid
        // for this callback, and no fd escapes until the GPU completes its copy.
        unsafe {
            self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, source.framebuffer);
            self.gl
                .bind_framebuffer(glow::DRAW_FRAMEBUFFER, target.attachment.framebuffer);
            self.gl.blit_framebuffer(
                x as i32,
                y as i32,
                (x + width) as i32,
                (y + height) as i32,
                0,
                0,
                width as i32,
                height as i32,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
            self.gl.finish();
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            let error = self.gl.get_error();
            if error != glow::NO_ERROR {
                return Err(format!("Browser GPU copy failed (GLES error {error:#x})"));
            }
        }
        Ok(())
    }

    fn attach(self: &Rc<Self>, source: BorrowedImage<'_>) -> Result<Attachment, String> {
        let attributes = attributes(&source, self.modifiers)?;
        let _current = self.context.enter()?;
        let egl = &self.context.egl;
        // SAFETY: the DMA-BUF EGL target requires EGL_NO_CONTEXT and a null client buffer.
        let image = unsafe {
            egl.create_image(
                self.context.display,
                egl::Context::from_ptr(ptr::null_mut()),
                LINUX_DMA_BUF,
                egl::ClientBuffer::from_ptr(ptr::null_mut()),
                &attributes,
            )
        }
        .map_err(|error| format!("Import browser DMA-BUF image: {error}"))?;
        let mut attachment = Attachment {
            device: self.clone(),
            image,
            texture: None,
            framebuffer: None,
        };
        // SAFETY: the EGLImage and all GLES objects use the current context and stay live through
        // the framebuffer operations. Partial allocations are retained in Attachment for cleanup.
        unsafe {
            let texture = self.gl.create_texture()?;
            attachment.texture = Some(texture);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            (self.bind_image)(glow::TEXTURE_2D, image.as_ptr());
            self.gl.bind_texture(glow::TEXTURE_2D, None);
            let framebuffer = self.gl.create_framebuffer()?;
            attachment.framebuffer = Some(framebuffer);
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            self.gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            let status = self.gl.check_framebuffer_status(glow::FRAMEBUFFER);
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            let error = self.gl.get_error();
            if status != glow::FRAMEBUFFER_COMPLETE || error != glow::NO_ERROR {
                return Err(format!(
                    "Browser DMA-BUF is not a renderable GLES texture ({status:#x}, {error:#x})"
                ));
            }
        }
        Ok(attachment)
    }
}

struct Attachment {
    device: Rc<CopyDevice>,
    image: egl::Image,
    texture: Option<glow::Texture>,
    framebuffer: Option<glow::Framebuffer>,
}

impl Drop for Attachment {
    fn drop(&mut self) {
        if let Ok(_current) = self.device.context.enter() {
            // SAFETY: the context is current and exclusively owns these GL objects.
            unsafe {
                if let Some(framebuffer) = self.framebuffer.take() {
                    self.device.gl.delete_framebuffer(framebuffer);
                }
                if let Some(texture) = self.texture.take() {
                    self.device.gl.delete_texture(texture);
                }
            }
        }
        let _ = self
            .device
            .context
            .egl
            .destroy_image(self.device.context.display, self.image);
    }
}

fn attributes(source: &BorrowedImage<'_>, modifiers: bool) -> Result<Vec<egl::Attrib>, String> {
    if !(1..=4).contains(&source.planes.len())
        || !matches!(source.format, PixelFormat::Bgra8Unorm | PixelFormat::Rgba8Unorm)
        || source.extent.width() > 16_384
        || source.extent.height() > 16_384
    {
        return Err("Invalid browser DMA-BUF source image".into());
    }
    let explicit = source.modifier != DRM_MOD_INVALID && source.modifier != u64::MAX;
    if explicit && !modifiers && source.modifier != 0 {
        return Err("The DRM adapter cannot import the browser's DMA-BUF modifier".into());
    }
    let mut values = vec![
        egl::WIDTH as egl::Attrib,
        source.extent.width() as egl::Attrib,
        egl::HEIGHT as egl::Attrib,
        source.extent.height() as egl::Attrib,
        LINUX_DRM_FOURCC,
        gbm::fourcc(source.format) as egl::Attrib,
    ];
    for (index, (plane, fd)) in source.planes.iter().enumerate() {
        let offset = i32::try_from(plane.offset).map_err(|_| "DMA-BUF plane offset exceeds EGL limits")?;
        let pitch = i32::try_from(plane.pitch)
            .ok()
            .filter(|&pitch| pitch > 0)
            .ok_or("DMA-BUF stride exceeds EGL limits")?;
        values.extend([
            FD[index],
            fd.as_raw_fd() as egl::Attrib,
            OFFSET[index],
            offset as egl::Attrib,
            PITCH[index],
            pitch as egl::Attrib,
        ]);
        if explicit && modifiers {
            values.extend([
                MODIFIER_LO[index],
                source.modifier as u32 as egl::Attrib,
                MODIFIER_HI[index],
                (source.modifier >> 32) as egl::Attrib,
            ]);
        }
    }
    values.push(egl::ATTRIB_NONE);
    Ok(values)
}

#[cfg(test)]
#[path = "../../../tests/web_dma_buf/layout.rs"]
mod tests;
