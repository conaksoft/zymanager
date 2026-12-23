//! Services: everything launchd looks after, with start, stop and restart.

use std::cell::{Cell as StdCell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2_app_kit::NSView;

use crate::core::launch::{self, Domain, Service, ServiceAction, Stopped};
use crate::core::{fold, tilde};
use crate::i18n::l;
use crate::ui::app::{app, background, copy_text, search_online};
use crate::ui::canvas::{Align, Canvas, Painter, id_of, style};
use crate::ui::control::Menu;
use crate::ui::delegate::Tool;
use crate::ui::dialogs::{self, Ask};
use crate::ui::layout::Frames;
use crate::ui::parts::{Message, Overlay, Redraw, stack, tools_changed};
use crate::ui::state::Notice;
use crate::ui::table::{Cell, Icon, Options, Row, Sorting, Source, Table, column};
use crate::ui::theme::{self, Tone};
use crate::ui::window::{Page, PageId};
use crate::ui::{actions, pages};
use crate::{fmt, settings, t};

pub struct ServicesPage {
    view: Retained<Frames>,
    state: Rc<State>,
}

struct State {
    services: RefCell<Option<Vec<Service>>>,
    rows: RefCell<Vec<usize>>,
    loaded: StdCell<Option<Instant>>,
    loading: StdCell<bool>,
    show: StdCell<Show>,
    sort: Sorting,
    query: RefCell<String>,
    /// Domain and label.
    selected: RefCell<Option<(Domain, String)>>,
    redraw: Redraw,
}

#[derive(Clone, Copy, PartialEq)]
enum Show {
    All,
    Running,
    /// Not made by Apple: databases, updaters, helpers.
    Others,
}

const SHOW: &str = "servicesShown";
/// Services change rarely; no need to ask launchd every second.
const RELOAD: Duration = Duration::from_secs(5);

thread_local! {
    static CURRENT: RefCell<Weak<State>> = const { RefCell::new(Weak::new()) };
}

fn current() -> Option<Rc<State>> {
    CURRENT.with(|c| c.borrow().upgrade())
}

fn is_apple(service: &Service) -> bool {
    service.label.starts_with("com.apple.") || service.label.starts_with("com.openssh.")
}

impl ServicesPage {
    pub fn new() -> ServicesPage {
        let mtm = app().mtm;
        let columns = vec![
            column("name", l("Ad", "Name"), 330.0, Align::Left),
            column("pid", "PID", 64.0, Align::Right),
            column("status", l("Durum", "Status"), 96.0, Align::Left),
            column("group", l("Grup", "Group"), 80.0, Align::Left),
            column("program", l("Program", "Program"), 240.0, Align::Left),
        ];
        let table = Table::new(mtm, columns, Options { name: "services", header: 28.0, ..Default::default() });
        let show = match settings::string(SHOW).as_deref() {
            Some("running") => Show::Running,
            Some("others") => Show::Others,
            _ => Show::All,
        };
        let state = Rc::new(State {
            services: RefCell::new(None),
            rows: RefCell::default(),
            loaded: StdCell::new(None),
            loading: StdCell::new(false),
            show: StdCell::new(show),
            sort: Sorting::new("services", "name", false),
            query: RefCell::default(),
            selected: RefCell::new(None),
            redraw: Redraw::default(),
        });
        CURRENT.with(|c| c.replace(Rc::downgrade(&state)));
        table.set_source(state.clone());
        let strip = Canvas::new(mtm);
        let shared = state.clone();
        strip.set_paint(move |p| paint_strip(p, &shared));
        let overlay = Overlay::new(mtm);
        let view = stack(mtm, Some(&strip), &table.scroll, None, Some(&overlay));
        let weak = Rc::downgrade(&state);
        state.redraw.set(move || {
            let Some(state) = weak.upgrade() else { return };
            state.rebuild();
            table.update();
            strip.refresh();
            let query = state.query.borrow();
            overlay.show(if state.services.borrow().is_none() {
                Some(Message::Busy(l("Hizmetler okunuyor…", "Reading services…").into()))
            } else if state.rows.borrow().is_empty() {
                Some(if query.is_empty() {
                    Message::empty("gearshape.2", l("Burada hizmet yok", "No services here"),
                        l("Homebrew ile kurulan veritabanları gibi hizmetler burada görünür.", "Services such as databases installed with Homebrew appear here."))
                } else {
                    Message::nothing_found()
                })
            } else {
                None
            });
        });
        ServicesPage { view, state }
    }
}

impl Page for ServicesPage {
    fn view(&self) -> Retained<NSView> {
        self.view.clone().into_super()
    }

    fn subtitle(&self) -> String {
        let services = self.state.services.borrow();
        let Some(services) = &*services else { return String::new() };
        let running = services.iter().filter(|s| s.pid.is_some()).count();
        let all = fmt::items(services.len(), "hizmet", "service", "services");
        t!("{all} · {running} çalışıyor", "{all} · {running} running")
    }

    fn tools(&self) -> Vec<Tool> {
        let chosen = self.state.chosen();
        let running = chosen.as_ref().map(|s| s.pid.is_some());
        let tool = |id, title, symbol, action, on: bool| {
            let state = self.state.clone();
            Tool::new(id, title, symbol, move || {
                if let Some(service) = state.chosen() {
                    control(service, action);
                }
            })
            .enabled(on)
        };
        vec![
            tool("start", l("Başlat", "Start"), "play", ServiceAction::Start, running == Some(false)),
            tool("stop", l("Durdur", "Stop"), "stop", ServiceAction::Stop, running == Some(true)),
            tool("restart", l("Yeniden başlat", "Restart"), "arrow.clockwise", ServiceAction::Restart, running == Some(true)),
        ]
    }

    fn search_prompt(&self) -> Option<String> {
        Some(l("Hizmet ara (ör. mysql)", "Search services (e.g. mysql)").into())
    }

    fn search(&self, query: &str) {
        self.state.query.replace(fold(query.trim()));
        self.refresh();
    }

    fn sample(&self) {
        if self.state.loaded.get().is_none_or(|t| t.elapsed() > RELOAD) {
            load();
        }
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
    background(launch::services, |_, services| {
        if let Some(state) = current() {
            state.loading.set(false);
            state.loaded.set(Some(Instant::now()));
            state.services.replace(Some(services));
            state.redraw.run();
            tools_changed();
        }
    });
}

fn control(service: Service, action: ServiceAction) {
    if !is_apple(&service) || action == ServiceAction::Start {
        run(service, action);
        return;
    }
    let name = service.label.clone();
    dialogs::confirm(
        Ask {
            title: if action == ServiceAction::Stop { t!("{name} durdurulsun mu?", "Stop {name}?") } else { t!("{name} yeniden başlatılsın mı?", "Restart {name}?") },
            text: l("Bu, macOS'un kendi hizmeti. Durması bazı özellikleri bozabilir, hatta oturumunu kapatabilir. macOS çoğunu kendisi yeniden başlatır.",
                    "This is macOS's own service. Stopping it may break features or even log you out. macOS restarts most of them by itself.").into(),
            button: if action == ServiceAction::Stop { l("Durdur", "Stop") } else { l("Yeniden başlat", "Restart") }.into(),
            destructive: true,
            remember: None,
        },
        move || run(service.clone(), action),
    );
}

fn run(service: Service, action: ServiceAction) {
    background(
        move || {
            let pid = launch::current_pid(&service);
            let result = launch::control(&service, action);
            let stopped = (action == ServiceAction::Stop && result == Ok(true)).then(|| launch::after_stop(&service, pid));
            if stopped.is_none() {
                // Give it a moment to come up before the list is read again.
                std::thread::sleep(Duration::from_millis(700));
            }
            (result, stopped, service)
        },
        move |app, (result, stopped, service)| {
            // Only those are on the Startup page, where they can be switched off for good.
            let can_disable = !is_apple(&service) && service.plist.is_some();
            let name = service.label;
            match result {
                Ok(true) => app.notify(match (action, stopped) {
                    (ServiceAction::Start, _) => Notice::done(t!("{name} başlatıldı.", "{name} was started.")),
                    (ServiceAction::Restart, _) => Notice::done(t!("{name} yeniden başlatıldı.", "{name} was restarted.")),
                    (_, Some(Stopped::StillRunning)) => Notice::failed(t!("{name} durma isteğine uymadı, hâlâ çalışıyor.", "{name} ignored the request to stop and is still running.")),
                    (_, Some(Stopped::StartedAgain)) if can_disable => Notice::done(t!(
                        "{name} durduruldu, ama macOS onu hemen yeniden başlattı. Başlangıç uygulamaları sayfasından devre dışı bırakabilirsin.",
                        "{name} was stopped, but macOS started it again right away. You can disable it on the Startup apps page.")),
                    (_, Some(Stopped::StartedAgain)) => Notice::done(t!("{name} durduruldu, ama macOS onu hemen yeniden başlattı.", "{name} was stopped, but macOS started it again right away.")),
                    _ => Notice::done(t!("{name} durduruldu.", "{name} was stopped.")),
                }),
                Ok(false) => {}
                Err(why) => app.notify(Notice::failed(t!("macOS bunu {name} için kabul etmedi. {why}", "macOS refused this for {name}. {why}"))),
            }
            load();
        },
    );
}

fn paint_strip(p: &mut Painter, state: &Rc<State>) -> f64 {
    let shared = state.clone();
    let titles = [l("Tümü", "All"), l("Çalışanlar", "Running"), l("Apple dışı", "Not from Apple")];
    let left = p.segments(id_of("show"), 16.0, 10.0, &titles, state.show.get() as usize, move |i| {
        let (show, key) = [(Show::All, "all"), (Show::Running, "running"), (Show::Others, "others")][i];
        shared.show.set(show);
        settings::set_string(SHOW, key);
        shared.redraw.run();
    });
    let x = 16.0 + left + 16.0;
    p.text(x, 14.5, p.width - x - 16.0,
        l("macOS'un yönettiği arka plan programları. Sistem grubu yönetici parolası ister.",
          "Background programs run by macOS. The System group needs an admin password."),
        &style(theme::CALLOUT, Tone::Secondary));
    p.line(0.0, 43.0, p.width);
    44.0
}

impl State {
    fn rebuild(&self) {
        let services = self.services.borrow();
        let Some(services) = &*services else { return };
        let query = self.query.borrow();
        let show = self.show.get();
        let mut rows: Vec<usize> = (0..services.len())
            .filter(|&i| {
                let s = &services[i];
                let fits = match show {
                    Show::All => true,
                    Show::Running => s.pid.is_some(),
                    Show::Others => !is_apple(s),
                };
                fits && (query.is_empty() || fold(&s.label).contains(&*query) || s.program.as_ref().is_some_and(|p| fold(&p.to_string_lossy()).contains(&*query)))
            })
            .collect();
        let (column, _) = self.sort.get();
        rows.sort_by(|&a, &b| {
            let (a, b) = (&services[a], &services[b]);
            let by_name = || fold(&a.label).cmp(&fold(&b.label));
            let ordering = match column.as_str() {
                "pid" => a.pid.cmp(&b.pid),
                "status" => (b.pid.is_some(), a.status != 0).cmp(&(a.pid.is_some(), b.status != 0)),
                "group" => a.domain.title().cmp(b.domain.title()),
                "program" => a.program.cmp(&b.program),
                _ => by_name(),
            };
            self.sort.directed(ordering).then_with(by_name).then((a.domain as u8).cmp(&(b.domain as u8)))
        });
        self.rows.replace(rows);
    }

    fn service(&self, row: usize) -> Option<Service> {
        let index = *self.rows.borrow().get(row)?;
        self.services.borrow().as_ref()?.get(index).cloned()
    }

    fn chosen(&self) -> Option<Service> {
        let selected = self.selected.borrow();
        let (domain, label) = selected.as_ref()?;
        self.services.borrow().as_ref()?.iter().find(|s| s.domain == *domain && s.label == *label).cloned()
    }
}

impl Source for State {
    fn len(&self) -> usize {
        self.rows.borrow().len()
    }

    fn row(&self, row: usize) -> Row {
        Row { id: self.service(row).map_or(0, |s| id_of(&s.label) ^ s.domain as u64), height: 24.0, selectable: true }
    }

    fn cell(&self, row: usize, column: &str) -> Cell {
        let Some(s) = self.service(row) else { return Cell::default() };
        match column {
            "name" => Cell { icon: Some(Icon::Symbol("gearshape", if is_apple(&s) { Tone::Secondary } else { Tone::CyanInk })), icon_size: 16.0, ..Cell::text(s.label) },
            "pid" => Cell::muted(s.pid.map(|p| p.to_string()).unwrap_or_default()),
            "status" if s.pid.is_some() => Cell { tone: Tone::TealInk, ..Cell::text(l("Çalışıyor", "Running")) },
            // A service that ended by itself with an error; negative numbers are signals, i.e. someone stopped it.
            "status" if s.status > 0 => {
                let code = s.status;
                Cell { tone: Tone::AmberInk, ..Cell::text(t!("Hata {code}", "Error {code}")) }
            }
            "status" => Cell::muted(l("Durduruldu", "Stopped")),
            "group" => Cell::muted(s.domain.title()),
            _ => Cell { middle: true, ..Cell::muted(s.program.as_deref().map(tilde).unwrap_or_default()) },
        }
    }

    fn sorting(&self) -> Option<(String, bool)> {
        Some(self.sort.get())
    }

    fn sort(&self, column: &str) {
        self.sort.click(column, &["name", "status", "group", "program"]);
        self.redraw.run();
    }

    fn selected(&self, rows: &[usize]) {
        let chosen = rows.first().and_then(|&r| self.service(r)).map(|s| (s.domain, s.label));
        self.selected.replace(chosen);
        tools_changed();
    }

    fn menu(&self, row: usize) -> Option<Menu> {
        let s = self.service(row)?;
        let menu = Menu::new(app().mtm);
        let running = s.pid.is_some();
        for (title, action, on) in [
            (l("Başlat", "Start"), ServiceAction::Start, !running),
            (l("Durdur", "Stop"), ServiceAction::Stop, running),
            (l("Yeniden başlat", "Restart"), ServiceAction::Restart, running),
        ] {
            let service = s.clone();
            menu.item(title, move || control(service.clone(), action)).enabled(on);
        }
        menu.separator();
        if let Some(pid) = s.pid {
            menu.item(l("Ayrıntılara git", "Go to details"), move || {
                app().show(PageId::Details);
                pages::details::select(pid);
            });
        }
        if let Some(program) = s.program.clone() {
            menu.item(l("Dosya konumunu aç", "Open file location"), move || actions::show_file(program.clone()));
        }
        if let Some(plist) = s.plist.clone() {
            menu.item(l("Tanım dosyasını göster", "Show definition file"), move || actions::show_file(plist.clone()));
        }
        let label = s.label.clone();
        menu.item(l("Adını kopyala", "Copy name"), move || copy_text(&label));
        menu.item(l("Çevrimiçi ara", "Search online"), move || search_online(&s.label));
        Some(menu)
    }
}
