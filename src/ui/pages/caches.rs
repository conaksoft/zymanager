//! Caches: what each tool family keeps, with a checkbox per item.

use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2_app_kit::NSView;

use crate::core::caches::{Ecosystem, Entry};
use crate::core::{file_name, fold, tilde};
use crate::i18n::l;
use crate::ui::app::{app, reveal};
use crate::ui::canvas::{ButtonKind, Canvas, Painter, Role, id_of, rect, style};
use crate::ui::delegate::Tool;
use crate::ui::dialogs::{self, Line};
use crate::ui::layout::Frames;
use crate::ui::parts::{BAR, BAR_BUTTON, BarAction, Message, Overlay, paint_bar, rescan_tool, safety_chip, stack};
use crate::ui::state::CacheState;
use crate::ui::theme::{self, Tone, Weight, mono, rounded};
use crate::ui::window::Page;
use crate::{fmt, t};

pub struct CachesPage {
    view: Retained<Frames>,
    canvas: Retained<Canvas>,
    bar: Retained<Canvas>,
    overlay: Overlay,
    query: Rc<RefCell<String>>,
}

impl CachesPage {
    pub fn new() -> CachesPage {
        let mtm = app().mtm;
        let query: Rc<RefCell<String>> = Rc::default();
        let (scroll, canvas) = Canvas::scrolling(mtm);
        let shown = query.clone();
        canvas.set_paint(move |p| paint(p, &shown.borrow()));
        let bar = Canvas::new(mtm);
        bar.set_paint(paint_actions);
        let overlay = Overlay::new(mtm);
        let view = stack(mtm, None, &scroll, Some(&bar), Some(&overlay));
        CachesPage { view, canvas, bar, overlay, query }
    }
}

impl Page for CachesPage {
    fn view(&self) -> Retained<NSView> {
        self.view.clone().into_super()
    }

    fn subtitle(&self) -> String {
        let app = app();
        let s = app.storage.caches.borrow();
        if !s.progress.has_results() {
            return l("taranıyor…", "scanning…").into();
        }
        format!("{} · {}", fmt::items(s.entries.len(), "öğe", "item", "items"), fmt::file_size(s.total()))
    }

    fn tools(&self) -> Vec<Tool> {
        vec![rescan_tool(app().storage.caches.borrow().progress.is_running(), || app().storage.scan_caches())]
    }

    fn search_prompt(&self) -> Option<String> {
        Some(l("Önbellek ara", "Search caches").into())
    }

    fn search(&self, query: &str) {
        self.query.replace(fold(query.trim()));
        self.refresh();
    }

    fn refresh(&self) {
        self.canvas.refresh();
        self.bar.refresh();
        let app = app();
        let s = app.storage.caches.borrow();
        let query = self.query.borrow();
        self.overlay.show(if !s.progress.has_results() {
            Some(Message::Busy(l("Önbellekler taranıyor…", "Scanning caches…").into()))
        } else if s.entries.is_empty() {
            Some(Message::empty("checkmark.circle", l("Önbellek bulunamadı", "No caches found"), l("Hiçbir geliştirici önbelleği 1 MB'ı geçmiyor.", "No developer cache is larger than 1 MB.")))
        } else if groups(&s, &query).is_empty() {
            Some(Message::nothing_found())
        } else {
            None
        });
    }

    fn rescan(&self) {
        app().storage.scan_caches();
    }
}

/// Asks before cleaning what's selected.
pub fn confirm_clean() {
    let line = |e: &Entry| Line {
        title: e.item.name.get().into(),
        subtitle: place(e, ", "),
        size: e.size,
        safety: e.item.safety,
        permanent: e.item.command.is_some(),
    };
    let lines = app().storage.caches.borrow().chosen().map(line).collect();
    dialogs::cleanup(lines, |to_trash| app().storage.clean_caches(to_trash));
}

/// Where the files are, or the command that removes them.
fn place(entry: &Entry, separator: &str) -> String {
    if let Some((program, args)) = entry.item.command {
        return format!("{}{} {}", l("Komut: ", "Command: "), file_name(program.as_ref()), args.join(" "));
    }
    let mut places: Vec<String> = entry.paths.iter().map(|p| tilde(p)).collect();
    if entry.at_home == 0 {
        // A link; cleaning it frees nothing on the Mac's own disk.
        places.push(l("başka diskte", "on another disk").into());
    }
    places.join(separator)
}

/// Items matching the search by tool family, the heaviest family first.
fn groups<'a>(s: &'a CacheState, query: &str) -> Vec<(Ecosystem, Vec<&'a Entry>)> {
    let matches = |e: &Entry| query.is_empty() || [e.item.name.get(), e.item.detail.get(), e.item.ecosystem.title()].iter().any(|text| fold(text).contains(query)) || fold(&place(e, " ")).contains(query);
    let mut groups: Vec<(Ecosystem, Vec<&Entry>)> = Ecosystem::ALL
        .iter()
        .map(|eco| (*eco, s.entries.iter().filter(|e| e.item.ecosystem == *eco && matches(e)).collect::<Vec<_>>()))
        .filter(|(_, entries)| !entries.is_empty())
        .collect();
    for (_, entries) in &mut groups {
        entries.sort_by_key(|e| std::cmp::Reverse(e.size));
    }
    groups.sort_by_key(|(_, entries)| std::cmp::Reverse(entries.iter().map(|e| e.size).sum::<u64>()));
    groups
}

fn select(ids: &[&'static str], on: bool) {
    let app = app();
    {
        let mut s = app.storage.caches.borrow_mut();
        for &id in ids {
            if on { s.selected.insert(id); } else { s.selected.remove(id); }
        }
    }
    app.data_changed();
}

fn paint(p: &mut Painter, query: &str) -> f64 {
    let app = app();
    let s = app.storage.caches.borrow();
    let total = s.total();
    let mut y = 20.0;
    for (ecosystem, entries) in groups(&s, query) {
        y += paint_group(p, y, &s, ecosystem, &entries, total) + 14.0;
    }
    y + 6.0
}

fn paint_group(p: &mut Painter, top: f64, s: &CacheState, ecosystem: Ecosystem, entries: &[&Entry], everything: u64) -> f64 {
    let (x, w) = (22.0, p.width - 44.0);
    let card = p.begin_card();
    let size: u64 = entries.iter().map(|e| e.size).sum();
    let ids: Vec<&'static str> = entries.iter().map(|e| e.item.id).collect();
    let all_on = ids.iter().all(|id| s.selected.contains(id));

    // Header
    let header = rect(x, top, w, 56.0);
    let id = id_of(ecosystem.title());
    p.on_hover(id, |p| p.fill(rect(x + 5.0, top + 5.0, w - 10.0, 46.0), 8.0, Tone::Primary.alpha(0.035)));
    p.checkbox(x + 16.0, top + 20.5, all_on);
    p.icon_tile(x + 42.0, top + 13.0, 30.0, ecosystem.symbol(), ecosystem.tint());
    let title = style(theme::HEADLINE, Tone::Label);
    let title_w = p.text_run(x + 84.0, top + 13.0, ecosystem.title(), &title);
    p.text_run(x + 92.0 + title_w, top + 14.5, &fmt::items(entries.len(), "öğe", "item", "items"), &style(theme::CAPTION, Tone::Secondary));
    p.text(x + 84.0, top + 11.0, w - 100.0, &fmt::file_size(size), &style(rounded(15, Weight::Semibold), Tone::Label).right());
    p.bar(rect(x + 84.0, top + 36.0, w - 100.0, 5.0), vec![(size as f64 / everything.max(1) as f64, ecosystem.tint().into())]);
    p.click(id, header, ecosystem.title(), move || select(&ids, !all_on));
    p.role(Role::Check(all_on));
    p.tooltip(if all_on { l("Bu gruptaki seçimi kaldır", "Deselect this group") } else { l("Bu gruptakilerin tümünü seç", "Select everything in this group") });

    let mut y = header.bottom();
    p.line(x + 1.0, y, w - 2.0);
    y += 5.0;
    for (i, entry) in entries.iter().enumerate() {
        if i > 0 {
            p.line(x + 42.0, y, w - 58.0);
        }
        y += paint_entry(p, x, y, w, entry, s.selected.contains(entry.item.id));
    }
    y += 5.0;
    p.end_card(card, rect(x, top, w, y - top));
    y - top
}

fn paint_entry(p: &mut Painter, x: f64, top: f64, w: f64, entry: &Entry, on: bool) -> f64 {
    let item = entry.item;
    let (left, right) = (x + 42.0, x + w - 118.0);
    let text = |p: &mut Painter| {
        let mut y = top + 10.0;
        let name_w = p.text_run(left, y, item.name.get(), &style(theme::CALLOUT_MEDIUM, Tone::Label));
        safety_chip(p, left + name_w + 9.0, y - 1.5, item.safety);
        y += 19.0;
        y += p.text(left, y, right - left, item.detail.get(), &style(theme::CALLOUT, Tone::Secondary).wrap()) + 3.0;
        y += p.text(left, y, right - left, &place(entry, " · "), &style(mono(10), Tone::Secondary).middle());
        y + 10.0 - top
    };
    let h = Painter::height_of(p.width, &text);
    let row = rect(x + 5.0, top + 1.0, w - 10.0, h - 1.0);
    let (id, finder) = (id_of(item.id), id_of(&format!("{} reveal", item.id)));
    if on {
        p.fill(row, 8.0, Tone::Cyan.alpha(0.09));
    }
    let can_reveal = item.command.is_none();
    let magnifier = rect(x + w - 40.0, top + 32.0, 24.0, 22.0);
    // The magnifier lies on the row: hovering either shows both.
    for hovered in [id, finder] {
        p.on_hover(hovered, |p| {
            p.fill(row, 8.0, Tone::Primary.alpha(0.04));
            if can_reveal {
                p.symbol(magnifier, "magnifyingglass", 12.0, Weight::Medium, Tone::Secondary);
            }
        });
    }
    p.checkbox(x + 16.0, top + 10.5, on);
    text(p);
    p.text(right, top + 9.0, x + w - 16.0 - right, &fmt::file_size(entry.size), &style(rounded(15, Weight::Semibold), Tone::Label).right());
    p.click(id, row, item.name.get(), move || select(&[item.id], !on));
    p.role(Role::Check(on));
    if can_reveal {
        let paths = entry.paths.clone();
        p.click(finder, magnifier, l("Finder'da göster", "Show in Finder"), move || reveal(&paths));
        p.tooltip(l("Finder'da göster", "Show in Finder"));
    }
    h
}

fn paint_actions(p: &mut Painter) -> f64 {
    let app = app();
    let s = app.storage.caches.borrow();
    paint_bar(p);
    let used = p.button(id_of("select safe"), 16.0, BAR_BUTTON, l("Güvenlileri seç", "Select safe items"), None, ButtonKind::Plain, s.progress.has_results(), || {
        crate::ui::app::app().storage.caches.borrow_mut().select_safe(false);
        crate::ui::app::app().data_changed();
    });
    p.button(id_of("select none"), 16.0 + used + 8.0, BAR_BUTTON, l("Seçimi kaldır", "Deselect all"), None, ButtonKind::Plain, !s.selected.is_empty(), || {
        crate::ui::app::app().storage.caches.borrow_mut().selected.clear();
        crate::ui::app::app().data_changed();
    });
    let (n, size) = s.chosen().fold((0, 0), |(n, size), e| (n + 1, size + e.size));
    let items = fmt::items(n, "öğe", "item", "items");
    BarAction {
        text: if s.cleaning { l("Temizleniyor…", "Cleaning…").into() } else if n == 0 { l("Seçim yok", "Nothing selected").into() } else { t!("{items} ·", "{items} ·") },
        amount: if n == 0 || s.cleaning { String::new() } else { fmt::file_size(size) },
        busy: s.cleaning,
        button: l("Temizle…", "Clean…"),
        symbol: "trash",
        enabled: n > 0,
    }
    .paint(p, confirm_clean);
    BAR
}
