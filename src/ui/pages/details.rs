//! Details: every process in one flat table, with the technical columns.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2_app_kit::NSView;

use crate::core::fold;
use crate::core::launch::uid;
use crate::fmt;
use crate::i18n::l;
use crate::monitor::groups::Load;
use crate::monitor::processes::{self, Process, State as ProcessState};
use crate::ui::actions::Target;
use crate::ui::app::{app, background};
use crate::ui::canvas::Align;
use crate::ui::control::Menu;
use crate::ui::delegate::Tool;
use crate::ui::layout::Frames;
use crate::ui::pages::processes::{add_process_items, process_icon, status, usage_cell};
use crate::ui::parts::{Message, Overlay, Redraw, stack, tools_changed};
use crate::ui::table::{Cell, Column, Key, Options, Row, Sorting, Source, Table, column};
use crate::ui::theme::Tone;
use crate::ui::window::Page;
use crate::ui::{actions, dialogs};

pub struct DetailsPage {
    view: Retained<Frames>,
    table: Table,
    state: Rc<State>,
}

struct State {
    /// Pids in the order shown.
    rows: RefCell<Vec<i32>>,
    sort: Sorting,
    query: RefCell<String>,
    selected: StdCell<Option<i32>>,
    /// Only looked up while their column is shown.
    commands: RefCell<HashMap<i32, String>>,
    asked: StdCell<Option<Instant>>,
    redraw: Redraw,
}

const TEXTS: [&str; 5] = ["name", "status", "user", "arch", "command"];

thread_local! {
    static CURRENT: RefCell<Weak<State>> = const { RefCell::new(Weak::new()) };
    static SELECT: RefCell<Option<Rc<dyn Fn(i32)>>> = const { RefCell::new(None) };
}

/// Selects a process, after "Go to details" elsewhere.
pub fn select(pid: i32) {
    let select = SELECT.with(|s| s.borrow().clone());
    if let Some(select) = select {
        select(pid);
    }
}

impl DetailsPage {
    pub fn new() -> DetailsPage {
        let columns = vec![
            Column { min: 200.0, ..column("name", l("Ad", "Name"), 230.0, Align::Left) },
            column("pid", "PID", 64.0, Align::Right),
            column("status", l("Durum", "Status"), 108.0, Align::Left),
            column("user", l("Kullanıcı adı", "User name"), 112.0, Align::Left),
            column("cpu", "CPU", 62.0, Align::Right),
            column("time", l("CPU süresi", "CPU time"), 82.0, Align::Right),
            column("memory", l("Bellek", "Memory"), 88.0, Align::Right),
            column("threads", l("İş parçacığı", "Threads"), 84.0, Align::Right),
            column("arch", l("Mimari", "Architecture"), 92.0, Align::Left),
            column("disk", "Disk", 88.0, Align::Right),
            column("network", l("Ağ", "Network"), 88.0, Align::Right),
            column("gpu", "GPU", 62.0, Align::Right),
            column("parent", l("Üst PID", "Parent PID"), 76.0, Align::Right),
            column("priority", l("Öncelik", "Priority"), 104.0, Align::Left),
            column("command", l("Komut satırı", "Command line"), 340.0, Align::Left),
        ];
        let options = Options { name: "details", header: 28.0, hidden: &["disk", "network", "gpu", "parent", "priority", "command"], ..Default::default() };
        let table = Table::new(app().mtm, columns, options);
        let state = Rc::new(State {
            rows: RefCell::default(),
            sort: Sorting::new("details", "cpu", true),
            query: RefCell::default(),
            selected: StdCell::new(None),
            commands: RefCell::default(),
            asked: StdCell::new(None),
            redraw: Redraw::default(),
        });
        table.set_source(state.clone());
        let overlay = Overlay::new(app().mtm);
        let view = stack(app().mtm, None, &table.scroll, None, Some(&overlay));
        let (weak, shown) = (Rc::downgrade(&state), table.clone());
        state.redraw.set(move || {
            let Some(state) = weak.upgrade() else { return };
            state.rebuild();
            shown.update();
            let emptied = state.rows.borrow().is_empty() && !state.query.borrow().is_empty();
            overlay.show(emptied.then(Message::nothing_found));
        });
        CURRENT.with(|c| c.replace(Rc::downgrade(&state)));
        let (weak, shown) = (Rc::downgrade(&state), table.clone());
        let choose = move |pid: i32| {
            if let Some(state) = weak.upgrade() {
                state.redraw.run();
                state.selected.set(Some(pid));
                shown.select(&[pid as u64], true);
                tools_changed();
            }
        };
        SELECT.with(|s| s.replace(Some(Rc::new(choose))));
        DetailsPage { view, table, state }
    }
}

impl Page for DetailsPage {
    fn view(&self) -> Retained<NSView> {
        self.view.clone().into_super()
    }

    fn subtitle(&self) -> String {
        let app = app();
        let live = app.live.borrow();
        let (shown, all) = (self.state.rows.borrow().len(), live.processes.len());
        let all = fmt::items(all, "işlem", "process", "processes");
        if self.state.query.borrow().is_empty() { all } else { format!("{shown} / {all}") }
    }

    fn tools(&self) -> Vec<Tool> {
        let selected = self.state.selected.get();
        let own = selected.is_some_and(|pid| app().live.borrow().process(pid).is_some_and(|p| p.info.uid == uid()));
        let (end, efficient, table) = (self.state.clone(), self.state.clone(), self.table.clone());
        vec![
            Tool::new("run", l("Yeni görev çalıştır", "Run new task"), "plus.app", actions::run_new_task),
            Tool::new("end", l("Görevi sonlandır", "End task"), "xmark.circle", move || end.end()).enabled(selected.is_some()),
            Tool::new("efficiency", l("Verimlilik modu", "Efficiency mode"), "leaf", move || efficient.toggle_efficiency()).enabled(own),
            Tool::menu("columns", l("Sütunlar", "Columns"), "rectangle.split.3x1", move || {
                let menu = Menu::new(app().mtm);
                table.add_column_items(&menu);
                menu
            }),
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
        let state = &self.state;
        if self.table.shows("command") && state.asked.get().is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            state.asked.set(Some(Instant::now()));
            background(processes::command_lines, |_, lines| {
                if let Some(state) = CURRENT.with(|c| c.borrow().upgrade()) {
                    state.commands.replace(lines);
                    state.redraw.run();
                }
            });
        }
    }

    fn refresh(&self) {
        self.state.redraw.run();
    }

    fn end_task(&self) {
        self.state.end();
    }
}

impl State {
    fn rebuild(&self) {
        let app = app();
        let live = app.live.borrow();
        let query = self.query.borrow();
        let matches = |p: &&Process| {
            query.is_empty() || fold(&p.info.name).contains(&*query) || p.pid.to_string() == *query || fold(&p.info.user).contains(&*query)
        };
        let mut rows: Vec<&Process> = live.processes.iter().filter(matches).collect();
        let (column, _) = self.sort.get();
        rows.sort_by(|a, b| {
            let ordering = match column.as_str() {
                "name" => fold(&a.info.name).cmp(&fold(&b.info.name)),
                "status" => (b.state as u8, b.efficient).cmp(&(a.state as u8, a.efficient)),
                "user" => a.info.user.cmp(&b.info.user),
                "pid" => a.pid.cmp(&b.pid),
                "time" => a.cpu_time.cmp(&b.cpu_time),
                "memory" => a.memory.cmp(&b.memory),
                "threads" => a.threads.cmp(&b.threads),
                "arch" => a.info.translated.cmp(&b.info.translated),
                "disk" => a.disk().total_cmp(&b.disk()),
                "network" => a.network().total_cmp(&b.network()),
                "gpu" => a.gpu.total_cmp(&b.gpu),
                "parent" => a.parent.cmp(&b.parent),
                "priority" => b.nice.cmp(&a.nice),
                "command" => self.command(a.pid).cmp(&self.command(b.pid)),
                _ => a.cpu.total_cmp(&b.cpu),
            };
            self.sort.directed(ordering).then(a.pid.cmp(&b.pid))
        });
        self.rows.replace(rows.into_iter().map(|p| p.pid).collect());
    }

    fn command(&self, pid: i32) -> String {
        self.commands.borrow().get(&pid).cloned().unwrap_or_default()
    }

    fn pid(&self, row: usize) -> Option<i32> {
        self.rows.borrow().get(row).copied()
    }

    fn end(&self) {
        if let Some(pid) = self.selected.get() {
            actions::end(pid, false);
        }
    }

    fn toggle_efficiency(&self) {
        let Some(p) = self.selected.get().and_then(|pid| app().live.borrow().process(pid).cloned()) else { return };
        actions::set_efficient(&[Target::of(&p)], !p.efficient);
    }
}

impl Source for State {
    fn len(&self) -> usize {
        self.rows.borrow().len()
    }

    fn row(&self, row: usize) -> Row {
        Row { id: self.pid(row).unwrap_or(0) as u64, height: 24.0, selectable: true }
    }

    fn cell(&self, row: usize, column: &str) -> Cell {
        let app = app();
        let live = app.live.borrow();
        let Some(p) = self.pid(row).and_then(|pid| live.process(pid)) else { return Cell::default() };
        match column {
            "name" => Cell { icon: Some(process_icon(p)), icon_size: 16.0, ..Cell::text(p.info.name.clone()) },
            "pid" => Cell::muted(p.pid.to_string()),
            "status" => match (p.state, p.efficient) {
                (ProcessState::Running, false) => Cell::muted(l("Çalışıyor", "Running")),
                _ => status(false, p.state, p.efficient),
            },
            "user" => Cell::muted(p.info.user.clone()),
            "time" => Cell::text(fmt::cpu_time(p.cpu_time)),
            "threads" => Cell::text(p.threads.map_or("—".into(), |n| n.to_string())),
            "arch" => Cell { tone: if p.info.translated { Tone::VioletInk } else { Tone::Secondary }, ..Cell::text(dialogs::architecture(p)) },
            "disk" if !p.detailed => Cell::muted("—"),
            "parent" => Cell::muted(p.parent.to_string()),
            "priority" => Cell::muted(actions::priority_title(p.nice)),
            "command" => Cell { middle: true, ..Cell::muted(self.command(p.pid)) },
            _ => usage_cell(&Load::of(p), column, &live.system),
        }
    }

    fn sorting(&self) -> Option<(String, bool)> {
        Some(self.sort.get())
    }

    fn sort(&self, column: &str) {
        self.sort.click(column, &TEXTS);
        self.redraw.run();
    }

    fn selected(&self, rows: &[usize]) {
        self.selected.set(rows.first().and_then(|&r| self.pid(r)));
        tools_changed();
    }

    fn open(&self, row: usize) {
        if let Some(pid) = self.pid(row) {
            dialogs::properties(pid);
        }
    }

    fn key(&self, row: usize, key: Key) -> bool {
        match key {
            Key::Delete => self.end(),
            Key::Return => self.open(row),
            _ => return false,
        }
        true
    }

    fn menu(&self, row: usize) -> Option<Menu> {
        let app = app();
        let live = app.live.borrow();
        let p = live.process(self.pid(row)?)?;
        let menu = Menu::new(app.mtm);
        add_process_items(&menu, p, vec![Target::of(p)], false);
        Some(menu)
    }
}
