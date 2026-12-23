//! Pieces the pages share: strips above a list, the bar below it, and what shows while it's empty.

use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, Message as _};
use objc2_app_kit::{NSProgressIndicator, NSProgressIndicatorStyle, NSView};

use crate::core::caches::Safety;
use crate::i18n::l;
use crate::ui::app::app;
use crate::ui::canvas::{ButtonKind, Canvas, Painter, id_of, rect, style};
use crate::ui::delegate::Tool;
use crate::ui::layout::Frames;
use crate::ui::theme::{self, Tone, Weight, rounded};

/// Lets a page's data redraw the page after a click; filled in once the page exists.
#[derive(Default)]
pub struct Redraw(RefCell<Option<Rc<dyn Fn()>>>);

impl Redraw {
    pub fn set(&self, f: impl Fn() + 'static) {
        self.0.replace(Some(Rc::new(f)));
    }

    pub fn run(&self) {
        let f = self.0.borrow().clone();
        if let Some(f) = f {
            f();
        }
    }
}

/// The selection changed, and with it which toolbar buttons can be used.
pub fn tools_changed() {
    if let Some(window) = app().window() {
        window.update_chrome();
    }
}

#[derive(Clone, PartialEq)]
pub enum Message {
    Busy(String),
    Empty { symbol: &'static str, title: String, text: String },
}

impl Message {
    pub fn empty(symbol: &'static str, title: &str, text: &str) -> Message {
        Message::Empty { symbol, title: title.into(), text: text.into() }
    }

    /// For a list that a search has emptied.
    pub fn nothing_found() -> Message {
        let typed = app().window().map(|w| w.typed()).unwrap_or_default();
        Message::Empty {
            symbol: "magnifyingglass",
            title: l("Sonuç yok", "No results").into(),
            text: crate::t!("“{typed}” ile eşleşen bir şey bulunamadı.", "Nothing matches “{typed}”."),
        }
    }
}

/// Covers a list that has nothing to show yet, or at all.
pub struct Overlay {
    pub view: Retained<Frames>,
    canvas: Retained<Canvas>,
    spinner: Retained<NSProgressIndicator>,
    message: Rc<RefCell<Option<Message>>>,
}

impl Overlay {
    pub fn new(mtm: MainThreadMarker) -> Overlay {
        let message: Rc<RefCell<Option<Message>>> = Rc::default();
        let canvas = Canvas::new(mtm);
        let shown = message.clone();
        canvas.set_paint(move |p| {
            if let Some(message) = &*shown.borrow() {
                paint_message(p, message);
            }
            0.0
        });
        let spinner = NSProgressIndicator::new(mtm);
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setDisplayedWhenStopped(false);
        let (c, s) = (canvas.clone(), spinner.clone());
        let view = Frames::with(mtm, &[&canvas, &spinner], move |r| {
            c.setFrame(r.ns());
            s.setFrame(rect(r.x + r.w / 2.0 - 16.0, r.y + r.h * 0.42 - 44.0, 32.0, 32.0).ns());
        });
        view.setHidden(true);
        Overlay { view, canvas, spinner, message }
    }

    pub fn show(&self, message: Option<Message>) {
        if *self.message.borrow() == message {
            return;
        }
        let busy = matches!(message, Some(Message::Busy(_)));
        self.view.setHidden(message.is_none());
        self.message.replace(message);
        // SAFETY: plain AppKit actions without a sender.
        unsafe {
            if busy { self.spinner.startAnimation(None) } else { self.spinner.stopAnimation(None) }
        }
        self.canvas.refresh();
    }
}

fn paint_message(p: &mut Painter, message: &Message) {
    let (w, middle) = ((p.width - 60.0).min(420.0), p.visible_height * 0.42);
    let x = (p.width - w) / 2.0;
    match message {
        Message::Busy(text) => {
            p.text(x, middle, w, text, &style(theme::BODY_MEDIUM, Tone::Secondary).center());
        }
        Message::Empty { symbol, title, text } => {
            p.symbol(rect(p.width / 2.0 - 30.0, middle - 64.0, 60.0, 50.0), symbol, 34.0, Weight::Regular, Tone::Tertiary);
            let h = p.text(x, middle, w, title, &style(rounded(18, Weight::Semibold), Tone::Label).center());
            p.text(x, middle + h + 6.0, w, text, &style(theme::CALLOUT, Tone::Secondary).center().wrap());
        }
    }
}

/// A strip above and a bar below the content, each as tall as what it shows.
pub fn stack(mtm: MainThreadMarker, top: Option<&Retained<Canvas>>, middle: &NSView, bottom: Option<&Retained<Canvas>>, overlay: Option<&Overlay>) -> Retained<Frames> {
    let mut children: Vec<&NSView> = vec![middle];
    if let Some(overlay) = overlay {
        children.push(&overlay.view);
    }
    for strip in [top, bottom].into_iter().flatten() {
        children.push(strip);
    }
    let (above, content, below) = (top.cloned(), middle.retain(), bottom.cloned());
    let over = overlay.map(|o| o.view.clone());
    Frames::with(mtm, &children, move |r| {
        let height = |c: &Option<Retained<Canvas>>| c.as_ref().map_or(0.0, |c| c.height_for(r.w));
        let (t, b) = (height(&above), height(&below));
        let rest = rect(r.x, r.y + t, r.w, (r.h - t - b).max(0.0));
        content.setFrame(rest.ns());
        if let Some(over) = &over {
            over.setFrame(rest.ns());
        }
        if let Some(c) = &above {
            c.setFrame(rect(r.x, r.y, r.w, t).ns());
        }
        if let Some(c) = &below {
            c.setFrame(rect(r.x, r.bottom() - b, r.w, b).ns());
        }
    })
}

/// Two panes with a hairline between them; `left_width` gets the width of both.
pub fn split(mtm: MainThreadMarker, left: &NSView, right: &NSView, left_width: impl Fn(f64) -> f64 + 'static) -> Retained<Frames> {
    let line = Canvas::new(mtm);
    line.set_paint(|p| {
        p.fill(rect(0.0, 0.0, 1.0, p.visible_height), 0.0, Tone::Primary.alpha(0.1));
        0.0
    });
    let (a, b, l) = (left.retain(), right.retain(), line.clone());
    Frames::with(mtm, &[left, right, &line], move |r| {
        let w = left_width(r.w).round();
        a.setFrame(rect(r.x, r.y, w, r.h).ns());
        l.setFrame(rect(r.x + w, r.y, 2.0, r.h).ns());
        b.setFrame(rect(r.x + w + 1.0, r.y, r.w - w - 1.0, r.h).ns());
    })
}

/// Height of the bar with a page's main action.
pub const BAR: f64 = 52.0;
/// Where its 28-point buttons go.
pub const BAR_BUTTON: f64 = 12.0;

pub fn paint_bar(p: &mut Painter) {
    p.fill(rect(0.0, 0.0, p.width, BAR), 0.0, Tone::Primary.alpha(0.025));
    p.line(0.0, 0.0, p.width);
}

/// Right end of the bar: what's selected, and the button that acts on it. `amount` stands out.
pub struct BarAction<'a> {
    pub text: String,
    pub amount: String,
    pub busy: bool,
    pub button: &'a str,
    pub symbol: &'a str,
    pub enabled: bool,
}

impl BarAction<'_> {
    pub fn paint(self, p: &mut Painter, action: impl Fn() + 'static) {
        let width = Painter::button_width(self.button, Some(self.symbol));
        let mut right = p.width - 16.0 - width;
        p.button(id_of("bar action"), right, BAR_BUTTON, self.button, Some(self.symbol), ButtonKind::Primary, self.enabled && !self.busy, action);
        right -= 14.0;
        let amount = style(theme::font(13, Weight::Semibold), Tone::Label);
        let text = style(theme::BODY, if self.amount.is_empty() { Tone::Tertiary } else { Tone::Secondary });
        for (part, style) in [(&self.amount, amount), (&self.text, text)] {
            if !part.is_empty() {
                right -= style.size(part, 1000.0).width;
                p.text_run(right, BAR_BUTTON + 6.0, part, &style);
                right -= 5.0;
            }
        }
        if self.busy {
            p.spinner(right - 20.0, BAR_BUTTON + 6.0, false);
        }
    }
}

/// "Yeniden tara" for the toolbar.
pub fn rescan_tool(running: bool, scan: impl Fn() + 'static) -> Tool {
    let title = if running { l("Taranıyor…", "Scanning…") } else { l("Yeniden tara", "Rescan") };
    Tool::new("rescan", title, "arrow.clockwise", scan).enabled(!running)
}

pub fn safety_chip(p: &mut Painter, x: f64, y: f64, safety: Safety) -> f64 {
    match safety {
        Safety::Safe => p.chip(x, y, l("Yeniden üretilir", "Regenerable"), Some("arrow.triangle.2.circlepath"), Tone::TealInk, theme::SMALL_BOLD),
        Safety::Caution => p.chip(x, y, l("Dikkat", "Caution"), Some("exclamationmark.triangle.fill"), Tone::AmberInk, theme::SMALL_BOLD),
    }
}

/// Section title with a line of explanation; returns the height.
pub fn section_title(p: &mut Painter, x: f64, y: f64, w: f64, title: &str, subtitle: &str) -> f64 {
    let h = p.text(x, y, w, title, &style(theme::font(14, Weight::Semibold), Tone::Label));
    h + 2.0 + p.text(x, y + h + 2.0, w, subtitle, &style(theme::CAPTION, Tone::Secondary).wrap())
}
