use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc as LocalRc;
use std::time::{Duration, Instant};

use cef::{rc::Rc, *};
use golden_video::Extent2D;
use golden_video::web::{Command, Event, Input, OpenPage, PageSource};
use uuid::Uuid;

use crate::controls::{BrowserControls, declaration_message};
use crate::frames::{FrameBudget, Frames};
use crate::local::Mount;
use crate::pipe::Events;

const MAX_PAGES: usize = 32;
const MAX_DIMENSION: u32 = 16_384;
const MAX_PENDING_INPUTS: usize = 64;
const INPUT_PAINT_TIMEOUT: Duration = Duration::from_secs(3);
const INPUT_SETTLE: Duration = Duration::from_millis(75);

pub struct Pages<'a> {
    root: &'a Path,
    events: Events,
    pages: HashMap<Uuid, Page>,
    opening: HashMap<Uuid, Opening>,
    frame_budget: FrameBudget,
}

struct Opening {
    config: OpenPage,
    context: RequestContext,
    ready: LocalRc<Cell<bool>>,
    expires: Instant,
}

struct Page {
    browser: Browser,
    shared: LocalRc<PageState>,
    closing: bool,
    local: Option<Mount>,
    input: crate::input::State,
    pending_input: VecDeque<Interaction>,
    input_wake: Option<InputWake>,
    compositor_hidden: bool,
}

enum Interaction {
    Input(Input),
    Reload,
}

enum InputWake {
    WaitingForPaint { after: u64, deadline: Instant },
    Settling { deadline: Instant },
}

struct PageState {
    id: Uuid,
    events: Events,
    extent: Cell<Extent2D>,
    revision: Cell<u64>,
    visible: Cell<bool>,
    closed: Cell<bool>,
    paints: Cell<u64>,
    frames: RefCell<Frames>,
    paint_failure: RefCell<Option<String>>,
    controls: RefCell<BrowserControls>,
}

impl<'a> Pages<'a> {
    pub fn new(root: &'a Path, events: Events, frame_budget: FrameBudget) -> Self {
        Self {
            root,
            events,
            pages: HashMap::new(),
            opening: HashMap::new(),
            frame_budget,
        }
    }

    pub fn apply(&mut self, command: Command) {
        let (page, result) = match command {
            Command::Open { page, config } => (page, self.open(page, config)),
            Command::Navigate { page, url } => (page, self.with_page(page, |entry| entry.navigate(&url))),
            Command::Resize { page, extent, revision } => {
                (page, self.with_page(page, |entry| entry.resize(extent, revision)))
            }
            Command::Visibility { page, visible } => (page, self.with_page(page, |entry| entry.set_visible(visible))),
            Command::Input { page, input } => (
                page,
                self.with_page(page, |entry| entry.interaction(Interaction::Input(input))),
            ),
            Command::SetControl {
                page,
                document,
                id,
                value,
            } => {
                if let Some(entry) = self.pages.get(&page).filter(|entry| !entry.closing) {
                    entry
                        .shared
                        .controls
                        .borrow()
                        .set(&entry.browser, document, &id, &value);
                }
                return;
            }
            Command::SetTexture { page, document, bgra } => {
                if let Some(entry) = self.pages.get(&page).filter(|entry| !entry.closing) {
                    entry
                        .shared
                        .controls
                        .borrow()
                        .texture(&entry.browser, document, bgra.as_deref());
                }
                return;
            }
            Command::Reload { page } => (
                page,
                self.with_page(page, |entry| entry.interaction(Interaction::Reload)),
            ),
            Command::ReleaseFrame { page, sequence } => {
                // Acknowledgements can arrive after explicit close.
                if let Some(entry) = self.pages.get(&page) {
                    entry.shared.frames.borrow_mut().release(sequence);
                }
                return;
            }
            Command::Close { page } => {
                if self.opening.remove(&page).is_some() {
                    self.events.report(Event::Closed { page });
                }
                if let Some(entry) = self.pages.get_mut(&page) {
                    entry.close();
                }
                return;
            }
            Command::Shutdown => return,
        };
        if let Err(message) = result {
            self.events.error(Some(page), message);
        }
    }

    fn open(&mut self, id: Uuid, config: OpenPage) -> Result<(), String> {
        if self.pages.contains_key(&id) || self.opening.contains_key(&id) {
            return Err("Browser page identity is in use".into());
        }
        if self.pages.len() + self.opening.len() >= MAX_PAGES {
            return Err("Browser page capacity reached".into());
        }
        validate_extent(config.extent)?;
        if let PageSource::Url { url } = &config.source {
            validate_url(url)?;
        }
        let profile = format!(
            "{}_{}",
            config.profile.document.simple(),
            config.profile.channel.simple()
        );
        let profile = self.root.join(profile);
        let profile = profile.to_str().ok_or("Browser profile path must be valid Unicode")?;
        let settings = RequestContextSettings {
            cache_path: CefString::from(profile),
            persist_session_cookies: 1,
            ..Default::default()
        };
        let ready = LocalRc::new(Cell::new(false));
        let mut handler = ProfileContext::new(ready.clone());
        let context = request_context_create_context(Some(&settings), Some(&mut handler))
            .ok_or("Could not create a browser profile")?;
        self.opening.insert(
            id,
            Opening {
                config,
                context,
                ready,
                expires: Instant::now() + Duration::from_secs(15),
            },
        );
        Ok(())
    }

    pub fn poll_opening(&mut self) {
        let now = Instant::now();
        let completed: Vec<_> = self
            .opening
            .iter()
            .filter(|(_, opening)| opening.ready.get() || opening.expires <= now)
            .map(|(&id, _)| id)
            .collect();
        for id in completed {
            let opening = self.opening.remove(&id).unwrap();
            let result = if opening.ready.get() {
                self.open_initialized(id, opening)
            } else {
                Err("Browser profile initialization timed out".into())
            };
            if let Err(message) = result {
                self.events.error(Some(id), message);
            }
        }
    }

    fn open_initialized(&mut self, id: Uuid, opening: Opening) -> Result<(), String> {
        let Opening {
            config, mut context, ..
        } = opening;
        let (local, url) = match &config.source {
            PageSource::LocalHtml { directory, entry } => {
                let mount = Mount::register(&context, config.profile, directory, entry.as_str())?;
                let url = mount.url().to_owned();
                (Some(mount), url)
            }
            PageSource::Url { url } => (None, url.clone()),
        };
        let shared = LocalRc::new(PageState {
            id,
            events: self.events.clone(),
            extent: Cell::new(config.extent),
            revision: Cell::new(1),
            visible: Cell::new(config.visible),
            closed: Cell::new(false),
            paints: Cell::new(0),
            frames: RefCell::new(Frames::new(id, config.transport, self.frame_budget.clone())?),
            paint_failure: RefCell::new(None),
            controls: RefCell::new(BrowserControls::default()),
        });
        let mut client = PageClient::new(shared.clone());
        let window = WindowInfo {
            windowless_rendering_enabled: 1,
            shared_texture_enabled: 1,
            ..Default::default()
        };
        let settings = BrowserSettings {
            windowless_frame_rate: 60,
            background_color: 0xff_ff_ff_ff,
            webgl: State::ENABLED,
            ..Default::default()
        };
        let browser = browser_host_create_browser_sync(
            Some(&window),
            Some(&mut client),
            Some(&CefString::from("about:blank")),
            Some(&settings),
            None,
            Some(&mut context),
        )
        .ok_or("Could not create an offscreen browser")?;
        let entry = Page {
            browser,
            shared,
            closing: false,
            local,
            input: Default::default(),
            pending_input: VecDeque::new(),
            input_wake: None,
            compositor_hidden: !config.visible,
        };
        let host = entry.host()?;
        host.set_audio_muted(1);
        host.was_hidden(i32::from(!config.visible));
        // Keep ownership before navigation, which can synchronously enter a CEF callback.
        self.pages.insert(id, entry);
        self.events.report(Event::Opened { page: id });
        self.with_page(id, |entry| entry.navigate(&url))
    }

    fn with_page(&mut self, id: Uuid, action: impl FnOnce(&mut Page) -> Result<(), String>) -> Result<(), String> {
        let page = self
            .pages
            .get_mut(&id)
            .filter(|entry| !entry.closing)
            .ok_or("Browser page is closed")?;
        action(page)
    }

    pub fn poll_input(&mut self) {
        let now = Instant::now();
        for (&page, entry) in &mut self.pages {
            if !entry.closing
                && let Err(error) = entry.poll_input(now)
            {
                self.events.error(Some(page), error);
            }
        }
    }

    pub fn close_all(&mut self) {
        self.opening.clear();
        for page in self.pages.values_mut() {
            page.close();
        }
    }

    pub fn retire_closed(&mut self, shutting_down: bool) {
        self.pages.retain(|&page, entry| {
            if entry.shared.closed.get() && (shutting_down || !entry.shared.frames.borrow().has_leases()) {
                self.events.report(Event::Closed { page });
                false
            } else {
                true
            }
        });
    }

    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }
}

wrap_request_context_handler! {
    struct ProfileContext {
        ready: LocalRc<Cell<bool>>,
    }

    impl RequestContextHandler {
        fn on_request_context_initialized(&self, _context: Option<&mut RequestContext>) {
            self.ready.set(true);
        }
    }
}

impl Page {
    fn host(&self) -> Result<BrowserHost, String> {
        self.browser.host().ok_or_else(|| "Browser host is unavailable".into())
    }

    fn navigate(&self, url: &str) -> Result<(), String> {
        validate_url(url)?;
        self.shared.clear_controls();
        self.browser
            .main_frame()
            .ok_or("Browser main frame is unavailable")?
            .load_url(Some(&CefString::from(url)));
        Ok(())
    }

    fn interaction(&mut self, interaction: Interaction) -> Result<(), String> {
        let host = self.host()?;
        if self.shared.visible.get() && self.pending_input.is_empty() {
            self.dispatch(&host, interaction);
            return Ok(());
        }
        if self.pending_input.len() >= MAX_PENDING_INPUTS {
            return Err("Browser input capacity reached while waiting for the page".into());
        }
        if self.pending_input.is_empty() {
            // A hidden OSR view can lack a surface to hit-test after navigation.
            // Warm the compositor for this batch without offering the paint to the host.
            self.input_wake = Some(InputWake::WaitingForPaint {
                after: self.shared.paints.get(),
                deadline: Instant::now() + INPUT_PAINT_TIMEOUT,
            });
            self.show_compositor(&host);
            host.invalidate(PaintElementType::VIEW);
        }
        self.pending_input.push_back(interaction);
        Ok(())
    }

    fn dispatch(&mut self, host: &BrowserHost, interaction: Interaction) {
        match interaction {
            Interaction::Input(input) => self.input.dispatch(host, self.shared.extent.get(), input),
            Interaction::Reload => {
                self.shared.clear_controls();
                self.browser.reload();
            }
        }
    }

    fn poll_input(&mut self, now: Instant) -> Result<(), String> {
        match self.input_wake {
            Some(InputWake::WaitingForPaint { after, .. }) if self.shared.paints.get() != after => {
                let host = self.host()?;
                while let Some(interaction) = self.pending_input.pop_front() {
                    self.dispatch(&host, interaction);
                }
                // Give Chromium's render process time to consume the dispatched events before
                // pausing the view. A new batch requests its own paint, including after Reload.
                self.input_wake = Some(InputWake::Settling {
                    deadline: now + INPUT_SETTLE,
                });
            }
            Some(InputWake::WaitingForPaint { deadline, .. }) if now >= deadline => {
                self.input_wake = None;
                self.pending_input.clear();
                self.pause_if_idle()?;
                return Err("Browser did not become ready for hidden input".into());
            }
            Some(InputWake::Settling { deadline }) if now >= deadline => {
                self.input_wake = None;
                self.pause_if_idle()?;
            }
            _ => {}
        }
        Ok(())
    }

    fn show_compositor(&mut self, host: &BrowserHost) {
        if self.compositor_hidden {
            host.was_hidden(0);
            self.compositor_hidden = false;
        }
    }

    fn pause_if_idle(&mut self) -> Result<(), String> {
        if !self.shared.visible.get() && !self.compositor_hidden && self.input_wake.is_none() {
            self.host()?.was_hidden(1);
            self.compositor_hidden = true;
        }
        Ok(())
    }

    fn resize(&self, extent: Extent2D, revision: u64) -> Result<(), String> {
        validate_extent(extent)?;
        if revision <= self.shared.revision.get() {
            return Err("Browser resize revision must increase".into());
        }
        self.shared.extent.set(extent);
        self.shared.revision.set(revision);
        self.shared.frames.borrow_mut().reset();
        let host = self.host()?;
        host.was_resized();
        if self.shared.visible.get() {
            host.invalidate(PaintElementType::VIEW);
        }
        Ok(())
    }

    fn set_visible(&mut self, visible: bool) -> Result<(), String> {
        if self.shared.visible.replace(visible) != visible {
            if visible {
                let host = self.host()?;
                self.show_compositor(&host);
                host.invalidate(PaintElementType::VIEW);
            } else {
                self.pause_if_idle()?;
            }
        }
        Ok(())
    }

    fn close(&mut self) {
        if !self.closing {
            self.closing = true;
            self.local.take();
            self.pending_input.clear();
            self.input_wake = None;
            self.shared.visible.set(false);
            self.shared.frames.borrow_mut().reset();
            if let Ok(host) = self.host() {
                host.close_browser(1);
            }
        }
    }
}

fn validate_extent(extent: Extent2D) -> Result<(), String> {
    if extent.width() > MAX_DIMENSION || extent.height() > MAX_DIMENSION {
        return Err("Browser viewport exceeds 16384 pixels per dimension".into());
    }
    Ok(())
}

fn validate_url(url: &str) -> Result<(), String> {
    if url.bytes().any(|byte| byte.is_ascii_control())
        || !url::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
    {
        return Err("Browser URL must be an absolute HTTP or HTTPS address".into());
    }
    Ok(())
}

wrap_client! {
    struct PageClient {
        page: LocalRc<PageState>,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(PageRender::new(self.page.clone()))
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(PageLifetime::new(self.page.clone()))
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            Some(PageLoad::new(self.page.clone()))
        }

        fn on_process_message_received(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, source: ProcessId, message: Option<&mut ProcessMessage>) -> i32 {
            let (Some(frame), Some(message)) = (frame, message) else { return 0 };
            if source != ProcessId::RENDERER || !declaration_message(message) {
                return 0;
            }
            if let Some(controls) = self.page.controls.borrow_mut().declaration(frame, message) {
                self.page.events.report(Event::Controls { page: self.page.id, controls: Some(controls) });
            }
            1
        }
    }
}

wrap_render_handler! {
    struct PageRender {
        page: LocalRc<PageState>,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                let extent = self.page.extent.get();
                *rect = Rect { x: 0, y: 0, width: extent.width() as i32, height: extent.height() as i32 };
            }
        }

        fn screen_info(&self, _browser: Option<&mut Browser>, info: Option<&mut ScreenInfo>) -> i32 {
            let Some(info) = info else { return 0 };
            let extent = self.page.extent.get();
            let rect = Rect { x: 0, y: 0, width: extent.width() as i32, height: extent.height() as i32 };
            info.device_scale_factor = 1.0;
            info.rect = rect.clone();
            info.available_rect = rect;
            1
        }

        fn on_accelerated_paint(
            &self,
            _browser: Option<&mut Browser>,
            kind: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            info: Option<&AcceleratedPaintInfo>,
        ) {
            let Some(info) = info.filter(|_| kind == PaintElementType::VIEW) else {
                return;
            };
            self.page.paints.set(self.page.paints.get().wrapping_add(1));
            if !self.page.visible.get() {
                return;
            }
            let mut frames = self.page.frames.borrow_mut();
            match frames.paint(info, self.page.extent.get(), self.page.revision.get()) {
                Ok(Some(offer)) => {
                    self.page.paint_failure.borrow_mut().take();
                    if let Some(sequence) = offer.notify(self.page.id, &self.page.events) {
                        frames.release(sequence);
                    }
                }
                Ok(None) => {}
                Err(error) => self.page.paint_failed(error),
            }
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            kind: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            _pixels: *const u8,
            _width: i32,
            _height: i32,
        ) {
            if kind == PaintElementType::VIEW {
                self.page.paints.set(self.page.paints.get().wrapping_add(1));
                if self.page.visible.get() {
                    self.page.paint_failed("Chromium could not provide accelerated browser frames".into());
                }
            }
        }
    }
}

impl PageState {
    fn clear_controls(&self) {
        self.controls.borrow_mut().clear(&self.events, self.id);
    }

    fn paint_failed(&self, message: String) {
        let mut previous = self.paint_failure.borrow_mut();
        if previous.as_ref() != Some(&message) {
            self.events.error(Some(self.id), message.clone());
            *previous = Some(message);
        }
    }
}

wrap_life_span_handler! {
    struct PageLifetime {
        page: LocalRc<PageState>,
    }

    impl LifeSpanHandler {
        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.page.closed.set(true);
        }

        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: i32,
            _url: Option<&CefString>,
            _frame_name: Option<&CefString>,
            _disposition: WindowOpenDisposition,
            _gesture: i32,
            _features: Option<&PopupFeatures>,
            _window: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra: Option<&mut Option<DictionaryValue>>,
            _no_javascript: Option<&mut i32>,
        ) -> i32 {
            1
        }
    }
}

wrap_load_handler! {
    struct PageLoad {
        page: LocalRc<PageState>,
    }

    impl LoadHandler {
        fn on_load_start(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _transition: TransitionType) {
            if frame.is_some_and(|frame| frame.is_main() == 1) {
                self.page.clear_controls();
            }
        }

        fn on_load_end(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, status: i32) {
            if let Some(frame) = frame.filter(|frame| frame.is_main() == 1 && CefString::from(&frame.url()).to_string() != "about:blank") {
                self.page.events.report(Event::Loaded { page: self.page.id, status });
                self.page.controls.borrow_mut().request(frame);
            }
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            code: Errorcode,
            text: Option<&CefString>,
            _url: Option<&CefString>,
        ) {
            if code != Errorcode::ABORTED && frame.is_some_and(|frame| frame.is_main() == 1) {
                self.page.clear_controls();
                let detail = text.map(ToString::to_string).unwrap_or_default();
                self.page.events.error(Some(self.page.id), format!("Browser navigation failed: {detail}"));
            }
        }
    }
}
