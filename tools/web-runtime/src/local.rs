use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use cef::{rc::Rc, *};
use golden_video::web::Profile;
use percent_encoding::percent_decode_str;
use url::Url;

/// Revoke requests from a retiring browser before a different source uses the same profile.
pub struct Mount {
    assets: Arc<Assets>,
    url: Url,
}

struct Assets {
    project: PathBuf,
    relative_directory: PathBuf,
    host: String,
    active: AtomicBool,
}

impl Mount {
    pub fn register(context: &RequestContext, profile: Profile, project: &Path, entry: &str) -> Result<Self, String> {
        let (assets, url) = Assets::new(profile, project, entry)?;
        let assets = Arc::new(assets);
        let mut factory = LocalFactory::new(assets.clone());
        if context.register_scheme_handler_factory(
            Some(&CefString::from("https")),
            Some(&CefString::from(assets.host.as_str())),
            Some(&mut factory),
        ) != 1
        {
            return Err("Could not register the local page origin".into());
        }
        Ok(Self { assets, url })
    }

    pub fn url(&self) -> &str {
        self.url.as_str()
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        self.assets.active.store(false, Ordering::Release);
    }
}

impl Assets {
    fn new(profile: Profile, project: &Path, entry: &str) -> Result<(Self, Url), String> {
        if !project.is_absolute() || !entry.split('/').all(valid_component) {
            return Err("Local HTML requires a valid project-relative entry".into());
        }
        let (directory, file) = entry.rsplit_once('/').unwrap_or(("", entry));
        if !Path::new(file)
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("html") || value.eq_ignore_ascii_case("htm"))
        {
            return Err("Local HTML requires an .html or .htm entry".into());
        }

        // The reserved DNS suffix contains no service to contact. Only this request context
        // intercepts the HTTPS origin, so Chromium uses normal origin and secure-context rules.
        let host = format!("p{}.c{}.invalid", profile.document.simple(), profile.channel.simple());
        let mut url = Url::parse(&format!("https://{host}/")).expect("valid local origin");
        url.path_segments_mut().unwrap().clear().push(file);
        Ok((
            Self {
                project: project.to_path_buf(),
                relative_directory: directory.into(),
                host,
                active: AtomicBool::new(true),
            },
            url,
        ))
    }

    fn relative_path(&self, request: &str) -> Option<PathBuf> {
        let url = Url::parse(request).ok()?;
        if url.scheme() != "https"
            || url.host_str()? != self.host
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let mut relative = PathBuf::new();
        for segment in url.path_segments()? {
            let decoded = percent_decode_str(segment).decode_utf8().ok()?;
            if !valid_component(&decoded) {
                return None;
            }
            relative.push(decoded.as_ref());
        }
        Some(relative)
    }

    fn resource(&self, request: &str, method: &str) -> Reply {
        if !self.active.load(Ordering::Acquire) {
            return Reply::status(404, "Not Found");
        }
        if !matches!(method, "GET" | "HEAD") {
            return Reply::status(405, "Method Not Allowed");
        }
        let Some((file, extension, length)) = self.relative_path(request).and_then(|path| self.open(&path)) else {
            return Reply::status(404, "Not Found");
        };
        Reply {
            status: 200,
            status_text: "OK",
            extension,
            length,
            body: (method == "GET").then(|| Body {
                file: BufReader::new(file),
                remaining: length,
            }),
        }
    }

    fn open(&self, relative: &Path) -> Option<(File, String, u64)> {
        let project = self.project.canonicalize().ok()?;
        let directory = project.join(&self.relative_directory).canonicalize().ok()?;
        if !directory.starts_with(&project) || !directory.is_dir() {
            return None;
        }
        let canonical = directory.join(relative).canonicalize().ok()?;
        if !canonical.starts_with(&directory) || !fs::metadata(&canonical).ok()?.is_file() {
            return None;
        }
        let file = File::open(canonical).ok()?;
        let length = file.metadata().ok()?.len();
        let extension = relative
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        Some((file, extension.to_ascii_lowercase(), length))
    }
}

fn valid_component(value: &str) -> bool {
    if value.is_empty()
        || matches!(value, "." | "..")
        || value.contains(['/', '\\', ':'])
        || value.chars().any(char::is_control)
    {
        return false;
    }
    if cfg!(windows) {
        let stem = value
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        if value.ends_with(['.', ' '])
            || value.contains(['<', '>', '"', '|', '?', '*'])
            || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
            || stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|suffix| {
                    matches!(
                        suffix,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
        {
            return false;
        }
    }
    true
}

struct Reply {
    status: i32,
    status_text: &'static str,
    extension: String,
    length: u64,
    body: Option<Body>,
}

struct Body {
    file: BufReader<File>,
    remaining: u64,
}

impl Reply {
    fn status(status: i32, status_text: &'static str) -> Self {
        Self {
            status,
            status_text,
            extension: String::new(),
            length: 0,
            body: None,
        }
    }
}

wrap_scheme_handler_factory! {
    struct LocalFactory {
        assets: Arc<Assets>,
    }

    impl SchemeHandlerFactory {
        fn create(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _scheme: Option<&CefString>,
            _request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            // File opening runs in Open, which CEF dispatches outside its IO thread.
            Some(LocalResource::new(self.assets.clone(), Arc::new(Mutex::new(None))))
        }
    }
}

wrap_resource_handler! {
    struct LocalResource {
        assets: Arc<Assets>,
        reply: Arc<Mutex<Option<Reply>>>,
    }

    impl ResourceHandler {
        fn open(&self, request: Option<&mut Request>, handle: Option<&mut i32>, _callback: Option<&mut Callback>) -> i32 {
            let Some(handle) = handle else { return 0 };
            *handle = 1;
            let Some(request) = request else { return 0 };
            let url = CefString::from(&request.url()).to_string();
            let method = CefString::from(&request.method()).to_string();
            *self.reply.lock().unwrap() = Some(self.assets.resource(&url, &method));
            1
        }

        fn response_headers(
            &self,
            response: Option<&mut Response>,
            response_length: Option<&mut i64>,
            _redirect: Option<&mut CefString>,
        ) {
            let (Some(response), Some(response_length)) = (response, response_length) else { return };
            let reply = self.reply.lock().unwrap();
            let Some(reply) = reply.as_ref() else { return };
            response.set_status(reply.status);
            response.set_status_text(Some(&CefString::from(reply.status_text)));
            let mime = match reply.extension.as_str() {
                "js" | "mjs" => "text/javascript".to_string(),
                "wasm" => "application/wasm".to_string(),
                extension => CefString::from(&get_mime_type(Some(&CefString::from(extension)))).to_string(),
            };
            let mime = if mime.is_empty() { "application/octet-stream" } else { &mime };
            response.set_mime_type(Some(&CefString::from(mime)));
            for (name, value) in [
                ("Cache-Control", "no-store"),
                ("X-Content-Type-Options", "nosniff"),
                ("Cross-Origin-Resource-Policy", "same-origin"),
            ] {
                response.set_header_by_name(Some(&CefString::from(name)), Some(&CefString::from(value)), 1);
            }
            if reply.status == 405 {
                response.set_header_by_name(Some(&CefString::from("Allow")), Some(&CefString::from("GET, HEAD")), 1);
            }
            *response_length = if reply.body.is_some() { i64::try_from(reply.length).unwrap_or(-1) } else { 0 };
            if reply.body.is_none() && reply.length > 0 {
                response.set_header_by_name(
                    Some(&CefString::from("Content-Length")),
                    Some(&CefString::from(reply.length.to_string().as_str())),
                    1,
                );
            }
        }

        fn read(
            &self,
            output: *mut u8,
            capacity: i32,
            bytes_read: Option<&mut i32>,
            _callback: Option<&mut ResourceReadCallback>,
        ) -> i32 {
            let Some(bytes_read) = bytes_read else { return 0 };
            *bytes_read = 0;
            if output.is_null() || capacity <= 0 || !self.assets.active.load(Ordering::Acquire) {
                return 0;
            }
            let mut reply = self.reply.lock().unwrap();
            let Some(body) = reply.as_mut().and_then(|reply| reply.body.as_mut()) else { return 0 };
            let Ok(bytes) = body.file.fill_buf() else {
                *bytes_read = -2;
                return 0;
            };
            let count = bytes.len().min(capacity as usize).min(body.remaining.min(usize::MAX as u64) as usize);
            if count == 0 {
                return 0;
            }
            // CEF provides a writable buffer with the specified capacity for this callback.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, count) };
            body.file.consume(count);
            body.remaining -= count as u64;
            *bytes_read = count as i32;
            1
        }

        fn skip(
            &self,
            requested: i64,
            skipped: Option<&mut i64>,
            _callback: Option<&mut ResourceSkipCallback>,
        ) -> i32 {
            let Some(skipped) = skipped else { return 0 };
            *skipped = -2;
            let mut reply = self.reply.lock().unwrap();
            let Some(body) = reply.as_mut().and_then(|reply| reply.body.as_mut()) else { return 0 };
            let offset = requested.max(0).min(body.remaining.min(i64::MAX as u64) as i64);
            if offset == 0 || body.file.seek(SeekFrom::Current(offset)).is_err() {
                return 0;
            }
            body.remaining -= offset as u64;
            *skipped = offset;
            1
        }

        fn cancel(&self) {
            self.reply.lock().unwrap().take();
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/local.rs"]
mod tests;
