//! A view whose content is described by one `paint` function.
//!
//! The function runs whenever the data or the width changes and records shapes, texts and clickable areas;
//! drawing then just replays them. Text, symbols, menus and tooltips are the system's own, and every text
//! and button is exposed to VoiceOver.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Bool, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSAccessibilityButtonRole, NSAccessibilityCheckBoxRole, NSAccessibilityElement, NSAccessibilityPopUpButtonRole,
    NSAccessibilityStaticTextRole, NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua,
    NSAttributedStringNSExtendedStringDrawing, NSBezierPath, NSCompositingOperation, NSControlSize, NSCursor, NSDragOperation,
    NSDraggingContext, NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent, NSFontAttributeName, NSForegroundColorAttributeName,
    NSGradient, NSGradientDrawingOptions, NSGraphicsContext, NSImage, NSImageSymbolConfiguration, NSLineBreakMode, NSLineCapStyle,
    NSLineJoinStyle, NSMenu, NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSProgressIndicator, NSProgressIndicatorStyle,
    NSRectFillUsingOperation, NSResponder, NSScrollView, NSScroller, NSScrollerStyle, NSStringDrawingOptions, NSTextAlignment, NSTrackingArea, NSTrackingAreaOptions,
    NSView,
};
use objc2_foundation::{NSArray, NSAttributedString, NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL};

use crate::ui::control::Menu;
use crate::ui::theme::{Color, Font, Tone, Weight};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn inset(&self, dx: f64, dy: f64) -> Rect {
        rect(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }
    pub fn contains(&self, p: NSPoint) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }
    /// A square of the given size in the middle.
    pub fn centered(&self, size: f64) -> Rect {
        rect(self.x + (self.w - size) / 2.0, self.y + (self.h - size) / 2.0, size, size)
    }
    pub fn ns(&self) -> NSRect {
        NSRect::new(NSPoint::new(self.x, self.y), NSSize::new(self.w, self.h))
    }
}

impl From<NSRect> for Rect {
    fn from(r: NSRect) -> Rect {
        rect(r.origin.x, r.origin.y, r.size.width, r.size.height)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Overflow {
    Wrap,
    Tail,
    Middle,
}

/// How a piece of text looks. One line cut off with "…" unless `wrap()` is used.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    font: Font,
    color: Color,
    align: Align,
    overflow: Overflow,
}

pub fn style(font: Font, color: impl Into<Color>) -> Style {
    Style { font, color: color.into(), align: Align::Left, overflow: Overflow::Tail }
}

impl Style {
    pub fn right(mut self) -> Style {
        self.align = Align::Right;
        self
    }
    pub fn center(mut self) -> Style {
        self.align = Align::Center;
        self
    }
    pub fn align(mut self, align: Align) -> Style {
        self.align = align;
        self
    }
    pub fn wrap(mut self) -> Style {
        self.overflow = Overflow::Wrap;
        self
    }
    /// Keeps the start and the end, for paths.
    pub fn middle(mut self) -> Style {
        self.overflow = Overflow::Middle;
        self
    }

    pub fn attributed(&self, text: &str) -> Retained<NSAttributedString> {
        let paragraph = NSMutableParagraphStyle::new();
        paragraph.setAlignment(match self.align {
            Align::Left => NSTextAlignment::Left,
            Align::Center => NSTextAlignment::Center,
            Align::Right => NSTextAlignment::Right,
        });
        paragraph.setLineBreakMode(match self.overflow {
            Overflow::Wrap => NSLineBreakMode::ByWordWrapping,
            Overflow::Tail => NSLineBreakMode::ByTruncatingTail,
            Overflow::Middle => NSLineBreakMode::ByTruncatingMiddle,
        });
        let (font, color) = (self.font.ns(), self.color.ns());
        // SAFETY: the attribute names are AppKit constants and each value has the type its name calls for.
        unsafe {
            let keys = [NSFontAttributeName, NSForegroundColorAttributeName, NSParagraphStyleAttributeName];
            let values: [&AnyObject; 3] = [&font, &color, &paragraph];
            NSAttributedString::new_with_attributes(&NSString::from_str(text), &NSDictionary::from_slices(&keys, &values))
        }
    }

    pub fn size(&self, text: &str, width: f64) -> NSSize {
        let options = NSStringDrawingOptions::UsesLineFragmentOrigin | NSStringDrawingOptions::UsesFontLeading;
        let size = self.attributed(text).boundingRectWithSize_options_context(NSSize::new(width, 10_000.0), options, None).size;
        NSSize::new(size.width.ceil(), size.height.ceil())
    }
}

pub fn draw_text(text: &NSAttributedString, r: Rect) {
    let options = NSStringDrawingOptions::UsesLineFragmentOrigin
        | NSStringDrawingOptions::UsesFontLeading
        | NSStringDrawingOptions::TruncatesLastVisibleLine;
    text.drawWithRect_options_context(r.ns(), options, None);
}

/// An SF Symbol in one colour.
/// An SF Symbol in one colour. Every combination is made once.
pub fn symbol_image(name: &str, size: f64, weight: Weight, color: Color) -> Option<Retained<NSImage>> {
    type Key = (String, u64, Weight, Color);
    thread_local! {
        static CACHE: RefCell<HashMap<Key, Option<Retained<NSImage>>>> = RefCell::default();
    }
    let key = (name.to_string(), size.to_bits(), weight, color);
    if let Some(image) = CACHE.with_borrow(|c| c.get(&key).cloned()) {
        return image;
    }
    let image = make_symbol(name, size, weight, color);
    CACHE.with_borrow_mut(|c| c.insert(key, image.clone()));
    image
}

fn make_symbol(name: &str, size: f64, weight: Weight, color: Color) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)?;
    let shape = image.imageWithSymbolConfiguration(&NSImageSymbolConfiguration::configurationWithPointSize_weight(size, weight.value()))?;
    // Filling the finished shape keeps what's cut out of it, like the tick in a filled circle; the symbol's own
    // colouring would paint the tick over. AppKit runs this again when light and dark mode change.
    let size = shape.size();
    let tint = RcBlock::new(move |r: NSRect| {
        draw_image(&shape, r.into(), 1.0);
        color.ns().set();
        NSRectFillUsingOperation(r, NSCompositingOperation::SourceIn);
        Bool::YES
    });
    Some(NSImage::imageWithSize_flipped_drawingHandler(size, false, &tint))
}

pub fn draw_image(image: &NSImage, r: Rect, alpha: f64) {
    // SAFETY: no hints are passed. The empty source rectangle means the whole image.
    unsafe {
        image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(r.ns(), NSRect::ZERO, NSCompositingOperation::SourceOver, alpha, true, None)
    };
}

/// Draws a symbol centred in `r` at its natural size.
pub fn draw_symbol(image: &NSImage, r: Rect) {
    let size = image.size();
    draw_image(image, rect(r.x + (r.w - size.width) / 2.0, r.y + (r.h - size.height) / 2.0, size.width, size.height), 1.0);
}

pub fn fill_rounded(r: Rect, radius: f64, color: Color) {
    color.ns().setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r.ns(), radius, radius).fill();
}

/// One line of a graph: how long ago each value was measured, newest last.
#[derive(Clone, Debug)]
pub struct Series {
    pub points: Vec<(f64, f64)>,
    pub color: Color,
    pub fill: Option<Color>,
    pub dashed: bool,
}

#[derive(Clone, Debug)]
pub struct Graph {
    pub rect: Rect,
    pub series: Vec<Series>,
    pub max: f64,
    /// Seconds across.
    pub span: f64,
    pub color: Color,
    /// Grid cells across and down; zero for the small graphs in lists.
    pub grid: (u32, u32),
    /// Shifts the vertical grid lines along with the data.
    pub phase: f64,
}

enum Shape {
    Fill { rect: Rect, radius: f64, color: Color },
    Stroke { rect: Rect, radius: f64, color: Color, width: f64 },
    Gradient { rect: Rect, radius: f64, from: Color, to: Color, angle: f64 },
    Glow { clip: Rect, clip_radius: f64, x: f64, y: f64, radius: f64, color: Color },
    Text { rect: Rect, text: Retained<NSAttributedString> },
    Symbol { rect: Rect, image: Retained<NSImage> },
    Image { rect: Rect, image: Retained<NSImage> },
    Ring { rect: Rect, width: f64, track: Color, segments: Vec<(f64, Color)> },
    Bar { rect: Rect, track: Color, segments: Vec<(f64, Color)> },
    Graph(Graph),
}

#[derive(Clone, Copy, PartialEq)]
enum When {
    Always,
    /// Only while the pointer is over the area with this id.
    Hover(u64),
}

struct Command {
    shape: Shape,
    when: When,
}

type Action = Rc<dyn Fn()>;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Role {
    Button,
    /// With its state.
    Check(bool),
}

type MakeMenu = Rc<dyn Fn() -> Retained<NSMenu>>;

struct Hit {
    id: u64,
    rect: Rect,
    action: Option<Action>,
    /// Shown on a right click.
    menu: Option<MakeMenu>,
    /// Opened below the area by a normal click.
    choices: Option<MakeMenu>,
    drag: Option<PathBuf>,
    tooltip: String,
    label: String,
    role: Role,
    link: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum ButtonKind {
    /// Filled with the brand colour: the main thing to do.
    Primary,
    Plain,
    /// On the dark hero card.
    Hero,
    HeroPlain,
}

/// Collects what a `paint` function describes.
pub struct Painter {
    pub width: f64,
    /// Height of the visible area, for content that should fill it.
    pub visible_height: f64,
    commands: Vec<Command>,
    hits: Vec<Hit>,
    texts: Vec<(Rect, String)>,
    /// Turning wheels, and whether each is on a dark background.
    spinners: Vec<(Rect, bool)>,
    when: When,
}

pub struct Reserved(usize);

impl Painter {
    fn new(width: f64, visible_height: f64) -> Painter {
        Painter { width, visible_height, commands: Vec::new(), hits: Vec::new(), texts: Vec::new(), spinners: Vec::new(), when: When::Always }
    }

    /// How tall a paint function's content is, without showing it.
    pub fn height_of(width: f64, paint: &dyn Fn(&mut Painter) -> f64) -> f64 {
        paint(&mut Painter::new(width, 0.0))
    }

    fn push(&mut self, shape: Shape) {
        self.commands.push(Command { shape, when: self.when });
    }

    /// Everything `f` draws shows only while the pointer is over the area `id`.
    pub fn on_hover(&mut self, id: u64, f: impl FnOnce(&mut Painter)) {
        self.when = When::Hover(id);
        f(self);
        self.when = When::Always;
    }

    pub fn fill(&mut self, rect: Rect, radius: f64, color: impl Into<Color>) {
        self.push(Shape::Fill { rect, radius, color: color.into() });
    }

    pub fn stroke(&mut self, rect: Rect, radius: f64, color: impl Into<Color>, width: f64) {
        self.push(Shape::Stroke { rect, radius, color: color.into(), width });
    }

    pub fn gradient(&mut self, rect: Rect, radius: f64, from: impl Into<Color>, to: impl Into<Color>, angle: f64) {
        self.push(Shape::Gradient { rect, radius, from: from.into(), to: to.into(), angle });
    }

    /// A soft light inside a rounded area.
    pub fn glow(&mut self, clip: Rect, clip_radius: f64, (x, y): (f64, f64), radius: f64, color: impl Into<Color>) {
        self.push(Shape::Glow { clip, clip_radius, x, y, radius, color: color.into() });
    }

    /// Returns the height the text took.
    pub fn text(&mut self, x: f64, y: f64, w: f64, text: &str, style: &Style) -> f64 {
        if text.is_empty() || w <= 0.0 {
            return 0.0;
        }
        let height = style.size(text, if style.overflow == Overflow::Wrap { w } else { 10_000.0 }).height;
        self.place_text(rect(x, y, w, height), text, style);
        height
    }

    /// Vertically centred in `r`.
    pub fn text_in(&mut self, r: Rect, text: &str, style: &Style) {
        if text.is_empty() || r.w <= 0.0 {
            return;
        }
        let height = style.size(text, if style.overflow == Overflow::Wrap { r.w } else { 10_000.0 }).height;
        self.place_text(rect(r.x, r.y + (r.h - height) / 2.0, r.w, height), text, style);
    }

    fn place_text(&mut self, rect: Rect, text: &str, style: &Style) {
        self.push(Shape::Text { rect, text: style.attributed(text) });
        if self.when == When::Always {
            self.texts.push((rect, text.to_string()));
        }
    }

    /// Text without a width limit; returns its width, to continue right after it.
    pub fn text_run(&mut self, x: f64, y: f64, text: &str, style: &Style) -> f64 {
        let size = style.size(text, 10_000.0);
        self.place_text(rect(x, y, size.width + 1.0, size.height), text, style);
        size.width
    }

    pub fn symbol(&mut self, r: Rect, name: &str, size: f64, weight: Weight, color: impl Into<Color>) {
        if let Some(image) = symbol_image(name, size, weight, color.into()) {
            self.push(Shape::Symbol { rect: r, image });
        }
    }

    pub fn image(&mut self, rect: Rect, image: Retained<NSImage>) {
        self.push(Shape::Image { rect, image });
    }

    /// Parts of a whole (0–1 each), clockwise from the top.
    pub fn ring(&mut self, rect: Rect, width: f64, track: impl Into<Color>, segments: Vec<(f64, Color)>) {
        self.push(Shape::Ring { rect, width, track: track.into(), segments });
    }

    pub fn bar(&mut self, rect: Rect, segments: Vec<(f64, Color)>) {
        self.push(Shape::Bar { rect, track: Tone::Primary.alpha(0.08), segments });
    }

    /// A small turning wheel (16 points) where something is being worked on.
    pub fn spinner(&mut self, x: f64, y: f64, on_dark: bool) {
        self.spinners.push((rect(x, y, 16.0, 16.0), on_dark));
    }

    pub fn graph(&mut self, graph: Graph) {
        self.push(Shape::Graph(graph));
    }

    pub fn line(&mut self, x: f64, y: f64, w: f64) {
        self.fill(rect(x, y, w, 1.0), 0.0, Tone::Primary.alpha(0.09));
    }

    // Composite pieces

    /// Reserves the place of a card drawn behind the content that follows; its height is given later.
    pub fn begin_card(&mut self) -> Reserved {
        self.fill(Rect::default(), 0.0, Tone::Primary.alpha(0.0));
        self.stroke(Rect::default(), 0.0, Tone::Primary.alpha(0.0), 1.0);
        Reserved(self.commands.len() - 2)
    }

    pub fn end_card(&mut self, reserved: Reserved, r: Rect) {
        self.end_card_tinted(reserved, r, Tone::Primary.alpha(0.045), Tone::Primary.alpha(0.08));
    }

    pub fn end_card_tinted(&mut self, Reserved(i): Reserved, r: Rect, fill: Color, border: Color) {
        self.commands[i].shape = Shape::Fill { rect: r, radius: 12.0, color: fill };
        self.commands[i + 1].shape = Shape::Stroke { rect: r.inset(0.5, 0.5), radius: 11.5, color: border, width: 1.0 };
    }

    /// Icon in a tinted rounded square, like System Settings.
    pub fn icon_tile(&mut self, x: f64, y: f64, size: f64, symbol: &str, tint: Tone) {
        let r = rect(x, y, size, size);
        self.fill(r, size * 0.28, tint.alpha(0.16));
        self.symbol(r, symbol, size * 0.48, Weight::Semibold, tint);
    }

    /// Small coloured label; returns its width.
    pub fn chip(&mut self, x: f64, y: f64, text: &str, symbol: Option<&str>, tint: Tone, font: Font) -> f64 {
        let label = style(font, tint);
        let text_width = label.size(text, 10_000.0).width;
        let icon = if symbol.is_some() { 14.0 } else { 0.0 };
        let r = rect(x, y, text_width + icon + 15.0, 18.0);
        self.fill(r, 9.0, tint.alpha(0.15));
        if let Some(symbol) = symbol {
            self.symbol(rect(x + 7.0, y, 11.0, 18.0), symbol, 9.0, Weight::Semibold, tint);
        }
        self.text_in(rect(x + 7.5 + icon, y, text_width + 1.0, 18.0), text, &label);
        r.w
    }

    pub fn legend(&mut self, x: f64, y: f64, color: impl Into<Color>, label: &str, value: Option<&str>, text: impl Into<Color>) -> f64 {
        self.fill(rect(x, y + 3.0, 8.0, 8.0), 4.0, color);
        let mut at = x + 14.0;
        at += self.text_run(at, y, label, &style(crate::ui::theme::CAPTION, text));
        if let Some(value) = value {
            at += 6.0;
            at += self.text_run(at, y, value, &style(crate::ui::theme::font(11, Weight::Semibold), Tone::Label));
        }
        at - x
    }

    /// Legends side by side, continuing on the next line when the width runs out. Returns the height.
    pub fn legends(&mut self, x: f64, y: f64, w: f64, items: &[(Color, &str, Option<String>)], text: impl Into<Color>) -> f64 {
        const LINE: f64 = 19.0;
        let text = text.into();
        let (label, value) = (style(crate::ui::theme::CAPTION, text), style(crate::ui::theme::font(11, Weight::Semibold), Tone::Label));
        let (mut left, mut top) = (x, y);
        for (color, name, amount) in items {
            let width = 14.0 + label.size(name, 1000.0).width + amount.as_ref().map_or(0.0, |a| 6.0 + value.size(a, 1000.0).width);
            if left > x && left + width > x + w {
                (left, top) = (x, top + LINE);
            }
            left += self.legend(left, top, *color, name, amount.as_deref(), text) + 18.0;
        }
        top + LINE - y
    }

    /// Makes an area clickable. `label` is what VoiceOver reads.
    pub fn click(&mut self, id: u64, rect: Rect, label: &str, action: impl Fn() + 'static) {
        self.hits.push(Hit {
            id,
            rect,
            action: Some(Rc::new(action)),
            menu: None,
            choices: None,
            drag: None,
            tooltip: String::new(),
            label: label.to_string(),
            role: Role::Button,
            link: false,
        });
    }

    /// Adds to the last clickable area.
    pub fn tooltip(&mut self, text: &str) {
        if let Some(hit) = self.hits.last_mut() {
            hit.tooltip = text.to_string();
        }
    }

    pub fn role(&mut self, role: Role) {
        if let Some(hit) = self.hits.last_mut() {
            hit.role = role;
        }
    }

    pub fn as_link(&mut self) {
        if let Some(hit) = self.hits.last_mut() {
            hit.link = true;
        }
    }

    /// Right-click menu for an area.
    pub fn menu(&mut self, id: u64, rect: Rect, menu: impl Fn() -> Retained<NSMenu> + 'static) {
        self.click(id, rect, "", || {});
        let hit = self.hits.last_mut().unwrap();
        hit.action = None;
        hit.menu = Some(Rc::new(menu));
    }

    /// Lets the area be dragged out as a file.
    pub fn drag_file(&mut self, id: u64, rect: Rect, label: &str, path: PathBuf) {
        self.click(id, rect, label, || {});
        self.hits.last_mut().unwrap().drag = Some(path);
    }

    /// Width a button needs.
    pub fn button_width(text: &str, symbol: Option<&str>) -> f64 {
        let label = style(crate::ui::theme::CALLOUT_MEDIUM, Tone::Label);
        label.size(text, 10_000.0).width + 26.0 + if symbol.is_some() { 19.0 } else { 0.0 }
    }

    /// A button at its natural width; returns that width.
    #[allow(clippy::too_many_arguments)]
    pub fn button(&mut self, id: u64, x: f64, y: f64, text: &str, symbol: Option<&str>, kind: ButtonKind, enabled: bool, action: impl Fn() + 'static) -> f64 {
        const HEIGHT: f64 = 28.0;
        let r = rect(x, y, Painter::button_width(text, symbol), HEIGHT);
        let radius = if matches!(kind, ButtonKind::Hero | ButtonKind::HeroPlain) { HEIGHT / 2.0 } else { 7.0 };
        let faded = |c: Tone| if enabled { c.into() } else { c.alpha(0.4) };
        let ink = match kind {
            ButtonKind::Primary | ButtonKind::Hero => {
                let (from, to) = (if enabled { Tone::Teal.into() } else { Tone::Teal.alpha(0.4) }, if enabled { Tone::Cyan.into() } else { Tone::Cyan.alpha(0.4) });
                self.gradient(r, radius, from, to, 0.0);
                if enabled {
                    self.on_hover(id, |p| p.fill(r, radius, Tone::White.alpha(0.22)));
                }
                faded(Tone::Indigo)
            }
            ButtonKind::Plain => {
                self.fill(r, radius, Tone::Primary.alpha(0.07));
                self.stroke(r.inset(0.5, 0.5), radius - 0.5, Tone::Primary.alpha(0.08), 1.0);
                if enabled {
                    self.on_hover(id, |p| p.fill(r, radius, Tone::Primary.alpha(0.07)));
                }
                faded(Tone::Label)
            }
            ButtonKind::HeroPlain => {
                self.fill(r, radius, Tone::White.alpha(0.13));
                self.stroke(r.inset(0.5, 0.5), radius - 0.5, Tone::White.alpha(0.18), 1.0);
                self.on_hover(id, |p| p.fill(r, radius, Tone::White.alpha(0.12)));
                Tone::White.into()
            }
        };
        let mut left = x + 13.0;
        if let Some(symbol) = symbol {
            self.symbol(rect(left - 1.0, y, 14.0, HEIGHT), symbol, 11.5, Weight::Semibold, ink);
            left += 19.0;
        }
        self.text_in(rect(left, y, r.right() - left - 12.0, HEIGHT), text, &style(crate::ui::theme::CALLOUT_MEDIUM, ink));
        self.texts.pop(); // the button itself carries the label
        if enabled {
            self.click(id, r, text, action);
        }
        r.w
    }

    pub fn link(&mut self, id: u64, x: f64, y: f64, text: &str, font: Font, action: impl Fn() + 'static) -> f64 {
        let label = style(font, Tone::CyanInk);
        let size = label.size(text, 10_000.0);
        self.text_run(x, y, text, &label);
        self.texts.pop();
        self.click(id, rect(x - 2.0, y - 2.0, size.width + 5.0, size.height + 4.0), text, action);
        self.as_link();
        size.width
    }

    pub fn checkbox(&mut self, x: f64, y: f64, on: bool) {
        let r = rect(x, y, 15.0, 15.0);
        if on {
            self.fill(r, 4.0, Tone::CyanInk);
            self.symbol(r, "checkmark", 8.5, Weight::Bold, Tone::White);
        } else {
            self.fill(r, 4.0, Tone::Primary.alpha(0.05));
            self.stroke(r.inset(0.5, 0.5), 3.5, Tone::Primary.alpha(0.28), 1.0);
        }
    }

    /// An on/off switch, 38 × 22.
    pub fn switch(&mut self, id: u64, x: f64, y: f64, on: bool, label: &str, action: impl Fn() + 'static) {
        let r = rect(x, y, 38.0, 22.0);
        self.fill(r, 11.0, if on { Tone::CyanInk.into() } else { Tone::Primary.alpha(0.16) });
        let knob = rect(if on { r.right() - 20.0 } else { x + 2.0 }, y + 2.0, 18.0, 18.0);
        self.fill(knob, 9.0, Tone::White);
        self.click(id, r, label, action);
        self.role(Role::Check(on));
    }

    /// Width a pop-up button needs for the longest of its choices.
    pub fn popup_width(texts: &[&str]) -> f64 {
        let label = style(crate::ui::theme::CALLOUT_MEDIUM, Tone::Label);
        texts.iter().map(|t| label.size(t, 10_000.0).width).fold(0.0, f64::max) + 40.0
    }

    /// A pop-up button showing the current choice; `menu` builds the list when it's clicked.
    pub fn popup(&mut self, id: u64, r: Rect, text: &str, label: &str, menu: impl Fn() -> Menu + 'static) {
        self.fill(r, 7.0, Tone::Primary.alpha(0.07));
        self.stroke(r.inset(0.5, 0.5), 6.5, Tone::Primary.alpha(0.08), 1.0);
        self.on_hover(id, |p| p.fill(r, 7.0, Tone::Primary.alpha(0.06)));
        self.text_in(rect(r.x + 11.0, r.y, r.w - 34.0, r.h), text, &style(crate::ui::theme::CALLOUT_MEDIUM, Tone::Label));
        self.symbol(rect(r.right() - 24.0, r.y, 16.0, r.h), "chevron.up.chevron.down", 9.5, Weight::Semibold, Tone::Secondary);
        self.click(id, r, &format!("{label}: {text}"), || {});
        self.texts.pop();
        self.hits.last_mut().unwrap().choices = Some(Rc::new(move || menu().menu));
    }

    /// Equal choices side by side; returns the width.
    pub fn segments(&mut self, id: u64, x: f64, y: f64, titles: &[&str], selected: usize, action: impl Fn(usize) + 'static) -> f64 {
        let label = style(crate::ui::theme::CAPTION_MEDIUM, Tone::Label).center();
        let widths: Vec<f64> = titles.iter().map(|t| label.size(t, 10_000.0).width + 22.0).collect();
        let total: f64 = widths.iter().sum::<f64>() + 4.0;
        self.fill(rect(x, y, total, 24.0), 7.0, Tone::Primary.alpha(0.07));
        let action = Rc::new(action);
        let mut left = x + 2.0;
        for (i, (title, w)) in titles.iter().zip(&widths).enumerate() {
            let r = rect(left, y + 2.0, *w, 20.0);
            if i == selected {
                self.fill(r, 5.5, Tone::Primary.alpha(0.13));
            }
            self.text_in(r, title, &style(crate::ui::theme::CAPTION_MEDIUM, if i == selected { Tone::Label } else { Tone::Secondary }).center());
            self.texts.pop();
            let action = action.clone();
            self.click(id + i as u64, r, title, move || action(i));
            self.role(Role::Check(i == selected));
            left += w;
        }
        total
    }
}

pub struct AreaIvars {
    canvas: Weak<Canvas>,
    id: Option<u64>,
}

define_class!(
    // SAFETY: NSAccessibilityElement may be subclassed; this class doesn't implement Drop.
    #[unsafe(super(NSAccessibilityElement, NSObject))]
    #[ivars = AreaIvars]
    /// A text or clickable area as VoiceOver sees it.
    struct Area;

    unsafe impl NSObjectProtocol for Area {}

    impl Area {
        #[unsafe(method(accessibilityPerformPress))]
        fn perform_press(&self) -> bool {
            match (self.ivars().canvas.load(), self.ivars().id) {
                (Some(canvas), Some(id)) => canvas.activate(id),
                _ => false,
            }
        }
    }
);

type Paint = Rc<dyn Fn(&mut Painter) -> f64>;

pub struct CanvasIvars {
    paint: RefCell<Option<Paint>>,
    commands: RefCell<Vec<Command>>,
    hits: RefCell<Vec<Hit>>,
    texts: RefCell<Vec<(Rect, String)>>,
    tooltips: RefCell<Vec<(Rect, String)>>,
    spinners: RefCell<Vec<Retained<NSProgressIndicator>>>,
    hovered: Cell<Option<u64>>,
    pressed: Cell<Option<u64>>,
    /// The view grows with its content (inside a scroll view) instead of keeping its size.
    grows: Cell<bool>,
    painting: Cell<bool>,
    /// Width and visible height the content was last laid out for.
    painted_for: Cell<(f64, f64)>,
}

define_class!(
    // SAFETY: NSView may be subclassed; this class doesn't implement Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CanvasIvars]
    pub struct Canvas;

    unsafe impl NSObjectProtocol for Canvas {}

    impl Canvas {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            self.draw(dirty.into());
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.room_changed();
        }

        // In a scroll view the canvas only follows the width, but what it shows may depend on the height too.
        #[unsafe(method(resizeWithOldSuperviewSize:))]
        fn superview_resized(&self, old: NSSize) {
            let _: () = unsafe { msg_send![super(self), resizeWithOldSuperviewSize: old] };
            self.room_changed();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn did_move_to_window(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            self.refresh();
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            for area in self.trackingAreas().iter() {
                self.removeTrackingArea(&area);
            }
            let options = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::ActiveInActiveApp
                | NSTrackingAreaOptions::InVisibleRect;
            // SAFETY: the owner is this view, which outlives its own tracking area.
            let area = unsafe { NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), NSRect::ZERO, options, Some(self), None) };
            self.addTrackingArea(&area);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.hover_at(Some(event));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.hover_at(None);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.hover_at(Some(event));
            let hovered = self.ivars().hovered.get();
            if !hovered.is_some_and(|id| self.open_choices(id)) {
                self.ivars().pressed.set(hovered);
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.start_drag(event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let pressed = self.ivars().pressed.take();
            self.hover_at(Some(event));
            if let Some(id) = pressed.filter(|_| pressed == self.ivars().hovered.get()) {
                self.activate(id);
            }
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let menu = self.ivars().hits.borrow().iter().rev().find(|h| h.menu.is_some() && h.rect.contains(point)).and_then(|h| h.menu.clone());
            menu.map(|menu| menu())
        }

        #[unsafe(method_id(view:stringForToolTip:point:userData:))]
        fn tooltip_text(&self, _view: &NSView, _tag: isize, point: NSPoint, _data: *mut c_void) -> Retained<NSString> {
            let tips = self.ivars().tooltips.borrow();
            NSString::from_str(tips.iter().rev().find(|(r, _)| r.contains(point)).map_or("", |(_, text)| text))
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            false
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn accessibility_children(&self) -> Option<Retained<NSArray>> {
            Some(self.accessible_elements())
        }
    }

    unsafe impl NSDraggingSource for Canvas {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn dragging_operations(&self, _session: &NSDraggingSession, _context: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy | NSDragOperation::Generic
        }
    }
);

impl Canvas {
    pub fn new(mtm: MainThreadMarker) -> Retained<Canvas> {
        let ivars = CanvasIvars {
            paint: RefCell::new(None),
            commands: RefCell::default(),
            hits: RefCell::default(),
            texts: RefCell::default(),
            tooltips: RefCell::default(),
            spinners: RefCell::default(),
            hovered: Cell::new(None),
            pressed: Cell::new(None),
            grows: Cell::new(false),
            painting: Cell::new(false),
            painted_for: Cell::new((-1.0, -1.0)),
        };
        let this = Canvas::alloc(mtm).set_ivars(ivars);
        // SAFETY: NSView's designated initializer.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    /// A canvas inside a scroll view, as tall as its content.
    pub fn scrolling(mtm: MainThreadMarker) -> (Retained<NSScrollView>, Retained<Canvas>) {
        let canvas = Canvas::new(mtm);
        canvas.ivars().grows.set(true);
        canvas.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
        let scroll = scroll_view(mtm);
        scroll.setDocumentView(Some(&canvas));
        (scroll, canvas)
    }

    /// `paint` returns the height of what it described.
    pub fn set_paint(&self, paint: impl Fn(&mut Painter) -> f64 + 'static) {
        self.ivars().paint.replace(Some(Rc::new(paint)));
        self.refresh();
    }

    /// How tall the content is at a given width.
    pub fn height_for(&self, width: f64) -> f64 {
        let paint = self.ivars().paint.borrow().clone();
        paint.map_or(0.0, |paint| Painter::height_of(width, &*paint))
    }

    /// Height that can be seen without scrolling.
    fn visible_height(&self) -> f64 {
        self.enclosingScrollView().map_or(self.frame().size.height, |s| s.contentSize().height)
    }

    fn room_changed(&self) {
        if self.ivars().painted_for.get() != (self.frame().size.width, self.visible_height()) {
            self.refresh();
        }
    }

    pub fn refresh(&self) {
        let ivars = self.ivars();
        let Some(paint) = ivars.paint.borrow().clone() else { return };
        let width = self.frame().size.width;
        if width <= 1.0 || ivars.painting.replace(true) {
            return;
        }
        let visible = self.visible_height();
        let mut painter = Painter::new(width, visible);
        let height = paint(&mut painter);
        ivars.painted_for.set((width, visible));
        if ivars.grows.get() {
            self.setFrameSize(NSSize::new(width, height.max(visible)));
        }
        let Painter { commands, hits, texts, spinners, .. } = painter;
        self.place_spinners(&spinners);
        let tooltips: Vec<(Rect, String)> = hits.iter().filter(|h| !h.tooltip.is_empty()).map(|h| (h.rect, h.tooltip.clone())).collect();
        ivars.commands.replace(commands);
        ivars.hits.replace(hits);
        ivars.texts.replace(texts);
        // Registering again would restart the waiting time, so only when something moved.
        if *ivars.tooltips.borrow() != tooltips {
            self.removeAllToolTips();
            for (r, _) in &tooltips {
                // SAFETY: this view implements view:stringForToolTip:point:userData: and no data is passed.
                unsafe { self.addToolTipRect_owner_userData(r.ns(), self, std::ptr::null_mut()) };
            }
            ivars.tooltips.replace(tooltips);
        }
        ivars.painting.set(false);
        self.setNeedsDisplay(true);
    }

    fn place_spinners(&self, wanted: &[(Rect, bool)]) {
        let mut views = self.ivars().spinners.borrow_mut();
        let kept = wanted.len().min(views.len());
        for extra in views.drain(kept..) {
            extra.removeFromSuperview();
        }
        while views.len() < wanted.len() {
            let spinner = NSProgressIndicator::new(self.mtm());
            spinner.setStyle(NSProgressIndicatorStyle::Spinning);
            spinner.setControlSize(NSControlSize::Small);
            // SAFETY: a plain AppKit action without a sender.
            unsafe { spinner.startAnimation(None) };
            self.addSubview(&spinner);
            views.push(spinner);
        }
        for (view, (r, on_dark)) in views.iter().zip(wanted) {
            view.setFrame(r.ns());
            // SAFETY: a constant of AppKit.
            view.setAppearance(if *on_dark { NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) } else { None }.as_deref());
        }
    }

    /// What a click on this area does.
    fn activate(&self, id: u64) -> bool {
        if self.open_choices(id) {
            return true;
        }
        // Taken out first: the action may repaint this very view.
        let action = self.ivars().hits.borrow().iter().rev().find(|h| h.id == id).and_then(|h| h.action.clone());
        action.map(|a| a()).is_some()
    }

    fn open_choices(&self, id: u64) -> bool {
        let found = self.ivars().hits.borrow().iter().rev().find(|h| h.id == id).and_then(|h| Some((h.rect, h.choices.clone()?)));
        let Some((r, menu)) = found else { return false };
        menu().popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(r.x, r.bottom() + 5.0), Some(self));
        true
    }

    fn hover_at(&self, event: Option<&NSEvent>) {
        let ivars = self.ivars();
        let (id, link) = event
            .and_then(|event| {
                let point = self.convertPoint_fromView(event.locationInWindow(), None);
                ivars.hits.borrow().iter().rev().find(|h| h.rect.contains(point) && (h.action.is_some() || h.drag.is_some())).map(|h| (Some(h.id), h.link))
            })
            .unwrap_or((None, false));
        if ivars.hovered.replace(id) != id {
            if link { NSCursor::pointingHandCursor() } else { NSCursor::arrowCursor() }.set();
            self.setNeedsDisplay(true);
        }
    }

    fn start_drag(&self, event: &NSEvent) {
        let pressed = self.ivars().pressed.get();
        let found = self.ivars().hits.borrow().iter().find(|h| h.drag.is_some() && Some(h.id) == pressed).map(|h| (h.rect, h.drag.clone().unwrap()));
        let Some((r, path)) = found else { return };
        self.ivars().pressed.set(None);
        let path = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&path);
        let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), ProtocolObject::from_ref(&*url));
        let icon = objc2_app_kit::NSWorkspace::sharedWorkspace().iconForFile(&path);
        // SAFETY: an NSImage is one of the allowed contents.
        unsafe { item.setDraggingFrame_contents(r.ns(), Some(&icon)) };
        self.beginDraggingSessionWithItems_event_source(&NSArray::from_retained_slice(&[item]), event, ProtocolObject::from_ref(self));
    }

    fn accessible_elements(&self) -> Retained<NSArray> {
        let ivars = self.ivars();
        let make = |role: &NSString, r: Rect, label: &str, id: Option<u64>| -> Retained<Area> {
            let element = Area::alloc().set_ivars(AreaIvars { canvas: Weak::from_retained(&self.retain()), id });
            // Coordinates inside the parent count from the bottom.
            let flipped = rect(r.x, self.bounds().size.height - r.bottom(), r.w, r.h);
            // SAFETY: NSObject's initializer, then setters with the types AppKit documents.
            unsafe {
                let element: Retained<Area> = msg_send![super(element), init];
                let _: () = msg_send![&element, setAccessibilityRole: role];
                let _: () = msg_send![&element, setAccessibilityLabel: &*NSString::from_str(label)];
                let _: () = msg_send![&element, setAccessibilityParent: self];
                let _: () = msg_send![&element, setAccessibilityFrameInParentSpace: flipped.ns()];
                element
            }
        };
        let mut elements: Vec<Retained<AnyObject>> = Vec::new();
        // SAFETY: AppKit constants; checkbox values are numbers.
        unsafe {
            for (r, text) in ivars.texts.borrow().iter() {
                let element = make(NSAccessibilityStaticTextRole, *r, text, None);
                let _: () = msg_send![&element, setAccessibilityValue: &*NSString::from_str(text)];
                elements.push(Retained::cast_unchecked(element));
            }
            for hit in ivars.hits.borrow().iter().filter(|h| !h.label.is_empty()) {
                let element = match hit.role {
                    Role::Button if hit.choices.is_some() => make(NSAccessibilityPopUpButtonRole, hit.rect, &hit.label, Some(hit.id)),
                    Role::Button => make(NSAccessibilityButtonRole, hit.rect, &hit.label, Some(hit.id)),
                    Role::Check(on) => {
                        let element = make(NSAccessibilityCheckBoxRole, hit.rect, &hit.label, Some(hit.id));
                        let _: () = msg_send![&element, setAccessibilityValue: &*NSNumber::new_bool(on)];
                        element
                    }
                };
                elements.push(Retained::cast_unchecked(element));
            }
        }
        NSArray::from_retained_slice(&elements)
    }

    fn draw(&self, dirty: Rect) {
        let ivars = self.ivars();
        let hovered = ivars.hovered.get();
        for command in ivars.commands.borrow().iter() {
            if let When::Hover(id) = command.when
                && hovered != Some(id)
            {
                continue;
            }
            let area = command.shape.area();
            if area.bottom() < dirty.y - 2.0 || area.y > dirty.bottom() + 2.0 {
                continue;
            }
            command.shape.draw();
        }
    }
}

pub fn scroll_view(mtm: MainThreadMarker) -> Retained<NSScrollView> {
    let scroll = NSScrollView::new(mtm);
    set_up_scrolling(&scroll);
    scroll
}

pub fn set_up_scrolling(scroll: &NSScrollView) {
    scroll.setHasVerticalScroller(true);
    scroll.setDrawsBackground(false);
    // With always-visible scroll bars the space stays reserved, so content doesn't jump when it grows.
    scroll.setAutohidesScrollers(NSScroller::preferredScrollerStyle(scroll.mtm()) != NSScrollerStyle::Legacy);
}

impl Shape {
    fn area(&self) -> Rect {
        match self {
            Shape::Fill { rect, .. }
            | Shape::Stroke { rect, .. }
            | Shape::Gradient { rect, .. }
            | Shape::Glow { clip: rect, .. }
            | Shape::Text { rect, .. }
            | Shape::Symbol { rect, .. }
            | Shape::Image { rect, .. }
            | Shape::Ring { rect, .. }
            | Shape::Bar { rect, .. } => *rect,
            Shape::Graph(graph) => graph.rect,
        }
    }

    fn draw(&self) {
        match self {
            Shape::Fill { rect, radius, color } => fill_rounded(*rect, *radius, *color),
            Shape::Stroke { rect, radius, color, width } => {
                color.ns().setStroke();
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect.ns(), *radius, *radius);
                path.setLineWidth(*width);
                path.stroke();
            }
            Shape::Gradient { rect, radius, from, to, angle } => {
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect.ns(), *radius, *radius);
                if let Some(gradient) = NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), &from.ns(), &to.ns()) {
                    gradient.drawInBezierPath_angle(&path, *angle);
                }
            }
            Shape::Glow { clip, clip_radius, x, y, radius, color } => clipped(*clip, *clip_radius, || {
                let clear = color.ns().colorWithAlphaComponent(0.0);
                if let Some(gradient) = NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), &color.ns(), &clear) {
                    let center = NSPoint::new(*x, *y);
                    gradient.drawFromCenter_radius_toCenter_radius_options(center, 0.0, center, *radius, NSGradientDrawingOptions::empty());
                }
            }),
            Shape::Text { rect, text } => draw_text(text, *rect),
            Shape::Symbol { rect, image } => draw_symbol(image, *rect),
            Shape::Image { rect, image } => draw_image(image, *rect, 1.0),
            Shape::Ring { rect, width, track, segments } => draw_ring(*rect, *width, *track, segments),
            Shape::Bar { rect, track, segments } => draw_bar(*rect, *track, segments),
            Shape::Graph(graph) => draw_graph(graph),
        }
    }
}

fn clipped(r: Rect, radius: f64, f: impl FnOnce()) {
    NSGraphicsContext::saveGraphicsState_class();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r.ns(), radius, radius).addClip();
    f();
    NSGraphicsContext::restoreGraphicsState_class();
}

fn draw_ring(r: Rect, width: f64, track: Color, segments: &[(f64, Color)]) {
    let center = NSPoint::new(r.x + r.w / 2.0, r.y + r.h / 2.0);
    let radius = (r.w.min(r.h) - width) / 2.0;
    let arc = |from: f64, to: f64, color: Color| {
        let path = NSBezierPath::new();
        path.setLineWidth(width);
        // The view is flipped, so growing angles already run clockwise; -90° is the top.
        path.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(center, radius, from * 360.0 - 90.0, to * 360.0 - 90.0, false);
        color.ns().setStroke();
        path.stroke();
    };
    arc(0.0, 1.0, track);
    let mut start = 0.0;
    for (share, color) in segments {
        let end = (start + share.max(0.0)).min(1.0);
        if end - start > 0.0005 {
            arc(start, end, *color);
        }
        start = end;
    }
}

pub fn draw_bar(r: Rect, track: Color, segments: &[(f64, Color)]) {
    let radius = r.h / 2.0;
    fill_rounded(r, radius, track);
    clipped(r, radius, || {
        let mut x = r.x;
        let gap = if r.h >= 8.0 { 1.5 } else { 0.0 };
        for (share, color) in segments.iter().filter(|(share, _)| *share > 0.0) {
            let w = (r.w * share.min(1.0)).max(2.0);
            color.ns().setFill();
            NSBezierPath::fillRect(rect(x, r.y, (w - gap).max(1.5), r.h).ns());
            x += w;
        }
    });
}

fn draw_graph(g: &Graph) {
    let r = g.rect;
    let x_of = |age: f64| r.right() - age / g.span * r.w;
    let y_of = |value: f64| r.bottom() - (value / g.max).clamp(0.0, 1.0) * r.h;
    clipped(r, 4.0, || {
        g.color.with_alpha(0.05).ns().setFill();
        NSBezierPath::fillRect(r.ns());
        let (across, down) = g.grid;
        g.color.with_alpha(0.16).ns().setFill();
        for i in 1..down {
            NSBezierPath::fillRect(rect(r.x, r.y + r.h * i as f64 / down as f64, r.w, 0.5).ns());
        }
        if across > 0 {
            let step = g.span / across as f64;
            let mut age = g.phase.rem_euclid(step);
            while age < g.span {
                NSBezierPath::fillRect(rect(x_of(age), r.y, 0.5, r.h).ns());
                age += step;
            }
        }
        for series in &g.series {
            if series.points.len() < 2 {
                continue;
            }
            let line = NSBezierPath::new();
            for (i, (age, value)) in series.points.iter().enumerate() {
                let p = NSPoint::new(x_of(*age), y_of(*value));
                if i == 0 { line.moveToPoint(p) } else { line.lineToPoint(p) }
            }
            if let Some(fill) = series.fill {
                let (first, last) = (series.points[0].0, series.points[series.points.len() - 1].0);
                let area = NSBezierPath::new();
                area.appendBezierPath(&line);
                area.lineToPoint(NSPoint::new(x_of(last), r.bottom()));
                area.lineToPoint(NSPoint::new(x_of(first), r.bottom()));
                area.closePath();
                fill.ns().setFill();
                area.fill();
            }
            if series.dashed {
                // SAFETY: two lengths and their count.
                unsafe { line.setLineDash_count_phase([3.0, 2.5].as_ptr(), 2, 0.0) };
            }
            line.setLineWidth(if down > 0 { 1.4 } else { 1.0 });
            line.setLineJoinStyle(NSLineJoinStyle::Round);
            line.setLineCapStyle(NSLineCapStyle::Round);
            series.color.ns().setStroke();
            line.stroke();
        }
    });
    g.color.with_alpha(0.55).ns().setStroke();
    let border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r.inset(0.5, 0.5).ns(), 4.0, 4.0);
    border.setLineWidth(1.0);
    border.stroke();
}

/// Stable id for a clickable area made from text.
pub fn id_of(text: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}
