//! Users: what each account's processes use together.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2_app_kit::NSView;
use objc2_foundation::NSFullUserName;

use crate::core::launch::uid;
use crate::core::{fold, shell};
use crate::fmt;
use crate::i18n::l;
use crate::monitor::groups::{Load, display_name};
use crate::monitor::processes::Process;
use crate::ui::actions::{self, Target};
use crate::ui::app::app;
use crate::ui::canvas::Align;
use crate::ui::control::Menu;
use crate::ui::delegate::Tool;
use crate::ui::dialogs;
use crate::ui::layout::Frames;
use crate::ui::pages::processes::{add_process_items, flip, process_icon, status, usage_cell, usage_total, value};
use crate::ui::parts::{Message, Overlay, Redraw, stack, tools_changed};
use crate::ui::table::{Cell, Icon, Key, Options, Row, Sorting, Source, Table, column};
use crate::ui::theme::{self, Tone};
use crate::ui::window::Page;

pub struct UsersPage {
    view: Retained<Frames>,
    state: Rc<State>,
}

struct User {
    uid: u32,
    name: String,
    load: Load,
    processes: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Item {
    /// Index into the users.
    User(usize),
    /// A process by its pid.
    Child(i32),
}

struct State {
    users: RefCell<Vec<User>>,
    rows: RefCell<Vec<Item>>,
    open: RefCell<HashSet<u32>>,
    sort: Sorting,
    query: RefCell<String>,
    selected: StdCell<Option<i32>>,
    redraw: Redraw,
}

impl UsersPage {
    pub fn new() -> UsersPage {
        let columns = vec![
            column("name", l("Kullanıcı", "User"), 300.0, Align::Left),
            column("status", l("Durum", "Status"), 130.0, Align::Left),
            column("cpu", "CPU", 78.0, Align::Right),
            column("memory", l("Bellek", "Memory"), 96.0, Align::Right),
            column("disk", "Disk", 92.0, Align::Right),
            column("network", l("Ağ", "Network"), 92.0, Align::Right),
            column("gpu", "GPU", 70.0, Align::Right),
        ];
        let table = Table::new(app().mtm, columns, Options { name: "users", header: 46.0, ..Default::default() });
        let state = Rc::new(State {
            users: RefCell::default(),
            rows: RefCell::default(),
            // The user's own processes are what they came to see.
            open: RefCell::new(HashSet::from([uid()])),
            sort: Sorting::new("users", "memory", true),
            query: RefCell::default(),
            selected: StdCell::new(None),
            redraw: Redraw::default(),
        });
        table.set_source(state.clone());
        let overlay = Overlay::new(app().mtm);
        let view = stack(app().mtm, None, &table.scroll, None, Some(&overlay));
        let weak = Rc::downgrade(&state);
        state.redraw.set(move || {
            let Some(state) = weak.upgrade() else { return };
            state.rebuild();
            table.update();
            let emptied = state.rows.borrow().is_empty() && !state.query.borrow().is_empty();
            overlay.show(emptied.then(Message::nothing_found));
        });
        UsersPage { view, state }
    }
}

impl Page for UsersPage {
    fn view(&self) -> Retained<NSView> {
        self.view.clone().into_super()
    }

    fn subtitle(&self) -> String {
        fmt::items(self.state.users.borrow().len(), "hesap", "account", "accounts")
    }

    fn tools(&self) -> Vec<Tool> {
        let state = self.state.clone();
        vec![
            Tool::new("end", l("Görevi sonlandır", "End task"), "xmark.circle", move || state.end()).enabled(self.state.selected.get().is_some()),
            Tool::new("accounts", l("Hesapları yönet", "Manage accounts"), "person.crop.circle.badge.checkmark", || {
                let _ = shell::spawn("/usr/bin/open", &["x-apple.systempreferences:com.apple.Users-Groups-Settings.extension"]);
            }),
        ]
    }

    fn search_prompt(&self) -> Option<String> {
        Some(l("Kullanıcı ya da işlem ara", "Search users or processes").into())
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

    fn end_task(&self) {
        self.state.end();
    }
}

/// "Ada Lovelace (ada)" for the person using the app; other accounts by their short name.
fn account_title(uid: u32, name: &str) -> String {
    let full = NSFullUserName().to_string();
    if uid == crate::core::launch::uid() && !full.is_empty() && full != name { format!("{full} ({name})") } else { name.to_string() }
}

impl State {
    fn rebuild(&self) {
        let app = app();
        let live = app.live.borrow();
        let query = self.query.borrow();
        let mut by_user: BTreeMap<u32, (User, Vec<&Process>)> = BTreeMap::new();
        for p in live.processes.iter() {
            if !query.is_empty() && !fold(&p.info.user).contains(&*query) && !fold(&display_name(p)).contains(&*query) {
                continue;
            }
            let (user, members) = by_user.entry(p.info.uid).or_insert_with(|| {
                (User { uid: p.info.uid, name: p.info.user.clone(), load: Load::default(), processes: 0 }, Vec::new())
            });
            user.load.add(Load::of(p));
            user.processes += 1;
            members.push(p);
        }
        let (column, _) = self.sort.get();
        let mut users: Vec<(User, Vec<&Process>)> = by_user.into_values().collect();
        // People before macOS's own service accounts.
        users.sort_by(|(a, _), (b, _)| {
            let ordering = if column == "name" { a.name.cmp(&b.name) } else { value(&a.load, &column).total_cmp(&value(&b.load, &column)) };
            (b.uid == uid(), b.uid >= 500).cmp(&(a.uid == uid(), a.uid >= 500)).then(self.sort.directed(ordering)).then(a.uid.cmp(&b.uid))
        });
        let mut rows = Vec::new();
        for (i, (user, members)) in users.iter_mut().enumerate() {
            rows.push(Item::User(i));
            if !query.is_empty() || self.open.borrow().contains(&user.uid) {
                members.sort_by(|a, b| {
                    let ordering = if column == "name" { fold(&display_name(a)).cmp(&fold(&display_name(b))) } else { value(&Load::of(a), &column).total_cmp(&value(&Load::of(b), &column)) };
                    self.sort.directed(ordering).then(b.memory.cmp(&a.memory))
                });
                rows.extend(members.iter().map(|p| Item::Child(p.pid)));
            }
        }
        self.users.replace(users.into_iter().map(|u| u.0).collect());
        self.rows.replace(rows);
    }

    fn item(&self, row: usize) -> Option<Item> {
        self.rows.borrow().get(row).copied()
    }

    fn pid(&self, row: usize) -> Option<i32> {
        match self.item(row)? {
            Item::Child(pid) => Some(pid),
            Item::User(_) => None,
        }
    }

    fn end(&self) {
        if let Some(pid) = self.selected.get() {
            actions::end(pid, false);
        }
    }
}

impl Source for State {
    fn len(&self) -> usize {
        self.rows.borrow().len()
    }

    fn row(&self, row: usize) -> Row {
        match self.rows.borrow()[row] {
            Item::User(i) => Row { id: 1 << 40 | self.users.borrow()[i].uid as u64, height: 34.0, selectable: false },
            Item::Child(pid) => Row { id: pid as u64, height: 25.0, selectable: true },
        }
    }

    fn cell(&self, row: usize, column: &str) -> Cell {
        let app = app();
        let live = app.live.borrow();
        match self.item(row) {
            Some(Item::User(i)) => {
                let users = self.users.borrow();
                let user = &users[i];
                let person = user.uid >= 500;
                match column {
                    "name" => Cell {
                        text: format!("{} ({})", account_title(user.uid, &user.name), user.processes),
                        font: theme::BODY_MEDIUM,
                        icon: Some(Icon::Symbol(if person { "person.crop.circle" } else { "gearshape" }, if person { Tone::CyanInk } else { Tone::Secondary })),
                        icon_size: 22.0,
                        disclosure: Some(self.open.borrow().contains(&user.uid)),
                        ..Default::default()
                    },
                    "status" if user.uid == uid() => Cell { tone: Tone::TealInk, ..Cell::text(l("Etkin", "Active")) },
                    "status" => Cell::muted(if person { l("Oturum açık", "Logged in") } else { l("Sistem hesabı", "System account") }),
                    _ => usage_cell(&user.load, column, &live.system),
                }
            }
            Some(Item::Child(pid)) => {
                let Some(p) = live.process(pid) else { return Cell::default() };
                match column {
                    "name" => Cell { indent: 24.0, icon: Some(process_icon(p)), icon_size: 16.0, ..Cell::text(display_name(p)) },
                    "status" => status(false, p.state, p.efficient),
                    _ => Cell { tone: Tone::Secondary, ..usage_cell(&Load::of(p), column, &live.system) },
                }
            }
            None => Cell::default(),
        }
    }

    fn total(&self, column: &str) -> Option<(String, f32)> {
        usage_total(column, &app().live.borrow().system)
    }

    fn sorting(&self) -> Option<(String, bool)> {
        Some(self.sort.get())
    }

    fn sort(&self, column: &str) {
        if column != "status" {
            self.sort.click(column, &["name"]);
            self.redraw.run();
        }
    }

    fn toggle(&self, row: usize) {
        if let Some(Item::User(i)) = self.item(row) {
            flip(&self.open, self.users.borrow()[i].uid);
        }
        self.redraw.run();
    }

    fn selected(&self, rows: &[usize]) {
        self.selected.set(rows.first().and_then(|&r| self.pid(r)));
        tools_changed();
    }

    fn open(&self, row: usize) {
        match self.pid(row) {
            Some(pid) => dialogs::properties(pid),
            None => self.toggle(row),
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
        add_process_items(&menu, p, vec![Target::of(p)], true);
        Some(menu)
    }
}
