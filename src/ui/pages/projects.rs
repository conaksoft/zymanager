//! Projects: dependency and build folders in the user's code, with what brings each one back.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2_app_kit::NSView;

use crate::core::caches::Safety;
use crate::core::projects::{self, Artifact};
use crate::core::{fold, tilde};
use crate::i18n::l;
use crate::ui::app::{app, copy_text, reveal};
use crate::ui::canvas::{Align, ButtonKind, Canvas, Painter, id_of, rect, style};
use crate::ui::control::Menu;
use crate::ui::delegate::Tool;
use crate::ui::dialogs::{self, Line};
use crate::ui::layout::Frames;
use crate::ui::pages::access;
use crate::ui::parts::{BAR, BAR_BUTTON, BarAction, Message, Overlay, Redraw, paint_bar, rescan_tool, stack};
use crate::ui::table::{Badge, Cell, Icon, Key, Options, Row, Sorting, Source, Table, column};
use crate::ui::theme::{self, Tone, Weight, font, mono};
use crate::ui::window::Page;
use crate::{fmt, settings, t};

pub struct ProjectsPage {
    view: Retained<Frames>,
    state: Rc<State>,
}

struct State {
    /// Indexes into the found folders, in the order shown.
    rows: RefCell<Vec<usize>>,
    sort: Sorting,
    query: RefCell<String>,
    redraw: Redraw,
}

impl ProjectsPage {
    pub fn new() -> ProjectsPage {
        let mtm = app().mtm;
        let columns = vec![
            column("project", l("Proje", "Project"), 260.0, Align::Left),
            column("folder", l("Klasör", "Folder"), 176.0, Align::Left),
            column("activity", l("Son değişiklik", "Last modified"), 128.0, Align::Left),
            column("restore", l("Geri getirme", "Restore with"), 178.0, Align::Left),
            column("size", l("Boyut", "Size"), 88.0, Align::Right),
        ];
        let table = Table::new(mtm, columns, Options { name: "projects", header: 28.0, ..Default::default() });
        let state = Rc::new(State { rows: RefCell::default(), sort: Sorting::new("projects", "size", true), query: RefCell::default(), redraw: Redraw::default() });
        table.set_source(state.clone());
        let strip = Canvas::new(mtm);
        strip.set_paint(paint_strip);
        let bar = Canvas::new(mtm);
        bar.set_paint(paint_actions);
        let overlay = Overlay::new(mtm);
        let view = stack(mtm, Some(&strip), &table.scroll, Some(&bar), Some(&overlay));
        let (weak, frames) = (Rc::downgrade(&state), view.clone());
        state.redraw.set(move || {
            let Some(state) = weak.upgrade() else { return };
            state.rebuild();
            table.update();
            strip.refresh();
            bar.refresh();
            // The strip grows with the number of folders.
            frames.arrange();
            overlay.show(state.message());
        });
        ProjectsPage { view, state }
    }
}

impl Page for ProjectsPage {
    fn view(&self) -> Retained<NSView> {
        self.view.clone().into_super()
    }

    fn subtitle(&self) -> String {
        let app = app();
        let s = app.storage.projects.borrow();
        if !s.progress.has_results() {
            return l("taranıyor…", "scanning…").into();
        }
        format!("{} · {}", fmt::items(s.artifacts.len(), "klasör", "folder", "folders"), fmt::file_size(s.total()))
    }

    fn tools(&self) -> Vec<Tool> {
        vec![rescan_tool(app().storage.projects.borrow().progress.is_running(), || app().storage.scan_projects())]
    }

    fn search_prompt(&self) -> Option<String> {
        Some(l("Proje veya klasör ara", "Search projects or folders").into())
    }

    fn search(&self, query: &str) {
        self.state.query.replace(fold(query.trim()));
        self.refresh();
    }

    fn refresh(&self) {
        self.state.redraw.run();
    }

    fn rescan(&self) {
        app().storage.scan_projects();
    }
}

pub fn confirm_clean() {
    let lines = app()
        .storage
        .projects
        .borrow()
        .chosen()
        .map(|a| Line { title: format!("{} · {}", a.project_name(), a.kind.title()), subtitle: tilde(&a.path), size: a.size, safety: a.kind.safety(), permanent: false })
        .collect();
    dialogs::cleanup(lines, |to_trash| app().storage.clean_projects(to_trash));
}

// Folders to look in

fn set_roots(change: impl FnOnce(&mut Vec<PathBuf>)) {
    let app = app();
    {
        let mut s = app.storage.projects.borrow_mut();
        change(&mut s.roots);
        projects::set_roots(&s.roots);
    }
    app.storage.scan_projects();
    app.data_changed();
}

fn add_folders() {
    let picked = dialogs::pick(true);
    if picked.is_empty() {
        return;
    }
    // Choosing a folder in the open panel also lets the app read it.
    app().storage.projects.borrow_mut().picked.extend(picked.iter().cloned());
    set_roots(|roots| {
        for folder in picked {
            if !roots.contains(&folder) {
                roots.push(folder);
            }
        }
    });
}

fn paint_strip(p: &mut Painter) -> f64 {
    let app = app();
    let s = app.storage.projects.borrow();
    let (x, right) = (16.0, p.width - 16.0);
    let mut y = 11.0;

    let label = style(theme::CALLOUT_MEDIUM, Tone::Secondary);
    p.symbol(rect(x, y, 18.0, 26.0), "folder.badge.gearshape", 13.0, Weight::Regular, Tone::Secondary);
    let start = x + 26.0 + p.text_run(x + 26.0, y + 5.0, l("Taranan klasörler", "Scanned folders"), &label) + 12.0;
    let add = l("Klasör ekle", "Add folder");
    let edge = right - Painter::button_width(add, Some("plus"));
    p.button(id_of("add folder"), edge, y - 1.0, add, Some("plus"), ButtonKind::Plain, true, add_folders);

    let (mut left, mut blocked) = (start, false);
    for root in &s.roots {
        let name = tilde(root);
        let readable = projects::is_readable(root, app.full_access, &s.picked);
        blocked |= !readable;
        let text = style(theme::CALLOUT, if readable { Tone::Label } else { Tone::Secondary }).middle();
        let lock = if readable { 0.0 } else { 15.0 };
        let w = (text.size(&name, 1000.0).width + 36.0 + lock).min(edge - start - 12.0);
        if left > start && left + w > edge - 12.0 {
            (left, y) = (start, y + 32.0);
        }
        let r = rect(left, y, w, 26.0);
        p.fill(r, 13.0, Tone::Primary.alpha(0.06));
        if !readable {
            p.symbol(rect(r.x + 10.0, y, 11.0, 26.0), "lock.fill", 9.5, Weight::Medium, Tone::AmberInk);
        }
        p.text_in(rect(r.x + 11.0 + lock, y, w - 34.0 - lock, 26.0), &name, &text);
        let (remove, target) = (rect(r.right() - 24.0, y + 1.0, 22.0, 24.0), root.clone());
        let id = id_of(&format!("remove {name}"));
        p.symbol(remove, "xmark.circle.fill", 11.5, Weight::Medium, Tone::Tertiary);
        p.on_hover(id, |p| p.symbol(remove, "xmark.circle.fill", 11.5, Weight::Medium, Tone::Label));
        p.click(id, remove, &t!("{name}: taramadan çıkar", "{name}: remove from scan"), move || set_roots(|roots| roots.retain(|r| *r != target)));
        p.tooltip(l("Taramadan çıkar", "Remove from scan"));
        left += w + 7.0;
    }
    y += 34.0;

    if s.progress.has_results() && !s.artifacts.is_empty() {
        let (days, total) = (s.stale_days, fmt::file_size(s.total()));
        let stale = fmt::file_size(s.stale(days).map(|a| a.size).sum());
        let facts = [
            ("folder.fill", fmt::items(s.artifacts.len(), "klasör", "folder", "folders"), Tone::CyanInk),
            ("internaldrive.fill", t!("{total} toplam", "{total} total"), Tone::CyanInk),
            ("clock", t!("{stale} · {days}+ gündür dokunulmamış", "{stale} · untouched for {days}+ days"), Tone::AmberInk),
        ];
        let mut at = x;
        for (symbol, text, tint) in facts {
            p.symbol(rect(at, y, 14.0, 15.0), symbol, 10.0, Weight::Medium, tint);
            at += 19.0 + p.text_run(at + 19.0, y, &text, &style(theme::CAPTION_MEDIUM, Tone::Label)) + 18.0;
        }
        y += 24.0;
    }
    if blocked {
        y += 2.0;
        y += access::paint_hint(p, x, y, right - x,
            l("Kilitli klasörler taranmıyor. Tam Disk Erişimi verirsen hepsi bir kerede açılır; ya da “Klasör ekle” ile tek tek seç.",
              "Locked folders aren't scanned. Full Disk Access opens them all at once, or pick them one by one with “Add folder”.")) + 12.0;
    }
    p.line(0.0, y, p.width);
    y + 1.0
}

// What to do with them

const DAYS: [i64; 3] = [7, 30, 90];

fn days_title(days: i64) -> String {
    t!("{days} gün", "{days} days")
}

fn paint_actions(p: &mut Painter) -> f64 {
    let app = app();
    let s = app.storage.projects.borrow();
    paint_bar(p);
    let days = s.stale_days;
    let titles: Vec<String> = DAYS.iter().map(|&d| days_title(d)).collect();
    let w = Painter::popup_width(&titles.iter().map(String::as_str).collect::<Vec<_>>());
    p.popup(id_of("days"), rect(16.0, BAR_BUTTON, w, 28.0), &days_title(days), l("Ne kadar süredir dokunulmamış", "Untouched for"), move || {
        let menu = Menu::new(crate::ui::app::app().mtm);
        for d in DAYS {
            menu.item(&days_title(d), move || {
                settings::set_int(settings::STALE_DAYS, d);
                crate::ui::app::app().storage.projects.borrow_mut().stale_days = d;
                crate::ui::app::app().data_changed();
            })
            .checked(d == days);
        }
        menu
    });
    let old: u64 = s.stale(days).map(|a| a.size).sum();
    let size = fmt::file_size(old);
    p.button(id_of("select old"), 24.0 + w, BAR_BUTTON, &t!("Eskileri seç ({size})", "Select old ({size})"), Some("clock"), ButtonKind::Plain, old > 0, move || {
        {
            let app = crate::ui::app::app();
            let mut s = app.storage.projects.borrow_mut();
            let old = s.stale(days).map(|a| a.path.clone()).collect();
            s.selected = old;
        }
        crate::ui::app::app().data_changed();
    });
    p.tooltip(&t!("{days} gündür dokunulmamış projelerin yeniden üretilebilir klasörlerini seçer", "Selects the regenerable folders of projects untouched for {days} days"));

    let (n, size) = s.chosen().fold((0, 0), |(n, size), a| (n + 1, size + a.size));
    let folders = fmt::items(n, "klasör", "folder", "folders");
    BarAction {
        text: if s.cleaning { l("Temizleniyor…", "Cleaning…").into() } else if n == 0 { l("Seçim yok", "Nothing selected").into() } else { format!("{folders} ·") },
        amount: if n == 0 || s.cleaning { String::new() } else { fmt::file_size(size) },
        busy: s.cleaning,
        button: l("Temizle…", "Clean…"),
        symbol: "trash",
        enabled: n > 0,
    }
    .paint(p, confirm_clean);
    BAR
}

// The list

impl State {
    fn message(&self) -> Option<Message> {
        let app = app();
        let s = app.storage.projects.borrow();
        if !s.progress.has_results() {
            Some(Message::Busy(l("Projeler taranıyor…", "Scanning projects…").into()))
        } else if s.artifacts.is_empty() && s.roots.iter().all(|r| !projects::is_readable(r, app.full_access, &s.picked)) {
            Some(Message::empty("lock", l("Klasörler kilitli", "The folders are locked"),
                l("Projelerin olduğu klasörleri görebilmek için bir kez Tam Disk Erişimi ver ya da klasörü elle ekle.", "To see the folders with your projects, give Full Disk Access once or add the folder by hand.")))
        } else if s.artifacts.is_empty() {
            Some(Message::empty("folder", l("Bağımlılık klasörü bulunamadı", "No dependency folders found"),
                l("Taranan klasörlerde node_modules, .dart_tool, Pods gibi yeniden üretilebilir klasör yok.", "The scanned folders contain no regenerable folders such as node_modules, .dart_tool or Pods.")))
        } else if self.rows.borrow().is_empty() {
            Some(Message::nothing_found())
        } else {
            None
        }
    }

    fn rebuild(&self) {
        let app = app();
        let s = app.storage.projects.borrow();
        let query = self.query.borrow();
        let matches = |a: &Artifact| query.is_empty() || fold(&tilde(&a.path)).contains(&*query) || fold(a.kind.title()).contains(&*query);
        let mut rows: Vec<usize> = (0..s.artifacts.len()).filter(|&i| matches(&s.artifacts[i])).collect();
        let (column, _) = self.sort.get();
        rows.sort_by(|&a, &b| {
            let (a, b) = (&s.artifacts[a], &s.artifacts[b]);
            let by_name = || fold(&a.project_name()).cmp(&fold(&b.project_name()));
            let ordering = match column.as_str() {
                "folder" => a.kind.title().cmp(b.kind.title()),
                "activity" => a.last_activity.cmp(&b.last_activity),
                "restore" => a.kind.restore().cmp(b.kind.restore()),
                "size" => a.size.cmp(&b.size),
                _ => by_name(),
            };
            self.sort.directed(ordering).then_with(by_name).then_with(|| a.path.cmp(&b.path))
        });
        self.rows.replace(rows);
    }

    fn with<T>(&self, row: usize, f: impl FnOnce(&Artifact) -> T) -> Option<T> {
        let index = *self.rows.borrow().get(row)?;
        app().storage.projects.borrow().artifacts.get(index).map(f)
    }
}

impl Source for State {
    fn len(&self) -> usize {
        self.rows.borrow().len()
    }

    fn row(&self, row: usize) -> Row {
        Row { id: self.with(row, |a| id_of(&a.path.to_string_lossy())).unwrap_or(0), height: 38.0, selectable: true }
    }

    fn cell(&self, row: usize, column: &str) -> Cell {
        let app = app();
        let s = app.storage.projects.borrow();
        let Some(a) = self.rows.borrow().get(row).and_then(|&i| s.artifacts.get(i)) else { return Cell::default() };
        let tint = a.kind.ecosystem().tint();
        match column {
            "project" => Cell {
                detail: tilde(&a.project),
                font: theme::BODY_MEDIUM,
                check: Some(s.selected.contains(&a.path)),
                icon: Some(Icon::Symbol("folder.fill", tint)),
                icon_size: 20.0,
                ..Cell::text(a.project_name())
            },
            "folder" => {
                let caution = Badge { text: l("Dikkat", "Caution").into(), symbol: Some("exclamationmark.triangle.fill"), tone: Tone::AmberInk };
                Cell {
                    icon: Some(Icon::Symbol(a.kind.symbol(), tint)),
                    icon_size: 16.0,
                    badges: if a.kind.safety() == Safety::Caution { vec![caution] } else { Vec::new() },
                    ..Cell::text(a.kind.title())
                }
            }
            "activity" => {
                let text = a.last_activity.map_or(l("bilinmiyor", "unknown").into(), fmt::relative);
                if a.is_stale(s.stale_days) { Cell { tone: Tone::AmberInk, font: theme::BODY_MEDIUM, ..Cell::text(text) } } else { Cell::muted(text) }
            }
            "restore" => Cell { font: mono(11), ..Cell::muted(a.kind.restore()) },
            _ => {
                let most = s.artifacts.iter().map(|a| a.size).max().unwrap_or(1).max(1);
                Cell { font: font(13, Weight::Semibold), bar: Some((a.size as f64 / most as f64, tint)), ..Cell::text(fmt::file_size(a.size)) }
            }
        }
    }

    fn sorting(&self) -> Option<(String, bool)> {
        Some(self.sort.get())
    }

    fn sort(&self, column: &str) {
        self.sort.click(column, &["project", "folder", "restore", "activity"]);
        self.redraw.run();
    }

    fn toggle(&self, row: usize) {
        let Some(path) = self.with(row, |a| a.path.clone()) else { return };
        let app = app();
        {
            let mut s = app.storage.projects.borrow_mut();
            if !s.selected.remove(&path) {
                s.selected.insert(path);
            }
        }
        app.data_changed();
    }

    fn toggles_on_click(&self) -> bool {
        true
    }

    fn key(&self, row: usize, key: Key) -> bool {
        if key == Key::Space {
            self.toggle(row);
        }
        key == Key::Space
    }

    fn menu(&self, row: usize) -> Option<Menu> {
        let (path, project) = self.with(row, |a| (a.path.clone(), a.project.clone()))?;
        let menu = Menu::new(app().mtm);
        let shown = path.clone();
        menu.item(l("Finder'da göster", "Show in Finder"), move || reveal(&[shown.clone()]));
        menu.item(l("Projeyi Finder'da göster", "Show project in Finder"), move || reveal(&[project.clone()]));
        menu.item(l("Yolu kopyala", "Copy path"), move || copy_text(&path.to_string_lossy()));
        Some(menu)
    }
}
