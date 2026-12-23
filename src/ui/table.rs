//! The table used by every list in the app: native scrolling, keyboard, column resizing and VoiceOver,
//! with cells drawn by the app (icons, tree indentation, heat-map colours, badges, small bars).

use std::cell::{Cell as StdCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackgroundStyle, NSBezierPath, NSColor, NSControl, NSControlTextEditingDelegate, NSEvent, NSImage, NSMenu, NSResponder, NSScrollView, NSTableCellView, NSTableColumn,
    NSTableColumnResizingOptions, NSTableHeaderView, NSTableView, NSTableViewColumnAutoresizingStyle, NSTableViewDataSource, NSTableViewDelegate,
    NSTableViewStyle, NSUserInterfaceItemIdentification, NSView, NSWorkspace,
};
use objc2_foundation::{NSBundle, NSIndexSet, NSInteger, NSMutableIndexSet, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use crate::settings;
use crate::ui::canvas::{Align, Rect, draw_bar, draw_image, draw_symbol, draw_text, fill_rounded, rect, set_up_scrolling, style, symbol_image};
use crate::ui::control::Menu;
use crate::ui::theme::{self, Font, Tone, Weight, font};

pub struct Column {
    pub id: &'static str,
    pub title: String,
    pub width: f64,
    pub min: f64,
    pub align: Align,
}

pub fn column(id: &'static str, title: &str, width: f64, align: Align) -> Column {
    Column { id, title: title.to_string(), width, min: (width * 0.6).max(44.0), align }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Icon {
    /// The Finder icon of an app or file.
    File(PathBuf),
    Symbol(&'static str, Tone),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Badge {
    pub text: String,
    pub symbol: Option<&'static str>,
    pub tone: Tone,
}

/// What one cell shows; everything besides the text is optional.
#[derive(Clone, PartialEq, Debug)]
pub struct Cell {
    pub text: String,
    /// Second, smaller line.
    pub detail: String,
    pub tone: Tone,
    pub detail_tone: Tone,
    pub font: Font,
    pub icon: Option<Icon>,
    pub icon_size: f64,
    pub indent: f64,
    /// A triangle that opens and closes the row.
    pub disclosure: Option<bool>,
    pub check: Option<bool>,
    /// 0–1: how strongly to tint the cell, like Task Manager does for busy processes.
    pub heat: f32,
    pub badges: Vec<Badge>,
    pub bar: Option<(f64, Tone)>,
    /// Small text at the right edge.
    pub trailing: Option<(String, Tone)>,
    /// Cut long text in the middle (paths).
    pub middle: bool,
}

impl Default for Cell {
    fn default() -> Cell {
        Cell {
            text: String::new(),
            detail: String::new(),
            tone: Tone::Label,
            detail_tone: Tone::Secondary,
            font: theme::BODY,
            icon: None,
            icon_size: 18.0,
            indent: 0.0,
            disclosure: None,
            check: None,
            heat: 0.0,
            badges: Vec::new(),
            bar: None,
            trailing: None,
            middle: false,
        }
    }
}

impl Cell {
    pub fn text(text: impl Into<String>) -> Cell {
        Cell { text: text.into(), ..Default::default() }
    }

    pub fn muted(text: impl Into<String>) -> Cell {
        Cell { text: text.into(), tone: Tone::Secondary, ..Default::default() }
    }

    pub fn heat(mut self, share: f32) -> Cell {
        self.heat = share;
        self
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Row {
    /// Identifies the row across refreshes, so the selection stays on it.
    pub id: u64,
    pub height: f64,
    pub selectable: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Delete,
    Return,
    Left,
    Right,
    Space,
}

/// The data behind a table. All methods run on the main thread.
pub trait Source {
    fn len(&self) -> usize;
    fn row(&self, row: usize) -> Row;
    fn cell(&self, row: usize, column: &str) -> Cell;
    /// A figure above the column title and how strongly to tint it.
    fn total(&self, _column: &str) -> Option<(String, f32)> {
        None
    }
    fn menu(&self, _row: usize) -> Option<Menu> {
        None
    }
    fn selected(&self, _rows: &[usize]) {}
    fn sort(&self, _column: &str) {}
    /// The sorted column and whether it's descending.
    fn sorting(&self) -> Option<(String, bool)> {
        None
    }
    /// The disclosure triangle or the checkbox was clicked.
    fn toggle(&self, _row: usize) {}
    /// A click anywhere on the row counts as clicking the checkbox.
    fn toggles_on_click(&self) -> bool {
        false
    }
    fn open(&self, _row: usize) {}
    /// The first cell takes the whole width, for the title above a group of rows.
    fn spans(&self, _row: usize) -> bool {
        false
    }
    fn key(&self, _row: usize, _key: Key) -> bool {
        false
    }
}

// Icons

pub fn file_icon(path: &Path) -> Retained<NSImage> {
    thread_local! {
        static CACHE: RefCell<HashMap<PathBuf, Retained<NSImage>>> = RefCell::new(HashMap::new());
    }
    CACHE.with_borrow_mut(|cache| {
        cache
            .entry(path.to_path_buf())
            .or_insert_with(|| NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&path.to_string_lossy())))
            .clone()
    })
}

/// The icon of an app, or a symbol for programs that have none of their own: Finder shows those as a blank square.
pub fn app_icon(bundle: Option<&Path>, symbol: &'static str) -> Icon {
    match bundle {
        Some(bundle) if has_icon(bundle) => Icon::File(bundle.to_path_buf()),
        _ => Icon::Symbol(symbol, Tone::Secondary),
    }
}

pub fn has_icon(bundle: &Path) -> bool {
    thread_local! {
        static CACHE: RefCell<HashMap<PathBuf, bool>> = RefCell::new(HashMap::new());
    }
    CACHE.with_borrow_mut(|cache| {
        *cache.entry(bundle.to_path_buf()).or_insert_with(|| {
            let Some(info) = NSBundle::bundleWithPath(&NSString::from_str(&bundle.to_string_lossy())).and_then(|b| b.infoDictionary()) else { return true };
            // Bundles without any description, like iPad apps, are left to Finder.
            info.count() == 0 || ["CFBundleIconFile", "CFBundleIconName", "CFBundleIcons"].iter().any(|key| info.objectForKey(&NSString::from_str(key)).is_some())
        })
    })
}

fn cached_symbol(name: &str, size: u32, weight: Weight, tone: Tone) -> Option<Retained<NSImage>> {
    symbol_image(name, size as f64, weight, tone.into())
}

// Cells

pub struct CellIvars {
    cell: RefCell<Cell>,
    align: StdCell<Align>,
    /// What didn't fit; also the tooltip.
    cut: RefCell<String>,
}

const PADDING: f64 = 6.0;
const DISCLOSURE: f64 = 16.0;

define_class!(
    // SAFETY: NSTableCellView may be subclassed; this class doesn't implement Drop.
    #[unsafe(super(NSTableCellView, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CellIvars]
    pub struct CellView;

    unsafe impl NSObjectProtocol for CellView {}

    impl CellView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let selected = self.backgroundStyle() == NSBackgroundStyle::Emphasized;
            let cut = draw_cell(&self.ivars().cell.borrow(), self.bounds().into(), self.ivars().align.get(), selected);
            if *self.ivars().cut.borrow() != cut {
                self.setToolTip((!cut.is_empty()).then(|| NSString::from_str(&cut)).as_deref());
                self.ivars().cut.replace(cut);
            }
        }

        #[unsafe(method(setBackgroundStyle:))]
        fn set_background_style(&self, background: NSBackgroundStyle) {
            let _: () = unsafe { msg_send![super(self), setBackgroundStyle: background] };
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            true
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            let cell = self.ivars().cell.borrow();
            let badges: String = cell.badges.iter().map(|b| format!(", {}", b.text)).collect();
            let detail = if cell.detail.is_empty() { String::new() } else { format!(", {}", cell.detail) };
            Some(NSString::from_str(&format!("{}{badges}{detail}", cell.text)))
        }
    }
);

impl CellView {
    fn new(mtm: MainThreadMarker) -> Retained<CellView> {
        let this = CellView::alloc(mtm).set_ivars(CellIvars { cell: RefCell::default(), align: StdCell::new(Align::Left), cut: RefCell::default() });
        // SAFETY: NSView's designated initializer.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    fn show(&self, cell: Cell, align: Align) {
        self.ivars().align.set(align);
        if *self.ivars().cell.borrow() != cell {
            self.ivars().cell.replace(cell);
            self.setNeedsDisplay(true);
        }
    }
}

/// Returns the texts that had to be shortened.
fn draw_cell(cell: &Cell, bounds: Rect, align: Align, selected: bool) -> String {
    let ink = |tone: Tone| if selected { Tone::Selected } else { tone };
    if cell.heat > 0.0 && !selected {
        Tone::Amber.alpha(cell.heat as f64).ns().setFill();
        NSBezierPath::fillRect(rect(bounds.x, bounds.y, bounds.w, bounds.h).ns());
    }
    let mut x = bounds.x + PADDING + cell.indent;
    if let Some(open) = cell.disclosure {
        if let Some(image) = cached_symbol(if open { "chevron.down" } else { "chevron.right" }, 9, Weight::Semibold, ink(Tone::Secondary)) {
            draw_symbol(&image, rect(x - 2.0, bounds.y, 12.0, bounds.h));
        }
        x += DISCLOSURE;
    }
    if let Some(on) = cell.check {
        let r = rect(x, bounds.y + (bounds.h - 15.0) / 2.0, 15.0, 15.0);
        fill_rounded(r, 4.0, if on { Tone::CyanInk.into() } else { Tone::Primary.alpha(0.13) });
        if !on {
            fill_rounded(r.inset(1.0, 1.0), 3.0, Tone::Window.into());
        } else if let Some(image) = cached_symbol("checkmark", 9, Weight::Bold, Tone::White) {
            draw_symbol(&image, r);
        }
        x += 25.0;
    }
    if let Some(icon) = &cell.icon {
        let r = rect(x, bounds.y, cell.icon_size, bounds.h);
        match icon {
            Icon::File(path) => draw_image(&file_icon(path), r.centered(cell.icon_size), 1.0),
            Icon::Symbol(name, tone) => {
                let size = (cell.icon_size * 0.7).round() as u32;
                if let Some(image) = cached_symbol(name, size, Weight::Regular, ink(*tone)) {
                    draw_symbol(&image, r);
                }
            }
        }
        x += cell.icon_size + 7.0;
    }
    let mut right = bounds.right() - PADDING;
    if let Some((text, tone)) = &cell.trailing {
        let label = style(theme::CAPTION_MEDIUM, ink(*tone)).right();
        let size = label.size(text, 1000.0);
        let w = size.width.min(bounds.w * 0.6) + 1.0;
        draw_text(&label.attributed(text), rect(right - w, bounds.y + (bounds.h - size.height) / 2.0, w, size.height));
        right -= w + 8.0;
    }
    let detail_right = right;
    // Badges sit right after the text; keep room for them.
    let badge_style = |tone: Tone| style(theme::SMALL_BOLD, ink(tone));
    let widths: Vec<f64> = cell.badges.iter().map(|b| badge_style(b.tone).size(&b.text, 1000.0).width + if b.symbol.is_some() { 27.0 } else { 14.0 }).collect();
    let badges: f64 = widths.iter().map(|w| w + 6.0).sum();
    right -= badges;

    let mut text = style(cell.font, ink(cell.tone)).align(align);
    if cell.middle {
        text = text.middle();
    }
    let detail = style(theme::CAPTION, ink(cell.detail_tone)).align(align);
    let size = text.size(&cell.text, 10_000.0);
    let detail = (!cell.detail.is_empty()).then(|| (detail.middle().attributed(&cell.detail), detail.size(&cell.detail, 10_000.0)));
    let bar = if cell.bar.is_some() { 6.0 } else { 0.0 };
    let total = size.height + detail.as_ref().map_or(0.0, |(_, s)| s.height + 1.0) + bar;
    let mut cut = Vec::new();
    if size.width > right - x + 0.5 {
        cut.push(cell.text.as_str());
    }
    let mut y = bounds.y + (bounds.h - total) / 2.0;
    draw_text(&text.attributed(&cell.text), rect(x, y, (right - x).max(0.0), size.height));

    let mut badge_x = x + size.width.min((right - x).max(0.0)) + 7.0;
    for (badge, w) in cell.badges.iter().zip(&widths) {
        let r = rect(badge_x, y + (size.height - 16.0) / 2.0, *w, 16.0);
        fill_rounded(r, 8.0, if selected { Tone::White.alpha(0.22) } else { badge.tone.alpha(0.16) });
        let mut left = r.x + 7.0;
        if let Some(image) = badge.symbol.and_then(|s| cached_symbol(s, 9, Weight::Semibold, ink(badge.tone))) {
            draw_symbol(&image, rect(left - 1.0, r.y, 11.0, r.h));
            left += 13.0;
        }
        let label = badge_style(badge.tone);
        let h = label.size(&badge.text, 1000.0).height;
        draw_text(&label.attributed(&badge.text), rect(left, r.y + (r.h - h) / 2.0, r.right() - left, h));
        badge_x += w + 6.0;
    }
    y += size.height + 1.0;
    if let Some((text, size)) = detail {
        draw_text(&text, rect(x, y, (detail_right - x).max(0.0), size.height));
        y += size.height;
        if size.width > detail_right - x + 0.5 {
            cut.push(cell.detail.as_str());
        }
    }
    if let Some((share, tone)) = cell.bar {
        let w = (bounds.w - 2.0 * PADDING).min(56.0);
        let left = if align == Align::Right { bounds.right() - PADDING - w } else { x };
        draw_bar(rect(left, y + 2.0, w, 3.0), Tone::Primary.alpha(0.09), &[(share, ink(tone).into())]);
    }
    cut.join("\n")
}

// Header

define_class!(
    // SAFETY: NSTableHeaderView may be subclassed; this class has no state of its own.
    #[unsafe(super(NSTableHeaderView, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    pub struct HeaderView;

    unsafe impl NSObjectProtocol for HeaderView {}

    impl HeaderView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.draw();
        }
    }
);

impl HeaderView {
    fn new(mtm: MainThreadMarker, height: f64) -> Retained<HeaderView> {
        let this = HeaderView::alloc(mtm).set_ivars(());
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, height));
        // SAFETY: NSView's designated initializer.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn draw(&self) {
        let bounds: Rect = self.bounds().into();
        Tone::Window.ns_color().setFill();
        NSBezierPath::fillRect(bounds.ns());
        let Some(table) = self.tableView().and_then(|t| t.downcast::<TableView>().ok()) else { return };
        let ivars = table.ivars();
        let source = ivars.source.borrow().clone();
        let sorting = source.as_ref().and_then(|s| s.sorting());
        for (i, column) in table.tableColumns().iter().enumerate() {
            if column.isHidden() {
                continue;
            }
            let r: Rect = self.headerRectOfColumn(i as isize).into();
            let id = column.identifier().to_string();
            let Some(spec) = ivars.columns.borrow().iter().find(|c| c.id == id).map(|c| (c.title.clone(), c.align)) else { continue };
            let total = source.as_ref().and_then(|s| s.total(&id));
            let area = rect(r.x + PADDING, r.y, r.w - 2.0 * PADDING, r.h);
            if let Some((_, heat)) = &total
                && *heat > 0.0
            {
                Tone::Amber.alpha(*heat as f64).ns().setFill();
                NSBezierPath::fillRect(r.ns());
            }
            let sorted = sorting.as_ref().filter(|(c, _)| *c == id).map(|(_, descending)| *descending);
            let title = style(theme::CAPTION_MEDIUM, if sorted.is_some() { Tone::Label } else { Tone::Secondary }).align(spec.1);
            let height = title.size(&spec.0, 1000.0).height;
            let mut y = r.y + (r.h - height) / 2.0;
            if let Some((value, _)) = &total {
                let big = style(font(15, Weight::Medium), Tone::Label).align(spec.1);
                let h = big.size(value, 1000.0).height;
                y = r.y + (r.h - h - height) / 2.0;
                draw_text(&big.attributed(value), rect(area.x, y, area.w, h));
                y += h;
            } else if r.h > 34.0 {
                y = r.bottom() - height - 6.0;
            }
            draw_text(&title.attributed(&spec.0), rect(area.x, y, area.w, height));
            if let Some(descending) = sorted
                && let Some(image) = cached_symbol(if descending { "chevron.down" } else { "chevron.up" }, 8, Weight::Semibold, Tone::Secondary)
            {
                // Above the title when there's a figure, beside it otherwise.
                let mark = if total.is_some() || r.h > 34.0 {
                    rect(r.x, r.y + 1.0, r.w, 7.0)
                } else {
                    let w = title.size(&spec.0, 1000.0).width;
                    if spec.1 == Align::Right { rect(area.right() - w - 14.0, y, 10.0, height) } else { rect(area.x + w + 4.0, y, 10.0, height) }
                };
                draw_symbol(&image, mark);
            }
            Tone::Primary.alpha(0.09).ns().setFill();
            NSBezierPath::fillRect(rect(r.right() - 0.5, r.y + 6.0, 0.5, r.h - 12.0).ns());
        }
        Tone::Primary.alpha(0.12).ns().setFill();
        NSBezierPath::fillRect(rect(bounds.x, bounds.bottom() - 1.0, bounds.w, 1.0).ns());
    }
}

impl Tone {
    fn ns_color(self) -> Retained<NSColor> {
        crate::ui::theme::Color::from(self).ns()
    }
}

// Table

pub struct TableIvars {
    source: RefCell<Option<Rc<dyn Source>>>,
    columns: RefCell<Vec<Column>>,
    /// Row ids and heights as last shown.
    rows: RefCell<Vec<Row>>,
    selected: RefCell<Vec<u64>>,
    /// Set while the selection is restored by code, not by the user.
    restoring: StdCell<bool>,
}

define_class!(
    // SAFETY: NSTableView may be subclassed; this class doesn't implement Drop.
    #[unsafe(super(NSTableView, NSControl, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TableIvars]
    pub struct TableView;

    unsafe impl NSObjectProtocol for TableView {}

    impl TableView {
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.fit();
        }

        #[unsafe(method(frameOfCellAtColumn:row:))]
        fn frame_of_cell(&self, column: NSInteger, row: NSInteger) -> NSRect {
            let mut frame: NSRect = unsafe { msg_send![super(self), frameOfCellAtColumn: column, row: row] };
            if column == 0 && self.ivars().source.borrow().as_ref().is_some_and(|s| s.spans(row as usize)) {
                frame.size.width = (self.bounds().size.width - frame.origin.x).max(frame.size.width);
            }
            frame
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            self.row_menu(event)
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let (row, column) = (self.rowAtPoint(point), self.columnAtPoint(point));
            let source = self.ivars().source.borrow().clone();
            if row >= 0 && column >= 0 && let Some(source) = source {
                let id = self.tableColumns().objectAtIndex(column as usize).identifier().to_string();
                let cell = source.cell(row as usize, &id);
                let x = point.x - self.frameOfCellAtColumn_row(column, row).origin.x - PADDING - cell.indent;
                let on_mark = (cell.disclosure.is_some() || cell.check.is_some()) && (-6.0..DISCLOSURE + 4.0).contains(&x);
                if on_mark || (source.toggles_on_click() && event.clickCount() == 1) {
                    source.toggle(row as usize);
                    return;
                }
            }
            let _: () = unsafe { msg_send![super(self), mouseDown: event] };
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let key = match event.keyCode() {
                51 | 117 => Some(Key::Delete),
                36 | 76 => Some(Key::Return),
                123 => Some(Key::Left),
                124 => Some(Key::Right),
                49 => Some(Key::Space),
                _ => None,
            };
            let row = self.selectedRow();
            let source = self.ivars().source.borrow().clone();
            if row >= 0 && let (Some(key), Some(source)) = (key, source) && source.key(row as usize, key) {
                return;
            }
            let _: () = unsafe { msg_send![super(self), keyDown: event] };
        }

        #[unsafe(method(openRow:))]
        fn open_row(&self, _sender: Option<&NSObject>) {
            let row = self.clickedRow();
            let source = self.ivars().source.borrow().clone();
            if row >= 0 && let Some(source) = source {
                source.open(row as usize);
            }
        }
    }

    unsafe impl NSTableViewDataSource for TableView {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _table: &NSTableView) -> NSInteger {
            self.ivars().rows.borrow().len() as NSInteger
        }
    }

    unsafe impl NSControlTextEditingDelegate for TableView {}

    unsafe impl NSTableViewDelegate for TableView {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for(&self, _table: &NSTableView, column: Option<&NSTableColumn>, row: NSInteger) -> Option<Retained<NSView>> {
            self.cell_view(column, row as usize)
        }

        #[unsafe(method(tableView:heightOfRow:))]
        fn height_of_row(&self, _table: &NSTableView, row: NSInteger) -> f64 {
            self.ivars().rows.borrow().get(row as usize).map_or(24.0, |r| r.height)
        }

        #[unsafe(method(tableView:shouldSelectRow:))]
        fn should_select(&self, _table: &NSTableView, row: NSInteger) -> bool {
            self.ivars().rows.borrow().get(row as usize).is_some_and(|r| r.selectable)
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_changed(&self, _notification: &NSNotification) {
            if self.ivars().restoring.get() {
                return;
            }
            let rows = self.selected_rows();
            let ids = rows.iter().filter_map(|&r| self.ivars().rows.borrow().get(r).map(|r| r.id)).collect();
            self.ivars().selected.replace(ids);
            let source = self.ivars().source.borrow().clone();
            if let Some(source) = source {
                source.selected(&rows);
            }
        }

        #[unsafe(method(tableView:didClickTableColumn:))]
        fn column_clicked(&self, _table: &NSTableView, column: &NSTableColumn) {
            let source = self.ivars().source.borrow().clone();
            if let Some(source) = source {
                source.sort(&column.identifier().to_string());
            }
        }
    }
);

impl TableView {
    /// Gives the first column the width the others leave. macOS does this only while the window is resized.
    fn fit(&self) {
        let columns = self.tableColumns();
        if columns.count() == 1 {
            // Knows about the margins of the sidebar style.
            self.sizeLastColumnToFit();
            return;
        }
        let (Some(scroll), Some(first)) = (self.enclosingScrollView(), columns.firstObject()) else { return };
        let others: f64 = columns.iter().skip(1).filter(|c| !c.isHidden()).map(|c| c.width()).sum();
        // The style's margin sits before the first column or is added to it, and is the same on the right.
        let area = self.rectOfColumn(0);
        let margins = 2.0 * (area.origin.x + area.size.width - first.width()).max(0.0);
        let available = scroll.contentSize().width - margins - others;
        if available > 1.0 && (first.width() - available.max(first.minWidth())).abs() > 1.0 {
            first.setWidth(available.max(first.minWidth()));
        }
    }

    fn row_menu(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
        let row = self.rowAtPoint(self.convertPoint_fromView(event.locationInWindow(), None));
        if row < 0 {
            return None;
        }
        let info = self.ivars().rows.borrow().get(row as usize).copied()?;
        // Like in Finder: a click outside the selection moves the selection there first.
        if info.selectable && !self.isRowSelected(row) {
            self.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row as usize), false);
        }
        let source = self.ivars().source.borrow().clone()?;
        source.menu(row as usize).map(|m| m.menu)
    }

    fn cell_view(&self, column: Option<&NSTableColumn>, row: usize) -> Option<Retained<NSView>> {
        let id = column?.identifier();
        let source = self.ivars().source.borrow().clone()?;
        // SAFETY: no nib is involved; only views given this identifier below come back.
        let reused = unsafe { self.makeViewWithIdentifier_owner(&id, None) }.and_then(|v| v.downcast::<CellView>().ok());
        let view = reused.unwrap_or_else(|| {
            let view = CellView::new(self.mtm());
            view.setIdentifier(Some(&id));
            view
        });
        let name = id.to_string();
        let align = self.ivars().columns.borrow().iter().find(|c| c.id == name).map_or(Align::Left, |c| c.align);
        view.show(source.cell(row, &name), align);
        Some(view.into_super().into_super())
    }

    fn selected_rows(&self) -> Vec<usize> {
        let set = self.selectedRowIndexes();
        (0..self.numberOfRows() as usize).filter(|r| set.containsIndex(*r)).collect()
    }
}

define_class!(
    // SAFETY: NSScrollView may be subclassed; this class doesn't implement Drop.
    #[unsafe(super(NSScrollView, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    struct TableScroll;

    unsafe impl NSObjectProtocol for TableScroll {}

    impl TableScroll {
        /// Runs whenever the visible width changes. The table itself isn't told when its columns are wider than that.
        #[unsafe(method(tile))]
        fn tile(&self) {
            let _: () = unsafe { msg_send![super(self), tile] };
            if let Some(table) = self.documentView().and_then(|v| v.downcast::<TableView>().ok()) {
                table.fit();
            }
        }
    }
);

/// A table in its scroll view.
#[derive(Clone)]
pub struct Table {
    pub scroll: Retained<NSScrollView>,
    pub view: Retained<TableView>,
    name: &'static str,
}

pub struct Options {
    /// Remembers column widths and hidden columns under this name.
    pub name: &'static str,
    pub header: f64,
    pub multiple: bool,
    pub style: NSTableViewStyle,
    /// Columns the user can hide are hidden at first unless listed here.
    pub hidden: &'static [&'static str],
}

impl Default for Options {
    fn default() -> Options {
        Options { name: "", header: 26.0, multiple: false, style: NSTableViewStyle::FullWidth, hidden: &[] }
    }
}

impl Table {
    /// The first column takes the space the others leave.
    pub fn new(mtm: MainThreadMarker, columns: Vec<Column>, options: Options) -> Table {
        let ivars = TableIvars {
            source: RefCell::new(None),
            columns: RefCell::new(Vec::new()),
            rows: RefCell::default(),
            selected: RefCell::default(),
            restoring: StdCell::new(false),
        };
        let this = TableView::alloc(mtm).set_ivars(ivars);
        // SAFETY: NSView's designated initializer.
        let view: Retained<TableView> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        let hidden: Vec<String> = settings::strings(&hidden_key(options.name)).unwrap_or_else(|| options.hidden.iter().map(|s| s.to_string()).collect());
        for spec in &columns {
            let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &NSString::from_str(spec.id));
            column.setTitle(&NSString::from_str(&spec.title));
            column.setWidth(spec.width);
            column.setMinWidth(spec.min);
            column.setResizingMask(NSTableColumnResizingOptions::UserResizingMask | NSTableColumnResizingOptions::AutoresizingMask);
            column.setHidden(hidden.iter().any(|h| h == spec.id));
            view.addTableColumn(&column);
        }
        view.ivars().columns.replace(columns);
        view.setStyle(options.style);
        view.setColumnAutoresizingStyle(NSTableViewColumnAutoresizingStyle::FirstColumnOnlyAutoresizingStyle);
        view.setBackgroundColor(&NSColor::clearColor());
        view.setAllowsMultipleSelection(options.multiple);
        view.setAllowsColumnReordering(false);
        view.setIntercellSpacing(NSSize::new(0.0, 0.0));
        view.setUsesAutomaticRowHeights(false);
        if options.header > 0.0 {
            view.setHeaderView(Some(&HeaderView::new(mtm, options.header)));
        } else {
            view.setHeaderView(None);
        }
        // SAFETY: the table is its own data source and delegate, and implements openRow:.
        unsafe {
            view.setDataSource(Some(ProtocolObject::from_ref(&*view)));
            view.setDelegate(Some(ProtocolObject::from_ref(&*view)));
            view.setTarget(Some(&view));
            view.setDoubleAction(Some(sel!(openRow:)));
        }
        // SAFETY: NSView's designated initializer.
        let scroll: Retained<TableScroll> = unsafe { msg_send![TableScroll::alloc(mtm), initWithFrame: NSRect::ZERO] };
        let scroll = scroll.into_super();
        set_up_scrolling(&scroll);
        scroll.setDocumentView(Some(&view));
        if !options.name.is_empty() {
            view.setAutosaveName(Some(&NSString::from_str(&format!("columns.{}", options.name))));
            view.setAutosaveTableColumns(true);
        }
        Table { scroll, view, name: options.name }
    }

    pub fn set_source(&self, source: Rc<dyn Source>) {
        self.view.ivars().source.replace(Some(source));
        self.update();
    }

    /// Shows the source's current data, keeping the selection on the same items and the scroll position.
    pub fn update(&self) {
        let ivars = self.view.ivars();
        let Some(source) = ivars.source.borrow().clone() else { return };
        let rows: Vec<Row> = (0..source.len()).map(|i| source.row(i)).collect();
        let same_shape = {
            let old = ivars.rows.borrow();
            old.len() == rows.len() && old.iter().zip(&rows).all(|(a, b)| a.height == b.height)
        };
        ivars.rows.replace(rows);
        if same_shape {
            // The usual case, once a second: only what's visible changes, in place.
            let visible = self.view.rowsInRect(self.view.visibleRect());
            let columns = self.view.tableColumns();
            for row in visible.location..(visible.location + visible.length).min(source.len()) {
                for (c, column) in columns.iter().enumerate() {
                    if column.isHidden() {
                        continue;
                    }
                    let Some(view) = self.view.viewAtColumn_row_makeIfNecessary(c as isize, row as isize, false) else { continue };
                    if let Ok(view) = view.downcast::<CellView>() {
                        let align = view.ivars().align.get();
                        view.show(source.cell(row, &column.identifier().to_string()), align);
                    }
                }
            }
        } else {
            ivars.restoring.set(true);
            self.view.reloadData();
            ivars.restoring.set(false);
        }
        self.restore_selection();
        self.view.fit();
        if let Some(header) = self.view.headerView() {
            header.setNeedsDisplay(true);
        }
    }

    /// Selects the same items again. One that is gone (its process ended, its group was closed, a search left it
    /// out) is forgotten and the source told, so that no button acts on something that can't be seen.
    fn restore_selection(&self) {
        let ivars = self.view.ivars();
        let set = NSMutableIndexSet::new();
        let gone = {
            let (rows, mut wanted) = (ivars.rows.borrow(), ivars.selected.borrow_mut());
            let before = wanted.len();
            wanted.retain(|id| rows.iter().position(|r| r.id == *id).inspect(|&i| set.addIndex(i)).is_some());
            wanted.len() < before
        };
        if !self.view.selectedRowIndexes().isEqualToIndexSet(&set) {
            ivars.restoring.set(true);
            self.view.selectRowIndexes_byExtendingSelection(&set, false);
            ivars.restoring.set(false);
        }
        let source = ivars.source.borrow().clone();
        if gone && let Some(source) = source {
            source.selected(&self.view.selected_rows());
        }
    }

    pub fn select(&self, ids: &[u64], scroll: bool) {
        self.view.ivars().selected.replace(ids.to_vec());
        self.restore_selection();
        let row = self.view.selectedRow();
        if scroll && row >= 0 {
            // Away from the edges: a list sorted by CPU keeps moving, and the row would soon be out of sight.
            let (row, shown) = (self.view.rectOfRow(row), self.view.visibleRect());
            let margin = shown.size.height / 3.0;
            let around = NSRect::new(NSPoint::new(shown.origin.x, row.origin.y - margin), NSSize::new(1.0, row.size.height + 2.0 * margin));
            self.view.scrollRectToVisible(around);
        }
    }

    /// Whether a column is on screen or hidden by the user.
    pub fn shows(&self, column: &str) -> bool {
        self.view.tableColumns().iter().any(|c| !c.isHidden() && c.identifier().to_string() == column)
    }

    /// Menu items to show and hide columns; the first column always stays.
    pub fn add_column_items(&self, menu: &Menu) {
        for (i, column) in self.view.tableColumns().iter().enumerate().skip(1) {
            let id = column.identifier().to_string();
            let Some(title) = self.view.ivars().columns.borrow().iter().find(|c| c.id == id).map(|c| c.title.clone()) else { continue };
            let table = self.clone();
            menu.item(&title, move || {
                let column = table.view.tableColumns().objectAtIndex(i);
                column.setHidden(!column.isHidden());
                let hidden: Vec<String> = table.view.tableColumns().iter().filter(|c| c.isHidden()).map(|c| c.identifier().to_string()).collect();
                settings::set_strings(&hidden_key(table.name), &hidden);
                table.view.sizeToFit();
                table.update();
            })
            .checked(!column.isHidden());
        }
    }
}

fn hidden_key(name: &str) -> String {
    format!("{}.{name}", settings::HIDDEN_COLUMNS)
}

/// Which column a table is sorted by and whether from high to low; remembered between launches.
pub struct Sorting {
    key: String,
    current: RefCell<(String, bool)>,
}

impl Sorting {
    pub fn new(table: &str, column: &str, descending: bool) -> Sorting {
        let key = format!("sort.{table}");
        let saved = settings::string(&key).and_then(|s| s.split_once(' ').map(|(c, d)| (c.to_string(), d == "down")));
        Sorting { key, current: RefCell::new(saved.unwrap_or_else(|| (column.into(), descending))) }
    }

    pub fn get(&self) -> (String, bool) {
        self.current.borrow().clone()
    }

    /// A click on a column's title: turns the order around, or starts with the usual one for that column,
    /// A to Z for the ones in `texts` and high to low for figures.
    pub fn click(&self, column: &str, texts: &[&str]) {
        let mut current = self.current.borrow_mut();
        let descending = if current.0 == column { !current.1 } else { !texts.contains(&column) };
        *current = (column.to_string(), descending);
        settings::set_string(&self.key, &format!("{column} {}", if descending { "down" } else { "up" }));
    }

    /// Puts an ordering of two rows into the chosen direction.
    pub fn directed(&self, ordering: std::cmp::Ordering) -> std::cmp::Ordering {
        if self.current.borrow().1 { ordering.reverse() } else { ordering }
    }
}

/// Tint strength for a share of something (0–1), in the steps Task Manager uses.
pub fn heat(share: f64) -> f32 {
    match share {
        s if s >= 0.5 => 0.55,
        s if s >= 0.25 => 0.42,
        s if s >= 0.1 => 0.30,
        s if s >= 0.03 => 0.20,
        s if s >= 0.005 => 0.12,
        _ => 0.035,
    }
}
