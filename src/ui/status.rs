//! The menu bar item: a live figure, and a small summary when it's clicked.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSApplication, NSCellImagePosition, NSFont, NSFontWeightRegular, NSImage, NSImageSymbolConfiguration, NSPopover, NSPopoverBehavior, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength, NSViewController,
};
use objc2_foundation::{NSRectEdge, NSSize, NSString};

use crate::i18n::l;
use crate::monitor::groups::Group;
use crate::monitor::system::Pressure;
use crate::ui::app::{App, app};
use crate::ui::canvas::{ButtonKind, Canvas, Painter, id_of, rect, style};
use crate::ui::control::on_action;
use crate::ui::pages::{performance, processes};
use crate::ui::state::{Live, graph_span};
use crate::ui::theme::{self, Tone, Weight, font};
use crate::{fmt, settings, t};

/// What the item shows next to its icon.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Figure {
    Swap,
    Cpu,
    Both,
    Network,
    Icon,
    Off,
}

impl Figure {
    pub const ALL: [Figure; 6] = [Figure::Swap, Figure::Cpu, Figure::Both, Figure::Network, Figure::Icon, Figure::Off];

    pub fn key(self) -> &'static str {
        match self {
            Figure::Swap => "memory",
            Figure::Cpu => "cpu",
            Figure::Both => "both",
            Figure::Network => "network",
            Figure::Icon => "icon",
            Figure::Off => "off",
        }
    }

    pub fn current() -> Figure {
        let key = settings::string(settings::MENU_BAR_ITEM).unwrap_or_default();
        Figure::ALL.into_iter().find(|f| f.key() == key).unwrap_or(Figure::Swap)
    }

    pub fn title(self) -> &'static str {
        match self {
            Figure::Swap => l("Swap miktarı", "Swap in use"),
            Figure::Cpu => l("CPU kullanımı", "CPU usage"),
            Figure::Both => l("CPU ve swap", "CPU and swap"),
            Figure::Network => l("Ağ hızı", "Network speed"),
            Figure::Icon => l("Yalnızca simge", "Icon only"),
            Figure::Off => l("Gösterme", "Don't show"),
        }
    }

    /// Icon, text, and a colour when something needs attention.
    fn label(self, live: &Live) -> Label {
        let s = &live.system;
        let swap = format!("swap {}", fmt::memory(s.memory.swap_used));
        let cpu = fmt::percent(s.cpu.total as f64, 0);
        let memory = match s.memory.pressure {
            Pressure::Normal => "memorychip",
            Pressure::Warning => "memorychip.fill",
            Pressure::Critical => "exclamationmark.triangle.fill",
        };
        let (symbol, text) = match self {
            Figure::Swap => (memory, swap),
            Figure::Cpu => ("cpu", cpu),
            Figure::Both => (memory, format!("{cpu} · {swap}")),
            Figure::Network => {
                let (down, up) = s.net_total();
                ("arrow.up.arrow.down", format!("↓ {} ↑ {}", fmt::rate(down), fmt::rate(up)))
            }
            Figure::Icon | Figure::Off => ("gauge.with.dots.needle.33percent", String::new()),
        };
        let tint = (s.memory.pressure != Pressure::Normal && self != Figure::Cpu && self != Figure::Network).then(|| s.memory.pressure.tint());
        Label { symbol, text, tint }
    }
}

#[derive(Clone, PartialEq, Debug)]
struct Label {
    symbol: &'static str,
    text: String,
    tint: Option<Tone>,
}

pub struct StatusItem {
    item: RefCell<Option<Retained<NSStatusItem>>>,
    shown: RefCell<Option<Label>>,
    popover: Retained<NSPopover>,
    canvas: Retained<Canvas>,
}

const WIDTH: f64 = 304.0;

impl StatusItem {
    pub fn new(app: &App) -> StatusItem {
        let canvas = Canvas::new(app.mtm);
        let by_cpu = Rc::new(Cell::new(false));
        canvas.set_paint(move |p| paint(p, &by_cpu));
        let controller = NSViewController::new(app.mtm);
        controller.setView(&canvas);
        let popover = NSPopover::new(app.mtm);
        popover.setBehavior(NSPopoverBehavior::Transient);
        popover.setContentViewController(Some(&controller));
        popover.setDelegate(Some(ProtocolObject::from_ref(&*app.delegate)));
        let this = StatusItem { item: RefCell::new(None), shown: RefCell::new(None), popover, canvas };
        this.refresh();
        this
    }

    pub fn is_open(&self) -> bool {
        self.popover.isShown()
    }

    pub fn refresh(&self) {
        let figure = Figure::current();
        if figure == Figure::Off {
            if let Some(item) = self.item.take() {
                self.popover.close();
                NSStatusBar::systemStatusBar().removeStatusItem(&item);
                self.shown.replace(None);
            }
            return;
        }
        if self.item.borrow().is_none() {
            self.item.replace(Some(self.make_item()));
        }
        let label = figure.label(&app().live.borrow());
        if self.shown.borrow().as_ref() != Some(&label) {
            self.show(&label);
            self.shown.replace(Some(label));
        }
        if self.is_open() {
            self.canvas.refresh();
            self.fit();
        }
    }

    fn make_item(&self) -> Retained<NSStatusItem> {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(app().mtm) {
            // SAFETY: a constant of AppKit.
            button.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(12.0, unsafe { NSFontWeightRegular })));
            button.setImagePosition(NSCellImagePosition::ImageLeading);
            on_action(&button, || {
                if let Some(status) = app().status() {
                    status.toggle();
                }
            });
        }
        item
    }

    fn show(&self, label: &Label) {
        let Some(button) = self.item.borrow().as_ref().and_then(|i| i.button(app().mtm)) else { return };
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(label.symbol), Some(&NSString::from_str("ZyManager")));
        // SAFETY: a constant of AppKit.
        let size = NSImageSymbolConfiguration::configurationWithPointSize_weight(13.0, unsafe { NSFontWeightRegular });
        button.setImage(image.and_then(|i| i.imageWithSymbolConfiguration(&size)).as_deref());
        button.setTitle(&NSString::from_str(&if label.text.is_empty() { String::new() } else { format!(" {}", label.text) }));
        button.setContentTintColor(label.tint.map(|t| theme::Color::from(t).ns()).as_deref());
    }

    fn fit(&self) {
        let size = NSSize::new(WIDTH, self.canvas.height_for(WIDTH));
        if self.popover.contentSize() != size {
            self.popover.setContentSize(size);
        }
    }

    pub fn toggle(&self) {
        if self.is_open() {
            // SAFETY: a plain AppKit action without a sender.
            unsafe { self.popover.performClose(None) };
            return;
        }
        let app = app();
        let Some(button) = self.item.borrow().as_ref().and_then(|i| i.button(app.mtm)) else { return };
        app.storage.refresh_volume();
        // The menu bar may be dark while the rest is light; the summary goes with the app.
        self.popover.setAppearance(Some(&NSApplication::sharedApplication(app.mtm).effectiveAppearance()));
        self.canvas.refresh();
        self.fit();
        self.popover.showRelativeToRect_ofView_preferredEdge(button.bounds(), &button, NSRectEdge::MinY);
        // So Escape and clicks elsewhere close it, without bringing the app's own window forward.
        if let Some(window) = self.canvas.window() {
            window.makeKeyWindow();
        }
        app.update_monitoring();
    }

    fn close(&self) {
        self.popover.close();
    }

    #[cfg(debug_assertions)]
    pub fn window_number(&self) -> Option<isize> {
        Some(self.canvas.window()?.windowNumber())
    }
}

fn leave_for(action: impl Fn() + 'static) -> impl Fn() + 'static {
    move || {
        if let Some(status) = app().status() {
            status.close();
        }
        action();
    }
}

const M: f64 = 14.0;
/// The system's own grey fades into the popover's see-through background.
const GREY: Tone = Tone::Quiet;

fn paint(p: &mut Painter, by_cpu: &Rc<Cell<bool>>) -> f64 {
    let app = app();
    let live = app.live.borrow();
    let m = &live.system.memory;
    let w = p.width - 2.0 * M;
    let mut y = M;

    // Memory pressure, which is what makes a small Mac slow
    let tint = m.pressure.tint();
    let headline = match m.pressure {
        Pressure::Normal => l("Bellek basıncı normal", "Memory pressure is normal"),
        Pressure::Warning => l("Bellek basıncı sıkışık", "Memory is under pressure"),
        Pressure::Critical => l("Bellek basıncı kritik", "Memory pressure is critical"),
    };
    let (used, all) = (fmt::memory(m.used()), fmt::memory(m.physical));
    let card = rect(M, y, w, 50.0);
    p.fill(card, 10.0, tint.alpha(0.13));
    p.symbol(rect(M + 11.0, y, 20.0, card.h), m.pressure.symbol(), 16.0, Weight::Medium, tint);
    p.text(M + 41.0, y + 8.0, w - 50.0, headline, &style(theme::HEADLINE, Tone::Label));
    p.text(M + 41.0, y + 26.0, w - 50.0, &t!("{used} / {all} kullanımda", "{used} of {all} in use"), &style(theme::CAPTION, GREY));
    y += card.h + 11.0;
    let share = |bytes: u64| bytes as f64 / m.physical.max(1) as f64;
    p.bar(rect(M, y, w, 7.0), vec![(share(m.apps), Tone::Cyan.into()), (share(m.wired), Tone::Violet.into()), (share(m.compressed), Tone::Amber.into())]);
    y += 17.0;

    // The other parts of the Mac
    let span = graph_span(app.speed());
    let tile = (w - 8.0) / 2.0;
    let briefs: Vec<_> = performance::briefs(&live, span).into_iter().filter(|b| b.key != "memory").collect();
    for (i, brief) in briefs.iter().enumerate() {
        let r = rect(M + (i % 2) as f64 * (tile + 8.0), y + (i / 2) as f64 * 60.0, tile, 52.0);
        let id = id_of(&brief.key);
        p.fill(r, 9.0, Tone::Primary.alpha(0.05));
        p.on_hover(id, |p| p.fill(r, 9.0, Tone::Primary.alpha(0.05)));
        p.text(r.x + 9.0, r.y + 6.0, tile - 18.0, &brief.title, &style(theme::CAPTION, GREY));
        p.text(r.x + 9.0, r.y + 6.0, tile - 18.0, &brief.value, &style(font(11, Weight::Semibold), Tone::Label).right());
        p.graph(brief.graph(&live, span, rect(r.x + 9.0, r.y + 24.0, tile - 18.0, 21.0)));
        let key = brief.key.clone();
        p.click(id, r, &format!("{} {}", brief.title, brief.value), leave_for(move || performance::open(&key)));
    }
    y += briefs.len().div_ceil(2) as f64 * 60.0 + 2.0;

    let mut row = |p: &mut Painter, title: &str, value: String, tone: Tone| {
        p.text(M, y, w, title, &style(theme::CALLOUT, GREY));
        p.text(M, y, w, &value, &style(theme::CALLOUT_MEDIUM, tone).right());
        y += 21.0;
    };
    row(p, "Swap", fmt::memory(m.swap_used), if m.swap_heavy() { Tone::AmberInk } else { Tone::Label });
    row(p, l("Diskte boş", "Free on disk"), fmt::file_size(app.storage.volume.borrow().available), Tone::Label);
    let scanned = app.storage.caches.borrow().progress.has_results();
    if scanned {
        row(p, l("Kazanılabilir", "Can be freed"), fmt::file_size(app.storage.reclaimable()), Tone::TealInk);
    }
    y += 5.0;
    p.line(M, y, w);
    y += 10.0;

    y += top_apps(p, y, w, &live, by_cpu) + 6.0;
    p.line(M, y, w);
    y += 11.0;
    p.button(id_of("open"), M, y, l("ZyManager'ı aç", "Open ZyManager"), Some("macwindow"), ButtonKind::Primary, true, leave_for(|| crate::ui::app::app().open_window()));
    let quit = l("Çık", "Quit");
    p.button(id_of("quit"), M + w - Painter::button_width(quit, None), y, quit, None, ButtonKind::Plain, true, || crate::ui::app::app().quit());
    y + 28.0 + M
}

fn top_apps(p: &mut Painter, top: f64, w: f64, live: &Live, by_cpu: &Rc<Cell<bool>>) -> f64 {
    let cpu = by_cpu.get();
    p.text(M, top + 5.0, w, l("En çok kullananlar", "Using the most"), &style(theme::CAPTION_MEDIUM, GREY));
    let titles = [l("Bellek", "Memory"), "CPU"];
    let segments: f64 = titles.iter().map(|t| style(theme::CAPTION_MEDIUM, Tone::Label).size(t, 200.0).width + 22.0).sum::<f64>() + 4.0;
    let choice = by_cpu.clone();
    p.segments(id_of("top by"), M + w - segments, top, &titles, cpu as usize, move |i| {
        choice.set(i == 1);
        if let Some(status) = app().status() {
            status.refresh();
        }
    });
    let mut y = top + 33.0;
    let amount = |g: &Group| if cpu { g.load.cpu as f64 } else { g.load.memory as f64 };
    let mut groups: Vec<&Group> = live.groups.iter().collect();
    groups.sort_by(|a, b| amount(b).total_cmp(&amount(a)));
    let most = groups.first().map_or(1.0, |g| amount(g)).max(1.0);
    if groups.is_empty() {
        p.text(M, y, w, l("Ölçülüyor…", "Measuring…"), &style(theme::CALLOUT, GREY));
    }
    for g in groups.into_iter().take(5) {
        let value = if cpu { fmt::percent(g.load.cpu as f64, 1) } else { fmt::memory(g.load.memory) };
        let label = style(theme::CALLOUT, GREY).right();
        let vw = label.size(&value, 200.0).width;
        p.text(M, y, w - vw - 10.0, &g.name, &style(theme::CALLOUT, Tone::Label));
        p.text(M, y, w, &value, &label);
        p.bar(rect(M, y + 19.0, w, 3.0), vec![(amount(g) / most, Tone::Cyan.alpha(0.85))]);
        let (id, pid) = (id_of(&format!("top {}", g.leader)), g.leader);
        p.click(id, rect(M, y - 2.0, w, 26.0), &format!("{} {value}", g.name), leave_for(move || processes::show(pid)));
        y += 28.0;
    }
    // The same height while the list fills up, so the popover doesn't jump.
    33.0 + 5.0 * 28.0
}
