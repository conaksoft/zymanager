//! App history: what each app has used since recording began.

use std::cell::{Cell as StdCell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2_app_kit::NSView;

use crate::core::fold;
use crate::i18n::l;
use crate::monitor::history::AppUsage;
use crate::ui::app::{app, reveal, search_online};
use crate::ui::canvas::{Align, Canvas, Painter, id_of, style};
use crate::ui::control::Menu;
use crate::ui::delegate::Tool;
use crate::ui::dialogs::{self, Ask};
use crate::ui::layout::Frames;
use crate::ui::parts::{Message, Overlay, Redraw, stack};
use crate::ui::table::{Cell, Options, Row, Sorting, Source, Table, app_icon, column, heat};
use crate::ui::theme::{self, Tone};
use crate::ui::window::Page;
use crate::{fmt, settings, t};

pub struct HistoryPage {
    view: Retained<Frames>,
    state: Rc<State>,
}

struct State {
    rows: RefCell<Vec<AppUsage>>,
    totals: StdCell<[u64; 5]>,
    /// Command-line programs too, not only apps.
    all: StdCell<bool>,
    sort: Sorting,
    query: RefCell<String>,
    redraw: Redraw,
}

const COLUMNS: [&str; 5] = ["cpu", "gpu", "disk", "received", "sent"];
const ALL: &str = "historyShowsAll";

/// Something the user opens, not a part of macOS that merely comes as a bundle (Dock, loginwindow…).
fn is_app(a: &AppUsage) -> bool {
    a.bundle.as_ref().is_some_and(|b| !b.starts_with("/System/Library") || b.ends_with("Finder.app"))
}

fn figures(a: &AppUsage) -> [u64; 5] {
    [a.usage.cpu, a.usage.gpu, a.usage.disk, a.usage.received, a.usage.sent]
}

impl HistoryPage {
    pub fn new() -> HistoryPage {
        let mtm = app().mtm;
        let columns = vec![
            column("name", l("Ad", "Name"), 320.0, Align::Left),
            column("cpu", l("CPU süresi", "CPU time"), 110.0, Align::Right),
            column("gpu", l("GPU süresi", "GPU time"), 110.0, Align::Right),
            column("disk", "Disk", 110.0, Align::Right),
            column("received", l("İndirilen", "Downloaded"), 110.0, Align::Right),
            column("sent", l("Yüklenen", "Uploaded"), 110.0, Align::Right),
        ];
        let table = Table::new(mtm, columns, Options { name: "history", header: 28.0, ..Default::default() });
        let state = Rc::new(State {
            rows: RefCell::default(),
            totals: StdCell::default(),
            all: StdCell::new(settings::bool(ALL, false)),
            sort: Sorting::new("history", "cpu", true),
            query: RefCell::default(),
            redraw: Redraw::default(),
        });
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
            overlay.show(state.rows.borrow().is_empty().then(|| {
                if query.is_empty() {
                    Message::empty("clock.arrow.circlepath", l("Henüz kayıt yok", "Nothing recorded yet"),
                        l("ZyManager açık kaldıkça uygulamaların kullandıkları burada birikir.", "What apps use adds up here while ZyManager is open."))
                } else {
                    Message::nothing_found()
                }
            }));
        });
        HistoryPage { view, state }
    }
}

impl Page for HistoryPage {
    fn view(&self) -> Retained<NSView> {
        self.view.clone().into_super()
    }

    fn subtitle(&self) -> String {
        fmt::items(self.state.rows.borrow().len(), "uygulama", "app", "apps")
    }

    fn tools(&self) -> Vec<Tool> {
        vec![Tool::new("clear", l("Geçmişi sil", "Delete history"), "trash", ask_to_clear)]
    }

    fn search_prompt(&self) -> Option<String> {
        Some(l("Uygulama ara", "Search apps").into())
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
}

fn ask_to_clear() {
    dialogs::confirm(
        Ask {
            title: l("Uygulama geçmişi silinsin mi?", "Delete the app history?").into(),
            text: l("Biriken kullanım bilgileri silinir ve kayıt şimdiden itibaren yeniden başlar. Uygulamalara bir şey olmaz.",
                    "The recorded figures are deleted and recording starts over from now. Nothing happens to the apps.").into(),
            button: l("Sil", "Delete").into(),
            destructive: true,
            remember: None,
        },
        || {
            app().live.borrow_mut().history.clear();
            app().data_changed();
        },
    );
}

fn paint_strip(p: &mut Painter, state: &Rc<State>) -> f64 {
    let since = fmt::date_time(app().live.borrow().history.since);
    let text = t!("{since} tarihinden beri, ZyManager açıkken kaydedilenler. Pencere kapalıyken de sürer.",
                  "Recorded since {since} while ZyManager is open, even with its window closed.");
    let shared = state.clone();
    let titles = [l("Uygulamalar", "Apps"), l("Tüm işlemler", "All processes")];
    let left = p.segments(id_of("kind"), 16.0, 10.0, &titles, state.all.get() as usize, move |i| {
        shared.all.set(i == 1);
        settings::set_bool(ALL, i == 1);
        shared.redraw.run();
    });
    let x = 16.0 + left + 16.0;
    p.text(x, 14.5, p.width - x - 16.0, &text, &style(theme::CALLOUT, Tone::Secondary));
    p.line(0.0, 43.0, p.width);
    44.0
}

impl State {
    fn rebuild(&self) {
        let app = app();
        let live = app.live.borrow();
        let query = self.query.borrow();
        let mut rows: Vec<AppUsage> = live.history.apps.values()
            .filter(|a| (self.all.get() || is_app(a)) && (query.is_empty() || fold(&a.name).contains(&*query)))
            .cloned()
            .collect();
        let (column, _) = self.sort.get();
        let index = COLUMNS.iter().position(|c| *c == column);
        rows.sort_by(|a, b| {
            let by_name = || fold(&a.name).cmp(&fold(&b.name));
            let ordering = index.map_or_else(by_name, |i| figures(a)[i].cmp(&figures(b)[i]));
            self.sort.directed(ordering).then_with(by_name).then_with(|| a.bundle.cmp(&b.bundle))
        });
        let mut totals = [0; 5];
        for app in &rows {
            for (total, n) in totals.iter_mut().zip(figures(app)) {
                *total += n;
            }
        }
        self.totals.set(totals);
        self.rows.replace(rows);
    }
}

impl Source for State {
    fn len(&self) -> usize {
        self.rows.borrow().len()
    }

    fn row(&self, row: usize) -> Row {
        let rows = self.rows.borrow();
        let id = rows[row].bundle.as_ref().map_or_else(|| id_of(&rows[row].name), |b| id_of(&b.to_string_lossy()));
        Row { id, height: 30.0, selectable: true }
    }

    fn cell(&self, row: usize, column: &str) -> Cell {
        let rows = self.rows.borrow();
        let Some(a) = rows.get(row) else { return Cell::default() };
        let Some(i) = COLUMNS.iter().position(|c| *c == column) else {
            return Cell { icon: Some(app_icon(a.bundle.as_deref(), "terminal")), icon_size: 20.0, ..Cell::text(a.name.clone()) };
        };
        let (n, total) = (figures(a)[i], self.totals.get()[i]);
        let text = if i < 2 { fmt::cpu_time(n) } else if n == 0 { "0 MB".into() } else { fmt::file_size(n) };
        Cell::text(text).heat(heat(n as f64 / total.max(1) as f64))
    }

    fn sorting(&self) -> Option<(String, bool)> {
        Some(self.sort.get())
    }

    fn sort(&self, column: &str) {
        self.sort.click(column, &["name"]);
        self.redraw.run();
    }

    fn menu(&self, row: usize) -> Option<Menu> {
        let a = self.rows.borrow().get(row)?.clone();
        let menu = Menu::new(app().mtm);
        if let Some(bundle) = a.bundle {
            menu.item(l("Finder'da göster", "Show in Finder"), move || reveal(&[bundle.clone()]));
        }
        menu.item(l("Çevrimiçi ara", "Search online"), move || search_online(&a.name));
        Some(menu)
    }
}
