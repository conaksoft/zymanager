//! Processes: apps, background processes and macOS's own, grouped and coloured by how much they use.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::HashSet;
use std::hash::Hash;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2_app_kit::NSView;

use crate::core::launch::uid;
use crate::core::{file_name, fold};
use crate::i18n::l;
use crate::monitor::groups::{Group, Load, Section, display_name};
use crate::monitor::processes::{Process, State as ProcessState};
use crate::monitor::system::System;
use crate::ui::actions::Target;
use crate::ui::app::{app, search_online};
use crate::ui::canvas::Align;
use crate::ui::control::Menu;
use crate::ui::delegate::Tool;
use crate::ui::layout::Frames;
use crate::ui::parts::{Message, Overlay, Redraw, stack, tools_changed};
use crate::ui::state::Live;
use crate::ui::table::{Badge, Cell, Icon, Key, Options, Row, Sorting, Source, Table, app_icon, column, has_icon, heat};
use crate::ui::theme::{Tone, Weight, font};
use crate::ui::window::{Page, PageId};
use crate::ui::{actions, dialogs, pages};
use crate::{fmt, settings};

pub struct ProcessesPage {
    view: Retained<Frames>,
    table: Table,
    state: Rc<State>,
}

struct State {
    rows: RefCell<Vec<Item>>,
    /// Groups opened to show their processes.
    open: RefCell<HashSet<i32>>,
    /// Sections folded away.
    folded: RefCell<HashSet<Section>>,
    sort: Sorting,
    query: RefCell<String>,
    by_type: StdCell<bool>,
    selected: StdCell<Option<Item>>,
    /// Set once the table exists, so that clicks can refresh it.
    refresh: Redraw,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Item {
    Section(Section, usize),
    /// An app or program with everything that works for it, by the pid of its main process.
    Group(i32),
    /// One process of an opened group.
    Child(i32),
}

impl Item {
    fn pid(self) -> Option<i32> {
        match self {
            Item::Section(..) => None,
            Item::Group(pid) | Item::Child(pid) => Some(pid),
        }
    }

    /// Every process an action on this row concerns: a whole group, or one process.
    fn targets(self, live: &Live) -> Vec<Target> {
        match self {
            Item::Section(..) => Vec::new(),
            Item::Group(leader) => live.group(leader).into_iter().flat_map(|g| &g.members).map(|&i| Target::of(&live.processes[i])).collect(),
            Item::Child(pid) => live.process(pid).map(Target::of).into_iter().collect(),
        }
    }
}

/// Whether a group has more than its main process, and so can be opened.
fn opens(leader: i32) -> bool {
    app().live.borrow().group(leader).is_some_and(|g| g.members.len() > 1)
}

/// Puts something in a set, or takes it out if it was there.
pub fn flip<T: Eq + Hash>(set: &RefCell<HashSet<T>>, item: T) {
    let mut set = set.borrow_mut();
    if !set.remove(&item) {
        set.insert(item);
    }
}

const BY_TYPE: &str = "groupByType";

/// Opens the page with an app selected, from the menu bar summary.
pub fn show(leader: i32) {
    app().show(PageId::Processes);
    let select = SELECT.with(|s| s.borrow().clone());
    if let Some(select) = select {
        select(leader);
    }
}

impl ProcessesPage {
    pub fn new() -> ProcessesPage {
        let columns = vec![
            column("name", l("Ad", "Name"), 300.0, Align::Left),
            column("status", l("Durum", "Status"), 100.0, Align::Left),
            column("cpu", "CPU", 68.0, Align::Right),
            column("memory", l("Bellek", "Memory"), 90.0, Align::Right),
            column("disk", "Disk", 84.0, Align::Right),
            column("network", l("Ağ", "Network"), 80.0, Align::Right),
            column("gpu", "GPU", 62.0, Align::Right),
            column("power", l("Güç kullanımı", "Power usage"), 90.0, Align::Left),
            column("pid", "PID", 66.0, Align::Right),
            column("user", l("Kullanıcı", "User"), 90.0, Align::Left),
            column("process", l("İşlem adı", "Process name"), 150.0, Align::Left),
        ];
        let options = Options { name: "processes", header: 46.0, hidden: &["pid", "user", "process"], ..Default::default() };
        let table = Table::new(app().mtm, columns, options);
        let state = Rc::new(State {
            rows: RefCell::default(),
            open: RefCell::default(),
            folded: RefCell::default(),
            sort: Sorting::new("processes", "memory", true),
            query: RefCell::default(),
            by_type: StdCell::new(settings::bool(BY_TYPE, true)),
            selected: StdCell::new(None),
            refresh: Redraw::default(),
        });
        table.set_source(state.clone());
        let overlay = Overlay::new(app().mtm);
        let view = stack(app().mtm, None, &table.scroll, None, Some(&overlay));
        let (weak, shown) = (Rc::downgrade(&state), table.clone());
        state.refresh.set(move || {
            let Some(state) = weak.upgrade() else { return };
            state.rebuild();
            shown.update();
            let emptied = state.rows.borrow().is_empty() && !state.query.borrow().is_empty();
            overlay.show(emptied.then(Message::nothing_found));
        });
        CURRENT.with(|c| c.replace(Rc::downgrade(&state)));
        let (weak, shown) = (Rc::downgrade(&state), table.clone());
        let choose = move |leader: i32| {
            let Some(state) = weak.upgrade() else { return };
            if let Some(section) = app().live.borrow().group(leader).map(|g| g.section) {
                state.folded.borrow_mut().remove(&section);
            }
            state.refresh.run();
            state.selected.set(Some(Item::Group(leader)));
            shown.select(&[leader as u64], true);
            tools_changed();
        };
        SELECT.with(|s| s.replace(Some(Rc::new(choose))));
        ProcessesPage { view, table, state }
    }
}

impl Page for ProcessesPage {
    fn view(&self) -> Retained<NSView> {
        self.view.clone().into_super()
    }

    fn subtitle(&self) -> String {
        let app = app();
        let live = app.live.borrow();
        let apps = live.groups.iter().filter(|g| g.section == Section::Apps).count();
        let all = live.processes.len();
        format!("{} · {}", fmt::items(apps, "uygulama", "app", "apps"), fmt::items(all, "işlem", "process", "processes"))
    }

    fn tools(&self) -> Vec<Tool> {
        let selected = self.state.selected.get().and_then(Item::pid);
        let own = selected.is_some_and(|pid| app().live.borrow().process(pid).is_some_and(|p| p.info.uid == uid()));
        let (end, efficient, view) = (self.state.clone(), self.state.clone(), self.state.clone());
        let table = self.table.clone();
        vec![
            Tool::new("run", l("Yeni görev çalıştır", "Run new task"), "plus.app", actions::run_new_task),
            Tool::new("end", l("Görevi sonlandır", "End task"), "xmark.circle", move || end.end_selected()).enabled(selected.is_some()),
            Tool::new("efficiency", l("Verimlilik modu", "Efficiency mode"), "leaf", move || efficient.toggle_efficiency()).enabled(own),
            Tool::menu("view", l("Görünüm", "View"), "line.3.horizontal.decrease", move || view.view_menu(&table)),
        ]
    }

    fn search_prompt(&self) -> Option<String> {
        Some(l("Ad, PID ya da kullanıcı ara", "Search name, PID or user").into())
    }

    fn search(&self, query: &str) {
        self.state.query.replace(fold(query.trim()));
        self.refresh();
    }

    fn sample(&self) {
        self.refresh();
    }

    fn refresh(&self) {
        self.state.refresh.run();
    }

    fn end_task(&self) {
        self.state.end_selected();
    }
}

pub fn value(load: &Load, column: &str) -> f64 {
    match column {
        "cpu" => load.cpu as f64,
        "memory" => load.memory as f64,
        "disk" => load.disk,
        "network" => load.network,
        "gpu" => load.gpu as f64,
        "power" => load.watts as f64,
        _ => 0.0,
    }
}

/// Task Manager's words for how much energy something draws, by watts measured (or estimated from CPU use
/// for system processes, whose energy macOS doesn't reveal).
pub fn power(load: &Load, detailed: bool) -> (&'static str, f32) {
    let watts = if detailed { load.watts as f64 } else { load.cpu as f64 * 0.15 };
    match watts {
        w if w >= 4.0 => (l("Çok yüksek", "Very high"), 0.55),
        w if w >= 1.5 => (l("Yüksek", "High"), 0.42),
        w if w >= 0.4 => (l("Orta", "Moderate"), 0.26),
        w if w >= 0.05 => (l("Düşük", "Low"), 0.12),
        _ => (l("Çok düşük", "Very low"), 0.05),
    }
}

/// Text and tint of a usage column; shared by all pages that list processes.
pub fn usage_cell(load: &Load, column: &str, system: &System) -> Cell {
    let used = |text: String, share: f64| Cell { text, heat: heat(share), ..Default::default() };
    match column {
        "cpu" => {
            let per_core = settings::bool(settings::CPU_PER_CORE, false);
            let shown = if per_core { load.cpu as f64 * system.cpu.cores.len().max(1) as f64 } else { load.cpu as f64 };
            used(fmt::percent(shown, 1), load.cpu as f64 / 100.0)
        }
        "memory" => used(fmt::memory_mb(load.memory), load.memory as f64 / system.memory.physical.max(1) as f64 * 2.0),
        "disk" => used(fmt::rate_mb(load.disk), load.disk / 200e6),
        "network" => used(fmt::mbps(load.network), load.network * 8.0 / 100e6),
        "gpu" => used(fmt::percent(load.gpu as f64, 1), load.gpu as f64 / 100.0),
        _ => Cell::default(),
    }
}

/// Totals for the header of a usage column.
pub fn usage_total(column: &str, system: &System) -> Option<(String, f32)> {
    let share = match column {
        "cpu" => system.cpu.total as f64,
        "memory" => system.memory.percent() as f64,
        "disk" => system.disk_total().1 as f64,
        "network" => {
            let speed = system.nets.iter().map(|n| n.link_mbps).fold(0.0, f64::max) * 1e6;
            let (down, up) = system.net_total();
            if speed > 0.0 { (down.max(up) * 8.0 / speed * 100.0).min(100.0) } else { 0.0 }
        }
        "gpu" => system.gpu.as_ref()?.usage as f64,
        _ => return None,
    };
    Some((fmt::percent(share, 0), if share >= 1.0 { heat(share / 100.0) } else { 0.0 }))
}

impl State {
    fn rebuild(&self) {
        let app = app();
        let live = app.live.borrow();
        let query = self.query.borrow();
        let (column, _) = self.sort.get();
        let matches = |g: &&Group| {
            query.is_empty()
                || fold(&g.name).contains(&*query)
                || g.members.iter().any(|&i| {
                    let p = &live.processes[i];
                    fold(&p.info.name).contains(&*query) || p.pid.to_string() == *query || fold(&p.info.user).contains(&*query)
                })
        };
        let main = |g: &Group| &live.processes[g.members[0]].info;
        let mut order: Vec<&Group> = live.groups.iter().filter(matches).collect();
        order.sort_by(|a, b| {
            let by_name = || fold(&a.name).cmp(&fold(&b.name));
            let ordering = match column.as_str() {
                "name" => by_name(),
                "status" => (b.not_responding, b.suspended, b.efficient).cmp(&(a.not_responding, a.suspended, a.efficient)),
                "pid" => a.leader.cmp(&b.leader),
                "user" => main(a).user.cmp(&main(b).user),
                "process" => main(a).name.cmp(&main(b).name),
                column => value(&a.load, column).total_cmp(&value(&b.load, column)),
            };
            self.sort.directed(ordering).then_with(by_name).then(a.leader.cmp(&b.leader))
        });

        let mut rows = Vec::new();
        let sections: Vec<Option<Section>> = if self.by_type.get() { Section::ALL.into_iter().map(Some).collect() } else { vec![None] };
        for section in sections {
            let groups: Vec<&Group> = order.iter().copied().filter(|g| section.is_none_or(|s| g.section == s)).collect();
            if let Some(section) = section {
                if groups.is_empty() {
                    continue;
                }
                rows.push(Item::Section(section, groups.len()));
                if self.folded.borrow().contains(&section) && query.is_empty() {
                    continue;
                }
            }
            for group in groups {
                rows.push(Item::Group(group.leader));
                if group.members.len() > 1 && self.open.borrow().contains(&group.leader) {
                    let mut children: Vec<&Process> = group.members.iter().map(|&i| &live.processes[i]).collect();
                    children.sort_by(|a, b| {
                        value(&Load::of(b), &column).total_cmp(&value(&Load::of(a), &column)).then(b.memory.cmp(&a.memory))
                    });
                    rows.extend(children.into_iter().map(|p| Item::Child(p.pid)));
                }
            }
        }
        self.rows.replace(rows);
    }

    fn item(&self, row: usize) -> Option<Item> {
        self.rows.borrow().get(row).copied()
    }

    fn end_selected(&self) {
        if let Some(pid) = self.selected.get().and_then(Item::pid) {
            actions::end(pid, false);
        }
    }

    fn toggle_efficiency(&self) {
        let Some(item) = self.selected.get() else { return };
        let (targets, on) = {
            let app = app();
            let live = app.live.borrow();
            (item.targets(&live), item.pid().and_then(|pid| live.process(pid)).is_some_and(|p| !p.efficient))
        };
        actions::set_efficient(&targets, on);
    }

    fn view_menu(self: &Rc<Self>, table: &Table) -> Menu {
        let menu = Menu::new(app().mtm);
        let state = self.clone();
        menu.item(l("Türe göre grupla", "Group by type"), move || {
            state.by_type.set(!state.by_type.get());
            settings::set_bool(BY_TYPE, state.by_type.get());
            state.refresh.run();
        })
        .checked(self.by_type.get());
        let state = self.clone();
        menu.item(l("Tümünü genişlet", "Expand all"), move || {
            let all = app().live.borrow().groups.iter().filter(|g| g.members.len() > 1).map(|g| g.leader).collect();
            state.open.replace(all);
            state.folded.borrow_mut().clear();
            state.refresh.run();
        });
        let state = self.clone();
        menu.item(l("Tümünü daralt", "Collapse all"), move || {
            state.open.borrow_mut().clear();
            state.refresh.run();
        });
        menu.separator();
        let columns = Menu::new(app().mtm);
        table.add_column_items(&columns);
        menu.submenu(l("Sütunlar", "Columns"), &columns);
        menu.item(l("CPU'yu tek çekirdeğe göre göster", "Show CPU per single core"), || {
            settings::set_bool(settings::CPU_PER_CORE, !settings::bool(settings::CPU_PER_CORE, false));
            app().data_changed();
        })
        .checked(settings::bool(settings::CPU_PER_CORE, false));
        menu
    }
}

pub fn status(not_responding: bool, state: ProcessState, efficient: bool) -> Cell {
    if not_responding {
        return Cell { text: l("Yanıt vermiyor", "Not responding").into(), tone: Tone::Red, ..Default::default() };
    }
    match state {
        ProcessState::Suspended => Cell { text: l("Askıya alındı", "Suspended").into(), tone: Tone::AmberInk, ..Default::default() },
        ProcessState::Zombie => Cell::muted(l("Kapanıyor", "Exiting")),
        ProcessState::Running if efficient => Cell {
            text: l("Verimlilik", "Efficiency").into(),
            tone: Tone::TealInk,
            icon: Some(Icon::Symbol("leaf.fill", Tone::TealInk)),
            icon_size: 14.0,
            ..Default::default()
        },
        ProcessState::Running => Cell::default(),
    }
}

pub fn process_icon(p: &Process) -> Icon {
    app_icon(p.info.bundle.as_deref(), if p.is_system() { "gearshape" } else { "terminal" })
}

impl Source for State {
    fn len(&self) -> usize {
        self.rows.borrow().len()
    }

    fn row(&self, row: usize) -> Row {
        match self.rows.borrow()[row] {
            Item::Section(section, _) => Row { id: u64::MAX - section as u64, height: 38.0, selectable: false },
            Item::Group(leader) => Row { id: leader as u64, height: 28.0, selectable: true },
            Item::Child(pid) => Row { id: 1 << 40 | pid as u64, height: 25.0, selectable: true },
        }
    }

    fn spans(&self, row: usize) -> bool {
        matches!(self.rows.borrow().get(row), Some(Item::Section(..)))
    }

    fn cell(&self, row: usize, column: &str) -> Cell {
        let app = app();
        let live = app.live.borrow();
        let Some(item) = self.item(row) else { return Cell::default() };
        match item {
            Item::Section(section, count) if column == "name" => Cell {
                text: format!("{} ({count})", section.title()),
                font: font(14, Weight::Semibold),
                tone: Tone::CyanInk,
                disclosure: Some(!self.folded.borrow().contains(&section)),
                ..Default::default()
            },
            Item::Section(..) => Cell::default(),
            Item::Group(leader) => {
                let Some(group) = live.group(leader) else { return Cell::default() };
                let leader = &live.processes[group.members[0]];
                let many = group.members.len() > 1;
                match column {
                    "name" => Cell {
                        text: if many { format!("{} ({})", group.name, group.members.len()) } else { group.name.clone() },
                        icon: Some(match &group.bundle {
                            Some(bundle) if has_icon(bundle) => Icon::File(bundle.clone()),
                            _ => process_icon(leader),
                        }),
                        indent: if many { 0.0 } else { 16.0 },
                        disclosure: many.then(|| self.open.borrow().contains(&group.leader)),
                        badges: if leader.info.translated { vec![Badge { text: "Rosetta".into(), symbol: None, tone: Tone::VioletInk }] } else { Vec::new() },
                        ..Default::default()
                    },
                    "status" => status(group.not_responding, leader.state, group.efficient),
                    "power" => {
                        let (text, heat) = power(&group.load, leader.detailed);
                        Cell { heat, ..Cell::text(text) }
                    }
                    "pid" => Cell::muted(leader.pid.to_string()),
                    "user" => Cell::muted(leader.info.user.clone()),
                    "process" => Cell::muted(leader.info.name.clone()),
                    _ => usage_cell(&group.load, column, &live.system),
                }
            }
            Item::Child(pid) => {
                let Some(p) = live.process(pid) else { return Cell::default() };
                match column {
                    "name" => Cell { indent: 41.0, ..Cell::muted(display_name(p)) },
                    "status" => status(false, p.state, p.efficient),
                    "power" => {
                        let (text, heat) = power(&Load::of(p), p.detailed);
                        Cell { heat, ..Cell::muted(text) }
                    }
                    "pid" => Cell::muted(p.pid.to_string()),
                    "user" => Cell::muted(p.info.user.clone()),
                    "process" => Cell::muted(p.info.name.clone()),
                    _ => Cell { tone: Tone::Secondary, ..usage_cell(&Load::of(p), column, &live.system) },
                }
            }
        }
    }

    fn total(&self, column: &str) -> Option<(String, f32)> {
        usage_total(column, &app().live.borrow().system)
    }

    fn sorting(&self) -> Option<(String, bool)> {
        Some(self.sort.get())
    }

    fn sort(&self, column: &str) {
        self.sort.click(column, &["name", "status", "pid", "user", "process"]);
        self.refresh.run();
    }

    fn selected(&self, rows: &[usize]) {
        self.selected.set(rows.first().and_then(|&r| self.item(r)));
        tools_changed();
    }

    fn toggle(&self, row: usize) {
        match self.item(row) {
            Some(Item::Section(section, _)) => flip(&self.folded, section),
            Some(Item::Group(leader)) => flip(&self.open, leader),
            _ => return,
        }
        self.refresh.run();
    }

    fn open(&self, row: usize) {
        match self.item(row) {
            Some(Item::Group(leader)) if opens(leader) => self.toggle(row),
            Some(Item::Group(pid) | Item::Child(pid)) => dialogs::properties(pid),
            _ => {}
        }
    }

    fn key(&self, row: usize, key: Key) -> bool {
        let is_open = |leader| self.open.borrow().contains(&leader);
        match (key, self.item(row)) {
            (Key::Delete, _) => self.end_selected(),
            (Key::Right, Some(Item::Group(leader))) if !is_open(leader) => self.toggle(row),
            (Key::Left, Some(Item::Group(leader))) if is_open(leader) => self.toggle(row),
            (Key::Return, _) => self.open(row),
            _ => return false,
        }
        true
    }

    fn menu(&self, row: usize) -> Option<Menu> {
        let item = self.item(row)?;
        let app = app();
        let live = app.live.borrow();
        let p = live.process(item.pid()?)?;
        let menu = Menu::new(app.mtm);
        if let Item::Group(leader) = item
            && opens(leader)
        {
            let open = self.open.borrow().contains(&leader);
            menu.item(if open { l("Daralt", "Collapse") } else { l("Genişlet", "Expand") }, move || toggle_group(leader));
            menu.separator();
        }
        add_process_items(&menu, p, item.targets(&live), true);
        Some(menu)
    }
}

/// Opens or closes a group from its menu.
fn toggle_group(leader: i32) {
    if let Some(state) = CURRENT.with(|c| c.borrow().upgrade()) {
        flip(&state.open, leader);
        state.refresh.run();
    }
}

// The page's state, for menu actions that outlive the menu.
thread_local! {
    static CURRENT: RefCell<std::rc::Weak<State>> = const { RefCell::new(std::rc::Weak::new()) };
    static SELECT: RefCell<Option<Rc<dyn Fn(i32)>>> = const { RefCell::new(None) };
}

/// Task Manager's right-click menu for a process; used by every page that lists processes. Pausing and slowing
/// down concern all the `targets`.
pub fn add_process_items(menu: &Menu, p: &Process, targets: Vec<Target>, link_details: bool) {
    let pid = p.pid;
    let own = p.info.uid == uid();
    let suspended = p.state == ProcessState::Suspended;
    let efficient = p.efficient;
    menu.item(l("Görevi sonlandır", "End task"), move || actions::end(pid, false)).symbol("xmark.circle").enabled(pid > 1);
    menu.item(l("İşlem ağacını sonlandır", "End process tree"), move || actions::end(pid, true)).enabled(pid > 1);
    menu.separator();
    let all = targets.clone();
    menu.item(l("Verimlilik modu", "Efficiency mode"), move || actions::set_efficient(&all, !efficient)).checked(efficient).enabled(own);
    menu.item(if suspended { l("Devam ettir", "Resume") } else { l("Askıya al", "Suspend") }, move || actions::suspend(&targets, !suspended))
        .enabled(own && (suspended || actions::can_suspend(p)));
    let priorities = Menu::new(app().mtm);
    for (nice, tr, en) in actions::PRIORITIES {
        priorities.item(l(tr, en), move || actions::set_priority(pid, nice)).checked(actions::priority_title(p.nice) == l(tr, en));
    }
    menu.submenu(l("Önceliği ayarla", "Set priority"), &priorities);
    menu.separator();
    let name = p.info.name.clone();
    menu.item(l("İnceleme raporu oluştur", "Create report file"), move || actions::create_report(pid, name.clone())).enabled(own);
    if link_details {
        menu.item(l("Ayrıntılara git", "Go to details"), move || {
            let app = app();
            app.show(PageId::Details);
            pages::details::select(pid);
        });
    }
    let path = p.info.bundle.clone().unwrap_or_else(|| p.info.path.clone());
    menu.item(l("Dosya konumunu aç", "Open file location"), move || actions::show_file(path.clone())).enabled(!p.info.path.as_os_str().is_empty());
    let name = file_name(&p.info.path);
    menu.item(l("Çevrimiçi ara", "Search online"), move || search_online(&name));
    menu.separator();
    menu.item(l("Özellikler", "Properties"), move || dialogs::properties(pid)).symbol("info.circle");
}
