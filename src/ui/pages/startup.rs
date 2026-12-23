//! Startup apps: what starts by itself when the Mac starts or the user logs in, and switching it off.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::SystemTime;

use objc2::rc::Retained;
use objc2_app_kit::NSView;

use crate::core::{finds, fold};
use crate::core::launch::{self, Domain, StartupItem, StartupKind};
use crate::i18n::l;
use crate::monitor::processes::descendants;
use crate::monitor::system;
use crate::ui::actions;
use crate::ui::app::{app, background, search_online};
use crate::ui::canvas::{Align, Canvas, Painter, id_of, style};
use crate::ui::control::Menu;
use crate::ui::delegate::Tool;
use crate::ui::layout::Frames;
use crate::ui::parts::{Message, Overlay, Redraw, stack, tools_changed};
use crate::ui::state::Notice;
use crate::ui::table::{Cell, Key, Options, Row, Sorting, Source, Table, app_icon, column, heat};
use crate::ui::theme::{self, Tone};
use crate::ui::window::Page;
use crate::{fmt, t};

pub struct StartupPage {
    view: Retained<Frames>,
    state: Rc<State>,
}

struct State {
    /// None until the first look.
    items: RefCell<Option<Vec<StartupItem>>>,
    /// Which process a background job runs as.
    pids: RefCell<HashMap<String, i32>>,
    /// Indexes into the items, in the order shown.
    rows: RefCell<Vec<usize>>,
    loading: StdCell<bool>,
    sort: Sorting,
    query: RefCell<String>,
    selected: RefCell<Option<String>>,
    redraw: Redraw,
}

thread_local! {
    static CURRENT: RefCell<Weak<State>> = const { RefCell::new(Weak::new()) };
}

fn current() -> Option<Rc<State>> {
    CURRENT.with(|c| c.borrow().upgrade())
}

fn key(item: &StartupItem) -> String {
    match &item.kind {
        StartupKind::LoginItem => format!("login:{}", item.program.as_ref().map_or(item.name.clone(), |p| p.to_string_lossy().into_owned())),
        StartupKind::Job { plist, .. } => plist.to_string_lossy().into_owned(),
    }
}

impl StartupPage {
    pub fn new() -> StartupPage {
        let mtm = app().mtm;
        let columns = vec![
            column("name", l("Ad", "Name"), 280.0, Align::Left),
            column("publisher", l("Yayımcı", "Publisher"), 150.0, Align::Left),
            column("status", l("Durum", "Status"), 82.0, Align::Left),
            column("impact", l("Etkisi", "Impact"), 74.0, Align::Left),
            column("memory", l("Bellek", "Memory"), 78.0, Align::Right),
            column("kind", l("Tür", "Type"), 156.0, Align::Left),
        ];
        let table = Table::new(mtm, columns, Options { name: "startup", header: 28.0, ..Default::default() });
        let state = Rc::new(State {
            items: RefCell::new(None),
            pids: RefCell::default(),
            rows: RefCell::default(),
            loading: StdCell::new(false),
            sort: Sorting::new("startup", "name", false),
            query: RefCell::default(),
            selected: RefCell::new(None),
            redraw: Redraw::default(),
        });
        CURRENT.with(|c| c.replace(Rc::downgrade(&state)));
        table.set_source(state.clone());
        let strip = Canvas::new(mtm);
        strip.set_paint(paint_strip);
        let overlay = Overlay::new(mtm);
        let view = stack(mtm, Some(&strip), &table.scroll, None, Some(&overlay));
        let weak = Rc::downgrade(&state);
        state.redraw.set(move || {
            let Some(state) = weak.upgrade() else { return };
            state.rebuild();
            table.update();
            let query = state.query.borrow();
            overlay.show(if state.items.borrow().is_none() {
                Some(Message::Busy(l("Başlangıç öğeleri okunuyor…", "Reading startup items…").into()))
            } else if state.rows.borrow().is_empty() {
                Some(if query.is_empty() {
                    Message::empty("bolt.slash", l("Kendiliğinden başlayan bir şey yok", "Nothing starts by itself"),
                        l("Oturum açılınca ya da Mac açılınca başlayan üçüncü taraf bir program bulunamadı.", "No third-party program starts at login or when the Mac starts."))
                } else {
                    Message::nothing_found()
                })
            } else {
                None
            });
        });
        StartupPage { view, state }
    }
}

impl Page for StartupPage {
    fn view(&self) -> Retained<NSView> {
        self.view.clone().into_super()
    }

    fn subtitle(&self) -> String {
        let items = self.state.items.borrow();
        let Some(items) = &*items else { return String::new() };
        let on = items.iter().filter(|i| i.enabled).count();
        let all = fmt::items(items.len(), "öğe", "item", "items");
        t!("{all} · {on} etkin", "{all} · {on} enabled")
    }

    fn tools(&self) -> Vec<Tool> {
        let chosen = self.state.chosen();
        let (enabled, state) = (chosen.as_ref().is_none_or(|i| i.enabled), self.state.clone());
        let (title, symbol) = if enabled { (l("Devre dışı bırak", "Disable"), "bolt.slash") } else { (l("Etkinleştir", "Enable"), "bolt") };
        vec![
            Tool::new("toggle", title, symbol, move || {
                if let Some(item) = state.chosen() {
                    set_enabled(item);
                }
            })
            .enabled(chosen.is_some()),
            Tool::new("system", l("Giriş Öğeleri ayarları", "Login Items settings"), "gear", launch::open_login_items_settings),
        ]
    }

    fn search_prompt(&self) -> Option<String> {
        Some(l("Başlangıç öğesi ara", "Search startup items").into())
    }

    fn search(&self, query: &str) {
        self.state.query.replace(fold(query.trim()));
        self.refresh();
    }

    fn sample(&self) {
        self.refresh();
    }

    fn refresh(&self) {
        self.state.redraw.run();
    }

    fn rescan(&self) {
        load();
    }

    fn shown(&self) {
        load();
    }
}

fn load() {
    let Some(state) = current() else { return };
    if state.loading.replace(true) {
        return;
    }
    background(
        || {
            let pids: HashMap<String, i32> = launch::services().into_iter().filter_map(|s| Some((s.label, s.pid?))).collect();
            (launch::startup_items(), pids)
        },
        |_, (items, pids)| {
            if let Some(state) = current() {
                state.loading.set(false);
                state.items.replace(Some(items));
                state.pids.replace(pids);
                state.redraw.run();
                tools_changed();
            }
        },
    );
}

fn set_enabled(item: StartupItem) {
    let on = !item.enabled;
    // Switching a background program off also stops it; a login item's app stays open.
    let stops = matches!(item.kind, StartupKind::Job { .. }) && current().is_some_and(|s| s.pids.borrow().contains_key(&item.label));
    background(
        move || (launch::set_enabled(&item, on), item.name),
        move |app, (result, name)| {
            match result {
                Ok(true) => app.notify(Notice::done(if on {
                    t!("{name} artık kendiliğinden başlayacak.", "{name} will now start by itself.")
                } else if stops {
                    t!("{name} durduruldu ve artık kendiliğinden başlamayacak. İstersen buradan yeniden etkinleştirebilirsin.",
                       "{name} was stopped and won't start by itself any more. You can enable it again here.")
                } else {
                    t!("{name} artık kendiliğinden başlamayacak. İstersen buradan yeniden etkinleştirebilirsin.",
                       "{name} won't start by itself any more. You can enable it again here.")
                })),
                Ok(false) => {}
                Err(why) => app.notify(Notice::failed(t!("{name} değiştirilemedi. {why}", "{name} couldn't be changed. {why}"))),
            }
            load();
        },
    );
}

fn paint_strip(p: &mut Painter) -> f64 {
    let booted = fmt::date_time(SystemTime::now() - system::uptime());
    let right = t!("Son açılış: {booted}", "Last start: {booted}");
    let small = style(theme::CALLOUT, Tone::Secondary);
    let w = small.size(&right, 1000.0).width;
    p.text(16.0, 11.0, p.width - w - 56.0,
        l("Oturum ya da Mac açılınca başlayanlar. Etki, şu an kullandıkları belleğe göredir.",
          "What starts at login or with the Mac. Impact is based on current memory use."), &small);
    p.text(16.0, 11.0, p.width - 32.0, &right, &small.right());
    p.line(0.0, 36.0, p.width);
    37.0
}

fn kind_title(item: &StartupItem) -> &'static str {
    match &item.kind {
        StartupKind::LoginItem => l("Giriş öğesi", "Login item"),
        StartupKind::Job { domain: Domain::User, .. } if item.automatic => l("Arka plan programı", "Background program"),
        StartupKind::Job { domain: Domain::System, .. } if item.automatic => l("Sistem hizmeti", "System service"),
        StartupKind::Job { domain: Domain::User, .. } => l("Arka plan, gerekince", "Background, on demand"),
        StartupKind::Job { domain: Domain::System, .. } => l("Sistem, gerekince", "System, on demand"),
    }
}

fn impact(memory: u64) -> (&'static str, u8) {
    match memory >> 20 {
        0 => (l("Yok", "None"), 0),
        1..=79 => (l("Düşük", "Low"), 1),
        80..=299 => (l("Orta", "Medium"), 2),
        _ => (l("Yüksek", "High"), 3),
    }
}

impl State {
    /// What the item uses now: a job's process with everything that one started, or a login item's app.
    fn memory(&self, item: &StartupItem) -> u64 {
        let app = app();
        let live = app.live.borrow();
        if let Some(&pid) = self.pids.borrow().get(&item.label) {
            let tree = descendants(&live.processes, pid);
            return live.processes.iter().filter(|p| tree.contains(&p.pid)).map(|p| p.memory).sum();
        }
        // An app may also bring a job of its own; that one runs as another user or has its own row.
        let bundle = item.bundle().filter(|_| item.kind == StartupKind::LoginItem);
        live.processes
            .iter()
            .filter(|p| match &bundle {
                Some(bundle) => p.info.bundle.as_ref() == Some(bundle) && p.info.uid == launch::uid(),
                None => item.program.as_ref() == Some(&p.info.path),
            })
            .map(|p| p.memory)
            .sum()
    }

    fn rebuild(&self) {
        let items = self.items.borrow();
        let Some(items) = &*items else { return };
        let query = self.query.borrow();
        let matches = |i: &StartupItem| query.is_empty() || finds(&query, &i.name, &i.label) || i.publisher.as_ref().is_some_and(|p| fold(p).contains(&*query));
        let mut rows: Vec<(usize, u64)> = (0..items.len()).filter(|&i| matches(&items[i])).map(|i| (i, self.memory(&items[i]))).collect();
        let (column, _) = self.sort.get();
        rows.sort_by(|&(a, am), &(b, bm)| {
            let (a, b) = (&items[a], &items[b]);
            let by_name = || fold(&a.name).cmp(&fold(&b.name));
            let ordering = match column.as_str() {
                "publisher" => a.publisher.cmp(&b.publisher),
                "status" => b.enabled.cmp(&a.enabled),
                "impact" | "memory" => am.cmp(&bm),
                "kind" => kind_title(a).cmp(kind_title(b)),
                _ => by_name(),
            };
            self.sort.directed(ordering).then_with(by_name).then_with(|| a.label.cmp(&b.label))
        });
        self.rows.replace(rows.into_iter().map(|r| r.0).collect());
    }

    fn item(&self, row: usize) -> Option<StartupItem> {
        let index = *self.rows.borrow().get(row)?;
        self.items.borrow().as_ref()?.get(index).cloned()
    }

    fn chosen(&self) -> Option<StartupItem> {
        let selected = self.selected.borrow();
        let wanted = selected.as_ref()?;
        self.items.borrow().as_ref()?.iter().find(|i| key(i) == *wanted).cloned()
    }
}

impl Source for State {
    fn len(&self) -> usize {
        self.rows.borrow().len()
    }

    fn row(&self, row: usize) -> Row {
        Row { id: self.item(row).map_or(0, |i| id_of(&key(&i))), height: 38.0, selectable: true }
    }

    fn cell(&self, row: usize, column: &str) -> Cell {
        let Some(item) = self.item(row) else { return Cell::default() };
        let faded = if item.enabled { Tone::Label } else { Tone::Secondary };
        match column {
            "name" => {
                let detail = match &item.program {
                    None => l("Uygulama bulunamadı", "App not found").into(),
                    Some(program) if item.label == item.name => crate::core::tilde(program),
                    Some(_) => item.label.clone(),
                };
                Cell { tone: faded, detail, icon: Some(app_icon(item.bundle().as_deref(), "terminal")), icon_size: 24.0, ..Cell::text(item.name) }
            }
            "publisher" => Cell::muted(item.publisher.unwrap_or_else(|| l("bilinmiyor", "unknown").into())),
            "status" if item.enabled => Cell { tone: Tone::TealInk, ..Cell::text(l("Etkin", "Enabled")) },
            "status" => Cell::muted(l("Devre dışı", "Disabled")),
            "impact" => {
                let (text, level) = impact(self.memory(&item));
                Cell { heat: [0.0, 0.05, 0.2, 0.42][level as usize], tone: if level == 0 { Tone::Secondary } else { Tone::Label }, ..Cell::text(text) }
            }
            "memory" => {
                let memory = self.memory(&item);
                let physical = app().live.borrow().system.memory.physical.max(1);
                if memory == 0 { Cell::muted("—") } else { Cell::text(fmt::memory_mb(memory)).heat(heat(memory as f64 / physical as f64 * 2.0)) }
            }
            _ => Cell::muted(kind_title(&item)),
        }
    }

    fn sorting(&self) -> Option<(String, bool)> {
        Some(self.sort.get())
    }

    fn sort(&self, column: &str) {
        self.sort.click(column, &["name", "publisher", "status", "kind"]);
        self.redraw.run();
    }

    fn selected(&self, rows: &[usize]) {
        let chosen = rows.first().and_then(|&r| self.item(r)).map(|i| key(&i));
        self.selected.replace(chosen);
        tools_changed();
    }

    fn key(&self, row: usize, key: Key) -> bool {
        match (key, self.item(row)) {
            (Key::Space, Some(item)) => set_enabled(item),
            _ => return false,
        }
        true
    }

    fn menu(&self, row: usize) -> Option<Menu> {
        let item = self.item(row)?;
        let menu = Menu::new(app().mtm);
        let target = item.clone();
        menu.item(if item.enabled { l("Devre dışı bırak", "Disable") } else { l("Etkinleştir", "Enable") }, move || set_enabled(target.clone()));
        menu.separator();
        let path = item.bundle().or(item.program.clone()).unwrap_or_default();
        menu.item(l("Dosya konumunu aç", "Open file location"), move || actions::show_file(path.clone())).enabled(item.program.is_some());
        if let StartupKind::Job { plist, .. } = &item.kind {
            let plist = plist.clone();
            menu.item(l("Tanım dosyasını göster", "Show definition file"), move || actions::show_file(plist.clone()));
        }
        menu.item(l("Çevrimiçi ara", "Search online"), move || search_online(&item.name));
        Some(menu)
    }
}
