//! Apps: what's installed, when it was last opened, and uninstalling with what it leaves in ~/Library.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use objc2::rc::Retained;
use objc2_app_kit::{NSTableViewStyle, NSView};

use crate::core::apps::{InstalledApp, Leftover, LeftoverKind, UNUSED_DAYS};
use crate::core::{file_name, finds, fold, tilde};
use crate::i18n::l;
use crate::ui::app::{app, copy_text, open_file, reveal};
use crate::ui::canvas::{Align, ButtonKind, Canvas, Painter, Role, id_of, rect, style};
use crate::ui::control::Menu;
use crate::ui::delegate::Tool;
use crate::ui::dialogs;
use crate::ui::layout::Frames;
use crate::ui::parts::{BAR, BAR_BUTTON, BarAction, Message, Overlay, Redraw, paint_bar, rescan_tool, section_title, split, stack};
use crate::ui::state::{AppsState, open_apps};
use crate::ui::table::{Badge, Cell, Icon, Key, Options, Row, Source, Table, column, file_icon};
use crate::ui::theme::{self, Tone, Weight, mono, rounded};
use crate::ui::window::Page;
use crate::{fmt, settings, t};

const SORT: &str = "sort.apps";

#[derive(Clone, Copy, PartialEq)]
enum Order {
    Size,
    Name,
    LastUsed,
}

impl Order {
    const ALL: [Order; 3] = [Order::Size, Order::Name, Order::LastUsed];

    fn key(self) -> &'static str {
        match self {
            Order::Size => "size",
            Order::Name => "name",
            Order::LastUsed => "lastUsed",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Order::Size => l("Boyut", "Size"),
            Order::Name => l("Ad", "Name"),
            Order::LastUsed => l("Son kullanım", "Last used"),
        }
    }
}

pub struct AppsPage {
    view: Retained<Frames>,
    state: Rc<State>,
}

struct State {
    /// Bundles in the order shown.
    rows: RefCell<Vec<PathBuf>>,
    order: StdCell<Order>,
    only_unused: StdCell<bool>,
    query: RefCell<String>,
    selected: RefCell<Option<PathBuf>>,
    /// Leftovers that go with the app. At first all but the ones that only have the app's name, which may belong
    /// to something else.
    chosen: RefCell<HashMap<PathBuf, HashSet<PathBuf>>>,
    open: RefCell<HashSet<PathBuf>>,
    redraw: Redraw,
}

impl AppsPage {
    pub fn new() -> AppsPage {
        let mtm = app().mtm;
        let saved = settings::string(SORT).and_then(|k| Order::ALL.into_iter().find(|o| o.key() == k));
        let state = Rc::new(State {
            rows: RefCell::default(),
            order: StdCell::new(saved.unwrap_or(Order::Size)),
            only_unused: StdCell::new(false),
            query: RefCell::default(),
            selected: RefCell::new(None),
            chosen: RefCell::default(),
            open: RefCell::new(open_apps()),
            redraw: Redraw::default(),
        });

        let table = Table::new(mtm, vec![column("app", "", 300.0, Align::Left)], Options { header: 0.0, style: NSTableViewStyle::Inset, ..Default::default() });
        table.set_source(state.clone());
        let header = Canvas::new(mtm);
        let shared = state.clone();
        header.set_paint(move |p| paint_header(p, &shared));
        let list_overlay = Overlay::new(mtm);
        let list = stack(mtm, Some(&header), &table.scroll, None, Some(&list_overlay));

        let (scroll, detail) = Canvas::scrolling(mtm);
        let shared = state.clone();
        detail.set_paint(move |p| paint_detail(p, &shared));
        let bar = Canvas::new(mtm);
        let shared = state.clone();
        bar.set_paint(move |p| paint_actions(p, &shared));
        let detail_overlay = Overlay::new(mtm);
        let right = stack(mtm, None, &scroll, Some(&bar), Some(&detail_overlay));
        let view = split(mtm, &list, &right, |w| (w * 0.38).clamp(270.0, 360.0));

        CURRENT.with(|c| c.replace(Rc::downgrade(&state)));
        let weak = Rc::downgrade(&state);
        state.redraw.set(move || {
            let Some(state) = weak.upgrade() else { return };
            state.rebuild();
            // Gone from the results after an uninstall or a new scan: other apps' files count, so it's done anew.
            if let Some(path) = state.selected.borrow().as_ref() {
                app().storage.load_leftovers(path);
            }
            table.update();
            let selected: Vec<u64> = state.selected.borrow().iter().map(|p| id_of(&p.to_string_lossy())).collect();
            table.select(&selected, false);
            header.refresh();
            detail.refresh();
            bar.refresh();
            list_overlay.show(state.list_message());
            let message = state.detail_message();
            scroll.setHidden(message.is_some());
            detail_overlay.show(message);
        });
        AppsPage { view, state }
    }
}

impl Page for AppsPage {
    fn view(&self) -> Retained<NSView> {
        self.view.clone().into_super()
    }

    fn subtitle(&self) -> String {
        let app = app();
        let s = app.storage.apps.borrow();
        if !s.progress.has_results() {
            return l("taranıyor…", "scanning…").into();
        }
        format!("{} · {}", fmt::items(s.apps.len(), "uygulama", "app", "apps"), fmt::file_size(s.total()))
    }

    fn tools(&self) -> Vec<Tool> {
        let state = self.state.clone();
        let title = l("Sırala", "Sort");
        vec![
            Tool::menu("sort", &format!("{title}: {}", state.order.get().title()), "arrow.up.arrow.down", move || {
                let menu = Menu::new(app().mtm);
                for order in Order::ALL {
                    let state = state.clone();
                    let current = state.order.get() == order;
                    menu.item(order.title(), move || {
                        state.order.set(order);
                        settings::set_string(SORT, order.key());
                        app().data_changed();
                    })
                    .checked(current);
                }
                menu
            }),
            rescan_tool(app().storage.apps.borrow().progress.is_running(), || app().storage.scan_apps()),
        ]
    }

    fn search_prompt(&self) -> Option<String> {
        Some(l("Uygulama ara", "Search apps").into())
    }

    fn search(&self, query: &str) {
        self.state.query.replace(fold(query.trim()));
        self.refresh();
    }

    fn refresh(&self) {
        self.state.redraw.run();
    }

    fn rescan(&self) {
        app().storage.scan_apps();
    }

    fn shown(&self) {
        self.refresh();
    }
}

thread_local! {
    static CURRENT: RefCell<Weak<State>> = const { RefCell::new(Weak::new()) };
}

/// Selects an app by name, and asks about uninstalling it if wanted. For the built-in tour.
#[cfg(debug_assertions)]
pub fn open(name: &str, ask: bool) {
    let Some(state) = CURRENT.with(|c| c.borrow().upgrade()) else { return };
    let path = app().storage.apps.borrow().apps.iter().find(|a| a.name.eq_ignore_ascii_case(name)).map(|a| a.path.clone());
    if ask { state.confirm_uninstall() } else { state.select(path) }
}

/// What the uninstall question is about: the app and its selected leftovers. For the built-in tour's safety check.
#[cfg(debug_assertions)]
pub fn chosen() -> Vec<PathBuf> {
    let app = app();
    let s = app.storage.apps.borrow();
    let Some(state) = CURRENT.with(|c| c.borrow().upgrade()) else { return Vec::new() };
    let leftovers = state.leftovers(&s).1.into_iter().map(|l| l.path.clone());
    state.current(&s).map(|a| a.path.clone()).into_iter().chain(leftovers).collect()
}

fn last_used(a: &InstalledApp) -> String {
    // Spotlight's date is approximate, so the text says so.
    a.last_used.map_or(l("son kullanım bilinmiyor", "last use unknown").into(), |d| format!("≈ {}", fmt::relative(d)))
}

fn total(leftovers: &[&Leftover]) -> u64 {
    leftovers.iter().map(|l| l.size).sum()
}

impl State {
    fn list_message(&self) -> Option<Message> {
        let app = app();
        let s = app.storage.apps.borrow();
        if !s.progress.has_results() {
            Some(Message::Busy(l("Uygulamalar taranıyor…", "Scanning apps…").into()))
        } else if s.apps.is_empty() {
            Some(Message::empty("square.grid.2x2", l("Uygulama bulunamadı", "No apps found"),
                l("/Applications ve ~/Applications içinde üçüncü taraf uygulama yok.", "There are no third-party apps in /Applications or ~/Applications.")))
        } else if !self.rows.borrow().is_empty() {
            None
        } else if self.query.borrow().is_empty() {
            Some(Message::empty("checkmark.circle", l("Aday yok", "No candidates"),
                &t!("Her uygulama son {UNUSED_DAYS} gün içinde açılmış.", "Every app was opened in the last {UNUSED_DAYS} days.")))
        } else {
            Some(Message::nothing_found())
        }
    }

    fn detail_message(&self) -> Option<Message> {
        let app = app();
        let s = app.storage.apps.borrow();
        match self.current(&s) {
            Some(a) if s.uninstalling.as_ref() == Some(&a.path) => {
                let name = &a.name;
                Some(Message::Busy(if self.open.borrow().contains(&a.path) {
                    t!("{name} kaldırılıyor… Önce kapanması bekleniyor.", "Uninstalling {name}… Waiting for it to quit first.")
                } else {
                    t!("{name} kaldırılıyor…", "Uninstalling {name}…")
                }))
            }
            Some(_) => None,
            None if !s.progress.has_results() => Some(Message::empty("square.grid.2x2", "", "")),
            None => Some(Message::empty("square.grid.2x2", l("Bir uygulama seç", "Select an app"),
                l("Boyutunu ve ~/Library'de bıraktığı dosyaları gör; istersen tek adımda kaldır.",
                  "See its size and the files it left in ~/Library, and uninstall it in one step if you want."))),
        }
    }

    fn current<'a>(&self, s: &'a AppsState) -> Option<&'a InstalledApp> {
        s.find(self.selected.borrow().as_ref()?)
    }

    fn is_open(&self, a: &InstalledApp) -> bool {
        self.open.borrow().contains(&a.path)
    }

    fn rebuild(&self) {
        self.open.replace(open_apps());
        let app = app();
        let s = app.storage.apps.borrow();
        let query = self.query.borrow();
        let open = self.open.borrow();
        let matches = |a: &&InstalledApp| {
            (!self.only_unused.get() || (a.is_unused() && !open.contains(&a.path)))
                && (query.is_empty() || finds(&query, &a.name, a.bundle_id.as_deref().unwrap_or("")))
        };
        let mut rows: Vec<&InstalledApp> = s.apps.iter().filter(matches).collect();
        rows.sort_by(|a, b| {
            let by_name = || fold(&a.name).cmp(&fold(&b.name));
            match self.order.get() {
                Order::Size => b.size.cmp(&a.size).then_with(by_name),
                Order::Name => by_name(),
                // The longest unused first; without a date at the end.
                Order::LastUsed => (a.last_used.is_none(), a.last_used).cmp(&(b.last_used.is_none(), b.last_used)).then_with(by_name),
            }
        });
        self.rows.replace(rows.into_iter().map(|a| a.path.clone()).collect());
        drop(query);
        let selected = self.selected.borrow().clone();
        if let Some(path) = selected {
            if s.progress.has_results() && s.find(&path).is_none() {
                self.selected.replace(None);
            }
            if let Some(found) = s.leftovers.get(&path) {
                self.chosen.borrow_mut().entry(path).or_insert_with(|| found.iter().filter(|l| !l.by_name).map(|l| l.path.clone()).collect());
            }
        }
    }

    /// The selected app's leftovers and the ones among them that go with it.
    fn leftovers<'a>(&self, s: &'a AppsState) -> (Vec<&'a Leftover>, Vec<&'a Leftover>) {
        let Some(a) = self.current(s) else { return Default::default() };
        let all: Vec<&Leftover> = s.leftovers.get(&a.path).into_iter().flatten().collect();
        let chosen = self.chosen.borrow();
        let on = all.iter().copied().filter(|l| chosen.get(&a.path).map_or(!l.by_name, |c| c.contains(&l.path))).collect();
        (all, on)
    }

    fn choose(&self, paths: &[PathBuf], on: bool) {
        let Some(app) = self.selected.borrow().clone() else { return };
        {
            let mut chosen = self.chosen.borrow_mut();
            let set = chosen.entry(app).or_default();
            for path in paths {
                if on { set.insert(path.clone()); } else { set.remove(path); }
            }
        }
        self.redraw.run();
    }

    fn select(&self, path: Option<PathBuf>) {
        self.selected.replace(path);
        self.redraw.run();
    }

    fn confirm_uninstall(&self) {
        let app = app();
        let s = app.storage.apps.borrow();
        let Some(a) = self.current(&s).filter(|a| s.uninstalling.is_none() && !s.searching.contains(&a.path)) else { return };
        let (target, leftovers): (InstalledApp, Vec<Leftover>) = (a.clone(), self.leftovers(&s).1.into_iter().cloned().collect());
        let running = self.is_open(a);
        drop(s);
        let (job, files) = (target.clone(), leftovers.clone());
        dialogs::uninstall(target, leftovers, running, move |to_trash| crate::ui::app::app().storage.uninstall(job.clone(), files.clone(), to_trash));
    }
}

// The list

impl Source for State {
    fn len(&self) -> usize {
        self.rows.borrow().len()
    }

    fn row(&self, row: usize) -> Row {
        Row { id: self.rows.borrow().get(row).map_or(0, |p| id_of(&p.to_string_lossy())), height: 50.0, selectable: true }
    }

    fn cell(&self, row: usize, _column: &str) -> Cell {
        let app = app();
        let s = app.storage.apps.borrow();
        let Some(a) = self.rows.borrow().get(row).and_then(|p| s.find(p)) else { return Cell::default() };
        let open = self.is_open(a);
        let unused = a.is_unused() && !open;
        let mut badges = Vec::new();
        if open {
            badges.push(Badge { text: l("Açık", "Open").into(), symbol: None, tone: Tone::TealInk });
        }
        let used = (!open).then(|| last_used(a));
        Cell {
            detail: a.version.iter().cloned().chain(used).collect::<Vec<_>>().join(" · "),
            detail_tone: if unused { Tone::AmberInk } else { Tone::Secondary },
            font: theme::BODY_MEDIUM,
            icon: Some(Icon::File(a.path.clone())),
            icon_size: 32.0,
            badges,
            trailing: Some((fmt::file_size(a.size), Tone::Label)),
            ..Cell::text(a.name.clone())
        }
    }

    fn selected(&self, rows: &[usize]) {
        let path = rows.first().and_then(|&r| self.rows.borrow().get(r).cloned());
        // A search that leaves the app out of the list doesn't close its details.
        let left_out = self.selected.borrow().as_ref().is_some_and(|s| !self.rows.borrow().contains(s));
        if path.is_some() || !left_out {
            self.select(path);
        }
    }

    fn key(&self, _row: usize, key: Key) -> bool {
        if key == Key::Delete {
            self.confirm_uninstall();
        }
        key == Key::Delete
    }

    fn menu(&self, row: usize) -> Option<Menu> {
        let path = self.rows.borrow().get(row).cloned()?;
        let id = app().storage.apps.borrow().find(&path).and_then(|a| a.bundle_id.clone());
        let menu = Menu::new(app().mtm);
        let (shown, copied) = (path.clone(), path.clone());
        menu.item(l("Aç", "Open"), move || open_file(&path));
        menu.item(l("Finder'da göster", "Show in Finder"), move || reveal(&[shown.clone()]));
        menu.separator();
        menu.item(l("Yolu kopyala", "Copy path"), move || copy_text(&copied.to_string_lossy()));
        if let Some(id) = id {
            menu.item(l("Paket kimliğini kopyala", "Copy bundle ID"), move || copy_text(&id));
        }
        Some(menu)
    }
}

fn paint_header(p: &mut Painter, state: &Rc<State>) -> f64 {
    let app = app();
    let s = app.storage.apps.borrow();
    let shared = state.clone();
    p.segments(id_of("filter"), 12.0, 9.0, &[l("Tümü", "All"), &t!("{UNUSED_DAYS}+ gün", "{UNUSED_DAYS}+ days")], state.only_unused.get() as usize, move |i| {
        shared.only_unused.set(i == 1);
        shared.redraw.run();
    });
    p.tooltip(&t!("Yalnızca {UNUSED_DAYS} gündür açılmamış uygulamaları göster", "Show only apps not opened in {UNUSED_DAYS} days"));
    let unused = s.unused();
    if s.progress.has_results() && !unused.is_empty() {
        let n = fmt::items(unused.len(), "aday", "candidate", "candidates");
        let text = format!("{n} · {}", fmt::file_size(unused.iter().map(|a| a.size).sum()));
        let label = style(theme::CAPTION_MEDIUM, Tone::AmberInk);
        let w = label.size(&text, 1000.0).width;
        p.text_run(p.width - 14.0 - w, 14.0, &text, &label);
        p.symbol(rect(p.width - 32.0 - w, 14.0, 14.0, 14.0), "clock", 10.0, Weight::Medium, Tone::AmberInk);
    }
    p.line(0.0, 41.0, p.width);
    42.0
}

// The app

const M: f64 = 22.0;

fn paint_detail(p: &mut Painter, state: &Rc<State>) -> f64 {
    let app = app();
    let s = app.storage.apps.borrow();
    let Some(a) = state.current(&s) else { return 0.0 };
    let w = p.width - 2.0 * M;
    let open = state.is_open(a);
    let mut y = M;
    y += identity(p, y, w, a, open) + 16.0;

    if a.is_unused() && !open {
        let when = a.last_used.map(fmt::relative).unwrap_or_default();
        y += note(p, y, w, &t!("Spotlight'a göre yaklaşık {when} açılmış. Kullanmıyorsan kaldırma adayı olabilir; kullanıyorsan bu uyarıyı yok sayabilirsin.",
                               "Spotlight says it was last opened about {when}. If you don't use it, it may be worth uninstalling; if you do, you can ignore this.")) + 14.0;
    }

    let searching = !s.leftovers.contains_key(&a.path);
    let (all, on) = state.leftovers(&s);
    let found = if searching { ("…".to_string(), l("aranıyor", "searching").to_string()) } else {
        let (items, n) = (fmt::items(all.len(), "öğe", "item", "items"), on.len());
        (fmt::file_size(total(&all)), t!("{items} · {n} seçili", "{items} · {n} selected"))
    };
    let place = a.path.parent().map(tilde).unwrap_or_default();
    let figures = [
        ("shippingbox.fill", l("Uygulama", "App"), fmt::file_size(a.size), place, Tone::VioletInk),
        ("tray.full.fill", l("Kalıntılar", "Leftovers"), found.0, found.1, Tone::CyanInk),
        ("sparkles", l("Açılacak alan", "Space to free"), fmt::file_size(a.size + total(&on)), l("uygulama + kalıntılar", "app + leftovers").into(), Tone::TealInk),
    ];
    let tile = (w - 24.0) / 3.0;
    for (i, (symbol, title, value, detail, tint)) in figures.into_iter().enumerate() {
        let r = rect(M + i as f64 * (tile + 12.0), y, tile, 98.0);
        let card = p.begin_card();
        p.icon_tile(r.x + 13.0, y + 12.0, 24.0, symbol, tint);
        p.text(r.x + 45.0, y + 17.0, tile - 56.0, title, &style(theme::CALLOUT_MEDIUM, Tone::Secondary));
        p.text(r.x + 13.0, y + 43.0, tile - 26.0, &value, &style(rounded(20, Weight::Semibold), Tone::Label));
        p.text(r.x + 13.0, y + 72.0, tile - 26.0, &detail, &style(theme::CAPTION, Tone::Secondary).middle());
        p.end_card(card, r);
    }
    y += 98.0 + 20.0;

    y += section_title(p, M, y, w, l("Kalıntı dosyalar", "Leftover files"),
        l("~/Library altında bu uygulamaya ait klasörler. Seçtiklerin uygulamayla birlikte kaldırılır.", "Folders in ~/Library that belong to this app. The ones you select are removed along with it.")) + 10.0;
    if searching || all.is_empty() {
        let card = p.begin_card();
        let icon = rect(M + 14.0, y + 14.0, 16.0, 16.0);
        let copy = s.apps.iter().find(|other| other.path != a.path && a.id().is_some() && other.id() == a.id());
        let text = if searching {
            p.spinner(icon.x, icon.y, false);
            l("Kalıntı dosyalar aranıyor…", "Looking for leftover files…").to_string()
        } else if let Some(copy) = copy {
            p.symbol(icon, "info.circle", 13.0, Weight::Medium, Tone::CyanInk);
            let path = tilde(&copy.path);
            t!("Bu uygulamanın bir kopyası daha yüklü: {path}. Dosyaları ortak olduğu için burada listelenmiyor.",
               "Another copy of this app is installed: {path}. They share their files, so these aren't listed here.")
        } else {
            p.symbol(icon, "checkmark.circle", 13.0, Weight::Medium, Tone::TealInk);
            l("Kalıntı bulunamadı. Kaldırınca yalnızca uygulama paketi Çöp Kutusu'na gider.", "No leftovers found. Uninstalling moves only the app bundle to the Trash.").to_string()
        };
        let h = p.text(M + 38.0, y + 14.0, w - 52.0, &text, &style(theme::CALLOUT, Tone::Secondary).wrap()) + 28.0;
        p.end_card(card, rect(M, y, w, h));
        y += h + 14.0;
    }
    for (kind, items) in groups(&all) {
        y += paint_group(p, y, w, state, kind, &items, &on) + 12.0;
    }
    y += 4.0;
    y += p.text(M, y, w,
        l("Son kullanım tarihi Spotlight kayıtlarına dayanır ve yaklaşıktır. Kalıntılar yalnızca ~/Library altında aranır; sistem genelindeki (ör. /Library) dosyalar listelenmez.",
          "Last-used dates come from Spotlight and are approximate. Leftovers are only searched for in ~/Library; system-wide files (e.g. in /Library) aren't listed."),
        &style(theme::CAPTION, Tone::Secondary).wrap());
    y + M
}

fn identity(p: &mut Painter, top: f64, w: f64, a: &InstalledApp, open: bool) -> f64 {
    const ICON: f64 = 72.0;
    p.image(rect(M - 4.0, top - 4.0, ICON + 8.0, ICON + 8.0), file_icon(&a.path));
    let show = l("Finder'da göster", "Show in Finder");
    let bw = Painter::button_width(show, Some("magnifyingglass"));
    let path = a.path.clone();
    p.button(id_of("reveal app"), M + w - bw, top, show, Some("magnifyingglass"), ButtonKind::Plain, true, move || reveal(&[path.clone()]));

    let (x, room) = (M + ICON + 16.0, w - ICON - 28.0 - bw);
    let title = style(rounded(21, Weight::Bold), Tone::Label);
    let size = title.size(&a.name, 10_000.0);
    p.text(x, top, room, &a.name, &title);
    let mut y = top + size.height + 4.0;
    let mut at = x;
    if let Some(version) = &a.version {
        at += p.text_run(x, y + 1.0, &t!("Sürüm {version}", "Version {version}"), &style(theme::CALLOUT, Tone::Secondary)) + 9.0;
    }
    if a.app_store {
        at += p.chip(at, y, "App Store", Some("bag.fill"), Tone::CyanInk, theme::SMALL_BOLD) + 6.0;
    }
    if open {
        p.chip(at, y, l("Açık", "Open"), Some("circle.fill"), Tone::TealInk, theme::SMALL_BOLD);
    }
    y += 22.0;
    let lines = style(mono(11), Tone::Secondary).middle();
    for line in a.bundle_id.iter().cloned().chain([tilde(&a.path)]) {
        y += p.text(x, y, w - ICON - 16.0, &line, &lines) + 3.0;
    }
    (y - top).max(ICON)
}

fn note(p: &mut Painter, y: f64, w: f64, text: &str) -> f64 {
    let card = p.begin_card();
    p.symbol(rect(M + 12.0, y + 10.0, 16.0, 16.0), "clock.fill", 12.5, Weight::Medium, Tone::AmberInk);
    let h = p.text(M + 37.0, y + 10.0, w - 50.0, text, &style(theme::CALLOUT, Tone::AmberInk).wrap()) + 20.0;
    p.end_card_tinted(card, rect(M, y, w, h), Tone::Amber.alpha(0.10), Tone::Amber.alpha(0.25));
    h
}

/// By kind, the heaviest first.
fn groups<'a>(leftovers: &[&'a Leftover]) -> Vec<(LeftoverKind, Vec<&'a Leftover>)> {
    let mut by_kind: HashMap<LeftoverKind, Vec<&Leftover>> = HashMap::new();
    for l in leftovers {
        by_kind.entry(l.kind).or_default().push(l);
    }
    let mut groups: Vec<_> = by_kind.into_iter().collect();
    for (_, items) in &mut groups {
        items.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    }
    groups.sort_by_key(|(kind, items)| (std::cmp::Reverse(total(items)), *kind));
    groups
}

fn paint_group(p: &mut Painter, top: f64, w: f64, state: &Rc<State>, kind: LeftoverKind, items: &[&Leftover], on: &[&Leftover]) -> f64 {
    let card = p.begin_card();
    let is_on = |l: &Leftover| on.iter().any(|o| o.path == l.path);
    let all_on = items.iter().all(|l| is_on(l));
    let data = kind.is_user_data();
    let text_w = w - 84.0 - 96.0;
    let mut y = top + 11.0;
    p.icon_tile(M + 42.0, y, 28.0, kind.symbol(), if data { Tone::AmberInk } else { Tone::CyanInk });
    let h = p.text(M + 82.0, y - 1.0, text_w, kind.title(), &style(theme::HEADLINE, Tone::Label));
    let (text, tone) = if data {
        (l("Ayarlar, profiller ve oturumlar burada. Silersen uygulamayı sonra yeniden kurduğunda bunlar geri gelmez.",
           "Settings, profiles and sessions live here. If you delete them, they won't come back when you reinstall the app later.").to_string(), Tone::AmberInk)
    } else {
        (fmt::items(items.len(), "öğe", "item", "items"), Tone::Secondary)
    };
    let text_h = h + 1.0 + p.text(M + 82.0, y + h, text_w, &text, &style(theme::CAPTION, tone).wrap());
    let header = rect(M, top, w, text_h.max(28.0) + 22.0);
    p.checkbox(M + 16.0, header.y + (header.h - 15.0) / 2.0, all_on);
    p.text_in(rect(M + w - 110.0, top, 94.0, header.h), &fmt::file_size(total(items)), &style(rounded(15, Weight::Semibold), Tone::Label).right());
    let id = id_of(&format!("leftovers {}", kind.symbol()));
    p.on_hover(id, |p| p.fill(header.inset(5.0, 5.0), 8.0, Tone::Primary.alpha(0.035)));
    let (shared, paths) = (state.clone(), items.iter().map(|l| l.path.clone()).collect::<Vec<_>>());
    p.click(id, header, kind.title(), move || shared.choose(&paths, !all_on));
    p.role(Role::Check(all_on));

    y = header.bottom();
    p.line(M + 1.0, y, w - 2.0);
    y += 4.0;
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            p.line(M + 42.0, y, w - 58.0);
        }
        paint_leftover(p, y, w, state, item, is_on(item));
        y += 43.0;
    }
    y += 4.0;
    let r = rect(M, top, w, y - top);
    if data { p.end_card_tinted(card, r, Tone::Primary.alpha(0.035), Tone::Amber.alpha(0.3)) } else { p.end_card(card, r) }
    r.h
}

fn paint_leftover(p: &mut Painter, y: f64, w: f64, state: &Rc<State>, item: &Leftover, on: bool) {
    let row = rect(M + 5.0, y + 1.0, w - 10.0, 41.0);
    let path = item.path.to_string_lossy();
    let (id, finder) = (id_of(&path), id_of(&format!("{path} reveal")));
    let magnifier = rect(M + w - 124.0, y + 10.0, 24.0, 23.0);
    if on {
        p.fill(row, 8.0, Tone::Cyan.alpha(0.08));
    }
    for hovered in [id, finder] {
        p.on_hover(hovered, |p| {
            p.fill(row, 8.0, Tone::Primary.alpha(0.04));
            p.symbol(magnifier, "magnifyingglass", 12.0, Weight::Medium, Tone::Secondary);
        });
    }
    p.checkbox(M + 16.0, y + 14.0, on);
    let (left, room) = (M + 42.0, w - 172.0);
    let name = file_name(&item.path);
    let label = style(theme::CALLOUT_MEDIUM, Tone::Label).middle();
    p.text(left, y + 6.0, room - if item.by_name { 104.0 } else { 0.0 }, &name, &label);
    if item.by_name {
        let at = left + label.size(&name, 1000.0).width.min(room - 104.0) + 8.0;
        p.chip(at, y + 5.0, l("ada göre eşleşti", "matched by name"), None, Tone::Secondary, theme::font(10, Weight::Medium));
    }
    p.text(left, y + 23.0, room, &item.path.parent().map(tilde).unwrap_or_default(), &style(mono(10), Tone::Secondary).middle());
    p.text_in(rect(M + w - 96.0, y, 80.0, 43.0), &fmt::file_size(item.size), &style(theme::CALLOUT_BOLD, Tone::Label).right());
    let (shared, target) = (state.clone(), item.path.clone());
    p.click(id, row, &name, move || shared.choose(&[target.clone()], !on));
    p.role(Role::Check(on));
    if item.by_name {
        p.tooltip(l("Bu klasör paket kimliğiyle değil, uygulamanın adıyla eşleşti; başka bir şeye ait olabilir.", "This folder matched the app's name, not its bundle ID, so it may belong to something else."));
    }
    let target = item.path.clone();
    p.click(finder, magnifier, l("Finder'da göster", "Show in Finder"), move || reveal(&[target.clone()]));
    p.tooltip(l("Finder'da göster", "Show in Finder"));
}

fn paint_actions(p: &mut Painter, state: &Rc<State>) -> f64 {
    let app = app();
    let s = app.storage.apps.borrow();
    paint_bar(p);
    let Some(a) = state.current(&s) else { return BAR };
    let (all, on) = state.leftovers(&s);
    let all_on = !all.is_empty() && on.len() == all.len();
    let title = if all_on { l("Kalıntı seçimini kaldır", "Deselect leftovers") } else { l("Tüm kalıntıları seç", "Select all leftovers") };
    let (shared, paths) = (state.clone(), all.iter().map(|l| l.path.clone()).collect::<Vec<_>>());
    p.button(id_of("all leftovers"), 16.0, BAR_BUTTON, title, None, ButtonKind::Plain, !all.is_empty(), move || shared.choose(&paths, !all_on));
    let shared = state.clone();
    BarAction {
        text: l("Toplam", "Total").into(),
        amount: fmt::file_size(a.size + total(&on)),
        busy: s.uninstalling.is_some(),
        button: l("Kaldır…", "Uninstall…"),
        symbol: "trash",
        enabled: s.uninstalling.is_none() && s.leftovers.contains_key(&a.path),
    }
    .paint(p, move || shared.confirm_uninstall());
    BAR
}
