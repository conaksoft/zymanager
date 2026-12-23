//! The main window: sidebar, toolbar and the page on screen.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSSplitViewController, NSSplitViewItem, NSTableViewStyle, NSToolbar, NSToolbarDisplayMode, NSView,
    NSViewController, NSWindow, NSWindowOcclusionState, NSWindowStyleMask, NSWindowToolbarStyle,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use crate::i18n::l;
use crate::ui::app::{App, after, app};
use crate::ui::canvas::{Align, ButtonKind, Canvas, id_of, rect, style};
use crate::ui::delegate::Tool;
use crate::ui::layout::Frames;
use crate::ui::{actions, pages};
use crate::ui::state::Notice;
use crate::ui::table::{Cell, Icon, Options, Row, Source, Table, column};
use crate::ui::theme::{self, Tone, Weight, font};
use crate::{fmt, settings};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PageId {
    Overview,
    Processes,
    Performance,
    History,
    Startup,
    Users,
    Details,
    Services,
    Caches,
    Projects,
    Apps,
    Settings,
    /// Setting up Full Disk Access; not in the sidebar.
    Access,
}

impl PageId {
    pub const SIDEBAR: [PageId; 12] = [
        PageId::Overview,
        PageId::Processes,
        PageId::Performance,
        PageId::History,
        PageId::Startup,
        PageId::Users,
        PageId::Details,
        PageId::Services,
        PageId::Caches,
        PageId::Projects,
        PageId::Apps,
        PageId::Settings,
    ];

    pub fn key(self) -> &'static str {
        match self {
            PageId::Overview => "overview",
            PageId::Processes => "processes",
            PageId::Performance => "performance",
            PageId::History => "history",
            PageId::Startup => "startup",
            PageId::Users => "users",
            PageId::Details => "details",
            PageId::Services => "services",
            PageId::Caches => "caches",
            PageId::Projects => "projects",
            PageId::Apps => "apps",
            PageId::Settings => "settings",
            PageId::Access => "access",
        }
    }

    pub fn from_key(key: &str) -> Option<PageId> {
        PageId::SIDEBAR.into_iter().chain([PageId::Access]).find(|p| p.key() == key)
    }

    pub fn title(self) -> &'static str {
        match self {
            PageId::Overview => l("Genel Bakış", "Overview"),
            PageId::Processes => l("İşlemler", "Processes"),
            PageId::Performance => l("Performans", "Performance"),
            PageId::History => l("Uygulama geçmişi", "App history"),
            PageId::Startup => l("Başlangıç uygulamaları", "Startup apps"),
            PageId::Users => l("Kullanıcılar", "Users"),
            PageId::Details => l("Ayrıntılar", "Details"),
            PageId::Services => l("Hizmetler", "Services"),
            PageId::Caches => l("Önbellekler", "Caches"),
            PageId::Projects => l("Projeler", "Projects"),
            PageId::Apps => l("Uygulamalar", "Apps"),
            PageId::Settings => l("Ayarlar", "Settings"),
            PageId::Access => l("Tam Disk Erişimi", "Full Disk Access"),
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            PageId::Overview => "gauge.with.dots.needle.33percent",
            PageId::Processes => "square.stack.3d.up",
            PageId::Performance => "waveform.path.ecg",
            PageId::History => "clock.arrow.circlepath",
            PageId::Startup => "bolt",
            PageId::Users => "person.2",
            PageId::Details => "list.bullet.rectangle",
            PageId::Services => "gearshape.2",
            PageId::Caches => "archivebox",
            PageId::Projects => "folder",
            PageId::Apps => "square.grid.2x2",
            PageId::Settings => "gearshape",
            PageId::Access => "lock.open",
        }
    }

    /// Shows figures per process, so the process list has to be read.
    pub fn needs_processes(self) -> bool {
        matches!(self, PageId::Processes | PageId::Performance | PageId::Users | PageId::Details | PageId::Startup | PageId::History)
    }

    /// Shows results of the storage scans.
    pub fn needs_storage(self) -> bool {
        matches!(self, PageId::Overview | PageId::Caches | PageId::Projects | PageId::Apps)
    }
}

/// One screen. Pages live as long as the window and are told when something they show may have changed.
pub trait Page {
    fn view(&self) -> Retained<NSView>;
    fn subtitle(&self) -> String {
        String::new()
    }
    fn tools(&self) -> Vec<Tool> {
        Vec::new()
    }
    /// Text of the empty search field; none means the page has nothing to search.
    fn search_prompt(&self) -> Option<String> {
        None
    }
    fn search(&self, _query: &str) {}
    /// New measurements (about once a second).
    fn sample(&self) {}
    /// Storage results, settings or the page itself changed.
    fn refresh(&self);
    fn rescan(&self) {
        app().monitor.refresh();
    }
    /// The page came on screen.
    fn shown(&self) {}
    /// Delete pressed or "End task" chosen in the menu.
    fn end_task(&self) {}
}

pub struct MainWindow {
    window: Retained<NSWindow>,
    toolbar: Retained<NSToolbar>,
    container: Retained<Frames>,
    sidebar: Table,
    banner: Retained<Canvas>,
    notice: Rc<RefCell<Option<Notice>>>,
    notice_number: StdCell<u64>,
    pages: RefCell<HashMap<PageId, Rc<dyn Page>>>,
    current: StdCell<PageId>,
    query: RefCell<String>,
}

const SIDEBAR_WIDTH: f64 = 224.0;

impl MainWindow {
    pub fn new(app: &App) -> Rc<MainWindow> {
        let mtm = app.mtm;
        let mask = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::FullSizeContentView;
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1220.0, 780.0));
        // SAFETY: released-when-closed is switched off right away, so Rust alone decides its lifetime.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), frame, mask, NSBackingStoreType::Buffered, false);
            window.setReleasedWhenClosed(false);
            window
        };
        window.setTitle(&NSString::from_str("ZyManager"));
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        window.setDelegate(Some(app.delegate.as_window_delegate()));

        let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), &NSString::from_str("main"));
        toolbar.setDelegate(Some(ProtocolObject::from_ref(&*app.delegate)));
        toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
        toolbar.setAllowsUserCustomization(false);
        window.setToolbar(Some(&toolbar));

        let sidebar = make_sidebar(mtm);
        let sidebar_view = NSViewController::new(mtm);
        sidebar_view.setView(&sidebar.scroll);
        let container = Frames::new(mtm, true);
        let content_view = NSViewController::new(mtm);
        content_view.setView(&container);
        let split = NSSplitViewController::new(mtm);
        let side = NSSplitViewItem::sidebarWithViewController(&sidebar_view);
        side.setMinimumThickness(SIDEBAR_WIDTH);
        side.setMaximumThickness(300.0);
        side.setCanCollapse(true);
        split.addSplitViewItem(&side);
        let main = NSSplitViewItem::splitViewItemWithViewController(&content_view);
        main.setMinimumThickness(720.0);
        split.addSplitViewItem(&main);
        window.setContentViewController(Some(&split));
        window.setContentSize(frame.size);
        window.setContentMinSize(NSSize::new(980.0, 600.0));
        window.center();
        window.setFrameAutosaveName(&NSString::from_str("main"));

        let notice: Rc<RefCell<Option<Notice>>> = Rc::default();
        let banner = Canvas::new(mtm);
        banner.setHidden(true);
        Rc::new(MainWindow {
            window,
            toolbar,
            container,
            sidebar,
            banner,
            notice,
            notice_number: StdCell::new(0),
            pages: RefCell::default(),
            current: StdCell::new(PageId::Overview),
            query: RefCell::default(),
        })
    }

    /// Fills the window; needs the application object to know it already.
    pub fn start(&self) {
        self.sidebar.set_source(Rc::new(SidebarSource));
        self.paint_banner();
        self.show(first_page());
    }

    pub fn page(&self) -> PageId {
        self.current.get()
    }

    pub fn window(&self) -> &NSWindow {
        &self.window
    }

    pub fn is_visible(&self) -> bool {
        self.window.isVisible() && self.window.occlusionState().contains(NSWindowOcclusionState::Visible)
    }

    pub fn bring_forward(&self) {
        self.window.makeKeyAndOrderFront(None);
        #[allow(deprecated)] // the replacement only asks politely, which macOS ignores for menu bar clicks
        NSApplication::sharedApplication(self.window.mtm()).activateIgnoringOtherApps(true);
    }

    fn current_page(&self) -> Rc<dyn Page> {
        let id = self.current.get();
        if let Some(page) = self.pages.borrow().get(&id) {
            return page.clone();
        }
        let page = pages::make(id);
        self.pages.borrow_mut().insert(id, page.clone());
        page
    }

    pub fn show(&self, id: PageId) {
        app().delegate.end_search();
        self.current.set(id);
        self.query.borrow_mut().clear();
        if id != PageId::Access {
            settings::set_string(settings::LAST_PAGE, id.key());
        }
        if id.needs_storage() {
            app().storage.ensure_scanned(id);
        }
        let page = self.current_page();
        for old in self.container.subviews().iter() {
            old.removeFromSuperview();
        }
        let view = page.view();
        self.container.addSubview(&view);
        self.container.addSubview(&self.banner);
        let banner = self.banner.clone();
        let notice = self.notice.clone();
        self.container.set_arrange(move |r| {
            view.setFrame(r.ns());
            place_banner(&banner, notice.borrow().as_ref(), r);
        });
        page.search("");
        page.refresh();
        page.shown();
        self.sidebar.select(&[id_of(id.key())], true);
        self.update_chrome();
        app().update_monitoring();
    }

    /// Title, subtitle and toolbar of the current page.
    pub fn update_chrome(&self) {
        let (id, page) = (self.current.get(), self.current_page());
        self.window.setTitle(&NSString::from_str(id.title()));
        let subtitle = NSString::from_str(&page.subtitle());
        if !self.window.subtitle().isEqualToString(&subtitle) {
            self.window.setSubtitle(&subtitle);
        }
        app().delegate.set_tools(&self.toolbar, page.tools(), page.search_prompt());
    }

    pub fn sample_arrived(&self) {
        if self.is_visible() {
            self.current_page().sample();
            self.update_chrome();
            self.sidebar.update();
            let closed_by_now = self.notice.borrow().as_ref().and_then(|n| n.still_open).is_some_and(|app| !app.is_there());
            if closed_by_now {
                self.dismiss_notice();
            }
        }
    }

    pub fn data_changed(&self) {
        self.current_page().refresh();
        self.update_chrome();
        self.sidebar.update();
    }

    /// What the search field contains.
    pub fn typed(&self) -> String {
        self.query.borrow().trim().to_string()
    }

    pub fn search(&self, query: &str) {
        if *self.query.borrow() != query {
            self.query.replace(query.to_string());
            self.current_page().search(query);
            self.update_chrome();
        }
    }

    pub fn rescan(&self) {
        self.current_page().rescan();
    }

    /// Not while another window or an open question has the user's attention.
    pub fn end_task(&self) {
        if self.window.isKeyWindow() {
            self.current_page().end_task();
        }
    }

    /// Makes every page anew, after a language change.
    pub fn rebuild(&self) {
        self.pages.borrow_mut().clear();
        self.show(self.current.get());
        self.sidebar.update();
    }

    // Banner

    pub fn notify(&self, notice: Notice) {
        let number = self.notice_number.get() + 1;
        self.notice_number.set(number);
        let stays = notice.failed;
        self.notice.replace(Some(notice));
        self.banner.setHidden(false);
        self.layout_banner();
        self.banner.refresh();
        if !stays {
            after(7.0, move |app| {
                if let Some(window) = app.window().filter(|w| w.notice_number.get() == number) {
                    window.dismiss_notice();
                }
            });
        }
    }

    pub fn dismiss_notice(&self) {
        self.notice.replace(None);
        self.banner.setHidden(true);
    }

    pub fn layout_banner(&self) {
        self.container.arrange();
    }

    fn paint_banner(&self) {
        let notice = self.notice.clone();
        self.banner.set_paint(move |p| {
            let Some(notice) = notice.borrow().clone() else { return 0.0 };
            let (r, tint) = (rect(0.0, 0.0, p.width, p.visible_height), if notice.failed { Tone::Amber } else { Tone::Teal });
            p.fill(r, 12.0, Tone::Window);
            p.fill(r, 12.0, tint.alpha(0.10));
            p.stroke(r.inset(0.5, 0.5), 11.5, tint.alpha(0.55), 1.0);
            let ink = if notice.failed { Tone::AmberInk } else { Tone::TealInk };
            p.symbol(rect(14.0, 12.0, 18.0, 18.0), if notice.failed { "exclamationmark.triangle.fill" } else { "checkmark.circle.fill" }, 15.0, Weight::Regular, ink);
            let h = p.text(42.0, 13.0, p.width - 84.0, &notice.text, &style(theme::CALLOUT, Tone::Label).wrap());
            if let Some(target) = notice.still_open {
                p.button(2, 42.0, 13.0 + h + 8.0, l("Zorla kapat", "Force quit"), Some("xmark.octagon"), ButtonKind::Plain, true, move || {
                    if let Some(window) = app().window() {
                        window.dismiss_notice();
                    }
                    actions::force(target);
                });
            }
            p.symbol(rect(p.width - 32.0, 12.0, 18.0, 18.0), "xmark", 10.0, Weight::Semibold, Tone::Secondary);
            p.click(1, rect(p.width - 36.0, 8.0, 26.0, 26.0), l("Kapat", "Close"), || {
                if let Some(window) = app().window() {
                    window.dismiss_notice();
                }
            });
            r.h
        });
    }
}

fn place_banner(banner: &Canvas, notice: Option<&Notice>, r: crate::ui::canvas::Rect) {
    let Some(notice) = notice else { return };
    let text = style(theme::CALLOUT, Tone::Label).wrap();
    let width = (text.size(&notice.text, 420.0).width + 88.0).clamp(260.0, 520.0);
    let button = if notice.still_open.is_some() { 38.0 } else { 0.0 };
    let height = text.size(&notice.text, width - 84.0).height + 27.0 + button;
    banner.setFrame(rect(r.x + (r.w - width) / 2.0, r.bottom() - height - 64.0, width, height).ns());
}

fn first_page() -> PageId {
    // `--page performance` opens a given page, e.g. for screenshots.
    let args: Vec<String> = std::env::args().collect();
    if let Some(page) = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).and_then(|k| PageId::from_key(k)) {
        return page;
    }
    if !app().full_access && !settings::bool(settings::LIMITED_ACCESS, false) {
        return PageId::Access;
    }
    let saved = |key| settings::string(key).and_then(|k| PageId::from_key(&k));
    saved(settings::START_PAGE).or_else(|| saved(settings::LAST_PAGE)).unwrap_or(PageId::Overview)
}

// Sidebar

enum SideRow {
    Header(&'static str),
    Page(PageId),
}

fn side_rows() -> Vec<SideRow> {
    let mut rows = Vec::new();
    for page in PageId::SIDEBAR {
        match page {
            PageId::Processes => rows.push(SideRow::Header(l("Görev Yöneticisi", "Task Manager"))),
            PageId::Caches => rows.push(SideRow::Header(l("Depolama", "Storage"))),
            PageId::Settings => rows.push(SideRow::Header("")),
            _ => {}
        }
        rows.push(SideRow::Page(page));
    }
    rows
}

struct SidebarSource;

impl Source for SidebarSource {
    fn len(&self) -> usize {
        side_rows().len()
    }

    fn row(&self, row: usize) -> Row {
        match side_rows()[row] {
            SideRow::Header("") => Row { id: 0, height: 12.0, selectable: false },
            SideRow::Header(title) => Row { id: id_of(title), height: 30.0, selectable: false },
            SideRow::Page(page) => Row { id: id_of(page.key()), height: 30.0, selectable: true },
        }
    }

    fn cell(&self, row: usize, _column: &str) -> Cell {
        match side_rows()[row] {
            SideRow::Header(title) => Cell { text: title.into(), tone: Tone::Quiet, font: font(11, Weight::Semibold), ..Default::default() },
            SideRow::Page(page) => Cell {
                text: page.title().into(),
                icon: Some(Icon::Symbol(page.symbol(), Tone::CyanInk)),
                icon_size: 20.0,
                trailing: side_value(page),
                ..Default::default()
            },
        }
    }

    fn selected(&self, rows: &[usize]) {
        if let Some(SideRow::Page(page)) = rows.first().and_then(|r| side_rows().into_iter().nth(*r)) {
            let app = app();
            if let Some(window) = app.window().filter(|w| w.page() != page) {
                window.show(page);
            }
        }
    }
}

/// Small live figure beside a page's name.
fn side_value(page: PageId) -> Option<(String, Tone)> {
    let app = app();
    let quiet = |text: String| Some((text, Tone::Quiet));
    match page {
        PageId::Processes => {
            let n = app.live.borrow().system.cpu.processes;
            if n > 0 { quiet(fmt::count(n as u64)) } else { None }
        }
        PageId::Performance => {
            let live = app.live.borrow();
            let (cpu, pressure) = (live.system.cpu.total, live.system.memory.pressure);
            if live.system.memory.physical == 0 {
                None
            } else if pressure != Default::default() {
                Some((pressure.title().into(), pressure.tint()))
            } else {
                quiet(format!("CPU {}", fmt::percent(cpu as f64, 0)))
            }
        }
        PageId::Caches => {
            let s = app.storage.caches.borrow();
            if s.progress.has_results() && s.safe() > 0 { quiet(fmt::file_size(s.safe())) } else { None }
        }
        PageId::Projects => {
            let s = app.storage.projects.borrow();
            if s.progress.has_results() && s.total() > 0 { quiet(fmt::file_size(s.total())) } else { None }
        }
        PageId::Apps => {
            let s = app.storage.apps.borrow();
            if s.progress.has_results() && !s.apps.is_empty() { quiet(fmt::file_size(s.total())) } else { None }
        }
        _ => None,
    }
}

fn make_sidebar(mtm: MainThreadMarker) -> Table {
    let options = Options { header: 0.0, style: NSTableViewStyle::SourceList, ..Default::default() };
    Table::new(mtm, vec![column("page", "", 200.0, Align::Left)], options)
}
