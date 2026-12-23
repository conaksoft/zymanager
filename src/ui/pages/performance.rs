//! Performance: a list of the Mac's parts with small graphs, and the chosen one in detail.

use std::cell::{Cell as StdCell, RefCell};
use std::rc::{Rc, Weak};

use objc2::rc::Retained;
use objc2_app_kit::NSView;

use crate::i18n::l;
use crate::monitor::groups::Section;
use crate::monitor::system::{Disk, Net, NetKind, Pressure, System};
use crate::ui::app::{app, copy_text};
use crate::ui::canvas::{Canvas, Graph, Painter, Rect, Series, id_of, rect, style};
use crate::ui::control::Menu;
use crate::ui::delegate::Tool;
use crate::ui::layout::Frames;
use crate::ui::parts::split;
use crate::ui::state::{Live, graph_span};
use crate::ui::theme::{self, Color, Tone, Weight, font, rounded};
use crate::ui::window::{Page, PageId};
use crate::ui::{actions, state};
use crate::{fmt, settings, t};

#[derive(Clone, PartialEq, Debug)]
enum Part {
    Cpu,
    Memory,
    Disk(String),
    Net(String),
    Gpu,
}

pub struct PerformancePage {
    view: Retained<Frames>,
    list: Retained<Canvas>,
    detail: Retained<Canvas>,
}

struct State {
    part: RefCell<Part>,
    per_core: StdCell<bool>,
    kernel: StdCell<bool>,
    refresh: RefCell<Option<Rc<dyn Fn()>>>,
}

const LIST: f64 = 236.0;
const PER_CORE: &str = "cpuGraphPerCore";
const KERNEL: &str = "cpuGraphKernel";
const LAST_PART: &str = "performancePart";

impl Part {
    fn key(&self) -> String {
        match self {
            Part::Cpu => "cpu".into(),
            Part::Memory => "memory".into(),
            Part::Gpu => "gpu".into(),
            Part::Disk(id) => format!("disk:{id}"),
            Part::Net(id) => format!("net:{id}"),
        }
    }

    fn from_key(key: &str) -> Part {
        match key.split_once(':') {
            Some(("disk", id)) => Part::Disk(id.into()),
            Some(("net", id)) => Part::Net(id.into()),
            _ if key == "memory" => Part::Memory,
            _ if key == "gpu" => Part::Gpu,
            _ => Part::Cpu,
        }
    }

    /// Task Manager gives each part its own colour.
    fn tint(&self) -> Tone {
        match self {
            Part::Cpu => Tone::CyanInk,
            Part::Memory => Tone::VioletInk,
            Part::Disk(_) => Tone::Android,
            Part::Net(_) => Tone::Homebrew,
            Part::Gpu => Tone::Apps,
        }
    }
}

impl PerformancePage {
    pub fn new() -> PerformancePage {
        let mtm = app().mtm;
        let (list_scroll, list) = Canvas::scrolling(mtm);
        let (detail_scroll, detail) = Canvas::scrolling(mtm);
        let state = Rc::new(State {
            part: RefCell::new(Part::from_key(&settings::string(LAST_PART).unwrap_or_default())),
            per_core: StdCell::new(settings::bool(PER_CORE, false)),
            kernel: StdCell::new(settings::bool(KERNEL, false)),
            refresh: RefCell::new(None),
        });
        CURRENT.with(|c| c.replace(Rc::downgrade(&state)));
        let (a, b) = (list.clone(), detail.clone());
        state.refresh.replace(Some(Rc::new(move || {
            a.refresh();
            b.refresh();
        })));
        let shared = state.clone();
        list.set_paint(move |p| paint_list(p, &shared));
        let shared = state.clone();
        detail.set_paint(move |p| paint_detail(p, &shared));
        let view = split(mtm, &list_scroll, &detail_scroll, |_| LIST);
        PerformancePage { view, list, detail }
    }
}

impl Page for PerformancePage {
    fn view(&self) -> Retained<NSView> {
        self.view.clone().into_super()
    }

    fn subtitle(&self) -> String {
        let app = app();
        let live = app.live.borrow();
        let up = fmt::uptime(live.system.cpu.uptime);
        t!("Çalışma süresi {up}", "Up time {up}")
    }

    fn tools(&self) -> Vec<Tool> {
        vec![
            Tool::new("run", l("Yeni görev çalıştır", "Run new task"), "plus.app", actions::run_new_task),
            Tool::new("copy", l("Kopyala", "Copy"), "doc.on.doc", || {
                copy_text(&summary(&app().live.borrow()));
                app().notify(state::Notice::done(l("Performans özeti kopyalandı.", "Performance summary copied.").into()));
            }),
        ]
    }

    fn sample(&self) {
        self.refresh();
    }

    fn refresh(&self) {
        self.list.refresh();
        self.detail.refresh();
    }
}

thread_local! {
    static CURRENT: RefCell<Weak<State>> = const { RefCell::new(Weak::new()) };
}

/// Shows one part of the Mac: "cpu", "memory", "gpu", "disk:…" or "net:…".
pub fn open(part: &str) {
    settings::set_string(LAST_PART, part);
    if let Some(state) = CURRENT.with(|c| c.borrow().upgrade()) {
        state.choose(Part::from_key(part));
    }
    app().show(PageId::Performance);
}

/// One of the Mac's parts in a few words with a small graph, for the overview and the menu bar.
pub struct Brief {
    pub key: String,
    pub title: String,
    pub value: String,
    pub detail: String,
    pub tint: Tone,
    max: f64,
    series: Vec<Series>,
}

impl Brief {
    pub fn graph(&self, live: &Live, span: f64, r: Rect) -> Graph {
        Plotter { live, span }.graph(r, self.tint, self.max, self.series.clone(), false)
    }
}

pub fn briefs(live: &Live, span: f64) -> Vec<Brief> {
    let (s, plot) = (&live.system, Plotter { live, span });
    let brief = |part: Part, title: &str, value: String, detail: String, max: f64, series: Vec<Series>| Brief { key: part.key(), title: title.into(), value, detail, tint: part.tint(), max, series };
    let mut all = Vec::new();
    let processes = fmt::items(s.cpu.processes as usize, "işlem", "process", "processes");
    all.push(brief(Part::Cpu, "CPU", fmt::percent(s.cpu.total as f64, 0), processes, 100.0, vec![plot.series(Part::Cpu.tint(), |s| s.cpu.total as f64)]));
    let m = &s.memory;
    let (used, all_memory, swap) = (fmt::number(gb(m.used()), 1), fmt::memory(m.physical), fmt::memory(m.swap_used));
    all.push(brief(Part::Memory, l("Bellek", "Memory"), format!("{used}/{all_memory}"), format!("{} · swap {swap}", m.pressure.title()), 100.0,
        vec![plot.series(Part::Memory.tint(), |s| s.memory.percent() as f64)]));
    // The disk macOS runs from; an external one has its place on the Performance page.
    if let Some(d) = s.disks.iter().find(|d| d.is_system()).or(s.disks.first()) {
        let (part, id) = (Part::Disk(d.id.clone()), d.id.clone());
        all.push(brief(part.clone(), "Disk", fmt::percent(d.active as f64, 0), fmt::rate(d.read + d.write), 100.0, vec![plot.series(part.tint(), move |s| disk(s, &id).map_or(0.0, |d| d.active as f64))]));
    }
    if let Some(n) = s.nets.iter().find(|n| n.ipv4.is_some() && n.kind != NetKind::Vpn).or(s.nets.first()) {
        let (part, id) = (Part::Net(n.id.clone()), n.id.clone());
        let series = vec![plot.series(part.tint(), move |s| net(s, &id).map_or(0.0, |n| n.received + n.sent))];
        all.push(brief(part, &n.name, format!("↓ {}", fmt::bits(n.received)), format!("↑ {}", fmt::bits(n.sent)), scale(highest(&series), 12_500.0), series));
    }
    if let Some(g) = &s.gpu {
        all.push(brief(Part::Gpu, "GPU", fmt::percent(g.usage as f64, 0), g.name.clone(), 100.0, vec![plot.series(Part::Gpu.tint(), |s| s.gpu.as_ref().map_or(0.0, |g| g.usage as f64))]));
    }
    all
}

impl State {
    fn choose(&self, part: Part) {
        settings::set_string(LAST_PART, &part.key());
        self.part.replace(part);
        self.update();
    }

    fn update(&self) {
        let refresh = self.refresh.borrow().clone();
        if let Some(refresh) = refresh {
            refresh();
        }
    }
}

// Reading values out of a system sample

fn disk<'a>(s: &'a System, id: &str) -> Option<&'a Disk> {
    s.disks.iter().find(|d| d.id == id)
}

fn net<'a>(s: &'a System, id: &str) -> Option<&'a Net> {
    s.nets.iter().find(|n| n.id == id)
}

/// The next "round" number above a value, for graph scales.
fn scale(value: f64, floor: f64) -> f64 {
    let value = value.max(floor);
    let power = 10f64.powf(value.log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * power).find(|s| *s >= value).unwrap_or(value)
}

struct Plotter<'a> {
    live: &'a Live,
    span: f64,
}

impl Plotter<'_> {
    fn series(&self, tint: Tone, value: impl Fn(&System) -> f64) -> Series {
        Series { points: self.live.timeline.points(self.span, value), color: tint.into(), fill: Some(tint.alpha(0.18)), dashed: false }
    }

    fn graph(&self, r: Rect, tint: Tone, max: f64, series: Vec<Series>, large: bool) -> Graph {
        let grid = if !large { (0, 0) } else if r.h > 120.0 { (10, 10) } else { (10, 4) };
        Graph { rect: r, series, max, span: self.span, color: tint.into(), grid, phase: self.live.timeline.phase() }
    }
}

fn highest(series: &[Series]) -> f64 {
    series.iter().flat_map(|s| s.points.iter().map(|p| p.1)).fold(0.0, f64::max)
}

// List

fn paint_list(p: &mut Painter, state: &Rc<State>) -> f64 {
    let app = app();
    let live = app.live.borrow();
    let s = &live.system;
    let plot = Plotter { live: &live, span: graph_span(app.speed()) };
    let mut y = 10.0;

    let ghz = s.cpu.mhz.map(|m| format!("  {} GHz", fmt::number(m as f64 / 1000.0, 2))).unwrap_or_default();
    let mut rows: Vec<(Part, String, String, String, f64, Vec<Series>)> = Vec::new();
    rows.push((Part::Cpu, "CPU".into(), format!("{}{ghz}", fmt::percent(s.cpu.total as f64, 0)), String::new(), 100.0,
        vec![plot.series(Part::Cpu.tint(), |s| s.cpu.total as f64)]));
    let m = &s.memory;
    rows.push((Part::Memory, l("Bellek", "Memory").into(),
        format!("{}/{} ({})", fmt::number(gb(m.used()), 1), fmt::memory(m.physical), fmt::percent(m.percent() as f64, 0)), String::new(), 100.0,
        vec![plot.series(Part::Memory.tint(), |s| s.memory.percent() as f64)]));
    for (i, d) in s.disks.iter().enumerate() {
        let part = Part::Disk(d.id.clone());
        let kind = if d.external { l("Harici", "External") } else if d.solid_state == Some(false) { "HDD" } else { "SSD" };
        let id = d.id.clone();
        rows.push((part.clone(), format!("Disk {i}"), d.title(), format!("{kind}  {}", fmt::percent(d.active as f64, 0)), 100.0,
            vec![plot.series(part.tint(), move |s| disk(s, &id).map_or(0.0, |d| d.active as f64))]));
    }
    for n in &s.nets {
        let part = Part::Net(n.id.clone());
        let (id, id2) = (n.id.clone(), n.id.clone());
        let received = plot.series(part.tint(), move |s| net(s, &id).map_or(0.0, |n| n.received));
        let mut sent = plot.series(part.tint(), move |s| net(s, &id2).map_or(0.0, |n| n.sent));
        (sent.fill, sent.dashed) = (None, true);
        let series = vec![received, sent];
        let max = scale(highest(&series), 12_500.0);
        rows.push((part, n.name.clone(), n.id.clone(), format!("↑ {}  ↓ {}", fmt::bits(n.sent), fmt::bits(n.received)), max, series));
    }
    if let Some(g) = &s.gpu {
        rows.push((Part::Gpu, "GPU".into(), g.name.clone(), fmt::percent(g.usage as f64, 0), 100.0,
            vec![plot.series(Part::Gpu.tint(), |s| s.gpu.as_ref().map_or(0.0, |g| g.usage as f64))]));
    }

    let chosen = state.part.borrow().clone();
    for (part, title, line1, line2, max, series) in rows {
        let r = rect(8.0, y, p.width - 16.0, 66.0);
        let id = id_of(&part.key());
        if part == chosen {
            p.fill(r, 8.0, Tone::Primary.alpha(0.09));
        } else {
            p.on_hover(id, |p| p.fill(r, 8.0, Tone::Primary.alpha(0.045)));
        }
        p.graph(plot.graph(rect(r.x + 8.0, y + 10.0, 66.0, 46.0), part.tint(), max, series, false));
        let (x, w) = (r.x + 84.0, r.w - 92.0);
        let mut ty = y + if line2.is_empty() { 15.0 } else { 8.0 };
        ty += p.text(x, ty, w, &title, &style(theme::BODY_MEDIUM, Tone::Label).middle()) + 2.0;
        ty += p.text(x, ty, w, &line1, &style(theme::CAPTION, Tone::Secondary)) + 1.0;
        p.text(x, ty, w, &line2, &style(theme::CAPTION, Tone::Secondary));
        let shared = state.clone();
        p.click(id, r, &format!("{title}, {line1} {line2}"), move || shared.choose(part.clone()));
        y += 70.0;
    }
    y + 8.0
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / 1_073_741_824.0
}

// Detail

const X: f64 = 24.0;

fn heading(p: &mut Painter, title: &str, model: &str) -> f64 {
    let big = style(rounded(24, Weight::Semibold), Tone::Label);
    let w = p.width - 2.0 * X;
    let title_w = big.size(title, 2000.0).width.min(w * 0.6);
    let h = p.text(X, 18.0, title_w + 2.0, title, &big);
    p.text(X + title_w + 16.0, 18.0 + h - 21.0, w - title_w - 16.0, model, &style(font(14, Weight::Regular), Tone::Secondary).right().middle());
    18.0 + h + 12.0
}

fn caption(p: &mut Painter, y: f64, left: &str, right: &str) -> f64 {
    let small = style(theme::CAPTION, Tone::Secondary);
    let w = p.width - 2.0 * X;
    let h = p.text(X, y, w * 0.7, left, &small);
    p.text(X, y, w, right, &small.right()).max(h) + 4.0
}

fn seconds(span: f64) -> String {
    if span >= 120.0 {
        let m = span as u64 / 60;
        t!("{m} dakika", "{m} minutes")
    } else {
        let s = span as u64;
        t!("{s} saniye", "{s} seconds")
    }
}

/// Big figures on the left, facts that rarely change on the right, as in Task Manager.
/// In a narrow window the facts go below, in two columns.
fn figures(p: &mut Painter, top: f64, big: &[(&str, String)], facts: &[(&str, String)]) -> f64 {
    let w = p.width - 2.0 * X;
    let stacked = w < 560.0;
    let facts_w = if facts.is_empty() || stacked { 0.0 } else { (w * 0.44).clamp(250.0, 360.0) };
    let columns = if stacked { (w / 145.0).floor().clamp(2.0, 4.0) as usize } else if w - facts_w > 400.0 { 3 } else { 2 };
    let cell = (w - facts_w - if stacked { 0.0 } else { 16.0 }) / columns as f64;
    let mut y = top;
    for row in big.chunks(columns) {
        for (i, (label, value)) in row.iter().enumerate() {
            let x = X + i as f64 * cell;
            let h = p.text(x, y, cell - 8.0, label, &style(theme::CAPTION, Tone::Secondary));
            let size = |points: u16| style(rounded(points, Weight::Medium), Tone::Label);
            let fits = size(19).size(value, 1000.0).width <= cell - 8.0;
            p.text(x, y + h + 1.0, cell - 8.0, value, &size(if fits { 19 } else { 16 }));
        }
        y += 52.0;
    }
    let across = if stacked { 2 } else { 1 };
    let (fact_w, label_w) = if stacked { (w / 2.0 - 8.0, w * 0.27) } else { (facts_w, facts_w * 0.5) };
    let mut fy = if stacked { y + 4.0 } else { top };
    for row in facts.chunks(across) {
        let mut height: f64 = 15.0;
        for (i, (label, value)) in row.iter().enumerate() {
            let x = if stacked { X + i as f64 * (fact_w + 16.0) } else { X + w - facts_w };
            p.text(x, fy, label_w, label, &style(theme::CALLOUT, Tone::Secondary));
            height = height.max(p.text(x + label_w, fy, fact_w - label_w, value, &style(theme::CALLOUT_MEDIUM, Tone::Label).middle()));
        }
        fy += height + 5.0;
    }
    y.max(fy) + 6.0
}

fn paint_detail(p: &mut Painter, state: &Rc<State>) -> f64 {
    let app = app();
    let live = app.live.borrow();
    let plot = Plotter { live: &live, span: graph_span(app.speed()) };
    let part = state.part.borrow().clone();
    match &part {
        Part::Memory => paint_memory(p, &plot),
        Part::Disk(id) if disk(&live.system, id).is_some() => paint_disk(p, &plot, id),
        Part::Net(id) if net(&live.system, id).is_some() => paint_net(p, &plot, id),
        Part::Gpu if live.system.gpu.is_some() => paint_gpu(p, &plot),
        // The disk or adapter that was shown is gone.
        _ => paint_cpu(p, &plot, state),
    }
}

/// Room for the main graph: what the window has left after the figures.
fn main_height(p: &Painter, below: f64) -> f64 {
    (p.visible_height - below).clamp(170.0, 420.0)
}

fn paint_cpu(p: &mut Painter, plot: &Plotter, state: &Rc<State>) -> f64 {
    let (s, info, tint) = (&plot.live.system, &plot.live.cpu, Tone::CyanInk);
    let mut y = heading(p, "CPU", &info.name);
    let w = p.width - 2.0 * X;
    let per_core = state.per_core.get();
    y += caption(p, y, if per_core { l("Çekirdek başına kullanım, %", "% utilization per core") } else { l("Kullanım, %", "% utilization") }, &fmt::percent(100.0, 0));
    let height = main_height(p, 345.0);
    let kernel = state.kernel.get();
    if per_core {
        let n = info.logical.max(1) as usize;
        let across = if n <= 4 { 2 } else if n <= 12 { 4 } else { 6 };
        let down = n.div_ceil(across);
        let (gw, gh) = ((w - 8.0 * (across - 1) as f64) / across as f64, (height - 8.0 * (down - 1) as f64) / down as f64);
        for i in 0..n {
            let r = rect(X + (i % across) as f64 * (gw + 8.0), y + (i / across) as f64 * (gh + 8.0), gw, gh);
            // macOS numbers the efficiency cores first.
            let efficient = (i as u32) < info.efficiency;
            let tone = if efficient { Tone::TealInk } else { tint };
            // Before the first measurement there are no figures at all.
            let used = move |s: &System| s.cpu.cores.get(i).copied().unwrap_or(0.0) as f64;
            let mut series = vec![plot.series(tone, used)];
            if kernel {
                series.push(plot.series(tone, move |s| s.cpu.cores_kernel.get(i).copied().unwrap_or(0.0) as f64));
            }
            p.graph(plot.graph(r, tone, 100.0, series, gh > 60.0));
            let name = if info.efficiency == 0 { String::new() } else if efficient { format!("E{}", i + 1) } else { format!("P{}", i as u32 - info.efficiency + 1) };
            p.text(r.x + 7.0, r.y + 5.0, gw - 14.0, &format!("{name}  {}", fmt::percent(used(s), 0)), &style(theme::CAPTION_MEDIUM, Tone::Label));
        }
    } else {
        let mut series = vec![plot.series(tint, |s| s.cpu.total as f64)];
        if kernel {
            series.push(plot.series(tint, |s| s.cpu.kernel as f64));
        }
        p.graph(plot.graph(rect(X, y, w, height), tint, 100.0, series, true));
    }
    let shared = state.clone();
    p.menu(id_of("graph"), rect(X, y, w, height), move || graph_menu(&shared).menu);
    y += height + 4.0;
    y += caption(p, y, &seconds(plot.span), "0") + 6.0;

    // Which graph
    let shared = state.clone();
    let titles = [l("Genel kullanım", "Overall"), l("Çekirdekler", "Cores")];
    let used = p.segments(id_of("cores"), X, y, &titles, per_core as usize, move |i| {
        shared.per_core.set(i == 1);
        settings::set_bool(PER_CORE, i == 1);
        shared.update();
    });
    let shared = state.clone();
    let label = l("Çekirdek (kernel) süresi", "Show kernel times");
    p.checkbox(X + used + 18.0, y + 4.5, kernel);
    let lw = p.text_run(X + used + 40.0, y + 4.5, label, &style(theme::CALLOUT, Tone::Label));
    p.click(id_of("kernel"), rect(X + used + 14.0, y, lw + 32.0, 24.0), label, move || {
        shared.kernel.set(!shared.kernel.get());
        settings::set_bool(KERNEL, shared.kernel.get());
        shared.update();
    });
    p.role(crate::ui::canvas::Role::Check(kernel));
    y += 42.0;

    let c = &s.cpu;
    let mut big = vec![(l("Kullanım", "Utilization"), fmt::percent(c.total as f64, 0))];
    if let Some(mhz) = c.mhz {
        big.push((l("Hız", "Speed"), format!("{} GHz", fmt::number(mhz as f64 / 1000.0, 2))));
    }
    if let Some(watts) = c.watts {
        big.push((l("Güç", "Power"), fmt::watts(watts as f64)));
    }
    big.push((l("İşlemler", "Processes"), fmt::count(c.processes as u64)));
    big.push((l("İş parçacıkları", "Threads"), fmt::count(c.threads as u64)));
    big.push((l("Açık dosyalar", "Open files"), fmt::count(c.open_files as u64)));
    big.push((l("Çalışma süresi", "Up time"), fmt::uptime(c.uptime)));
    let cores = if info.efficiency > 0 { format!("{} ({}P + {}E)", info.cores, info.performance, info.efficiency) } else { info.cores.to_string() };
    let mut facts = Vec::new();
    if let Some(top) = max_clock(info.base_mhz) {
        facts.push((l("En yüksek hız:", "Top speed:"), format!("{} GHz", fmt::number(top as f64 / 1000.0, 2))));
    }
    facts.push((l("Çekirdek:", "Cores:"), cores));
    facts.push((l("Mantıksal işlemci:", "Logical processors:"), info.logical.to_string()));
    facts.push((l("Sanallaştırma:", "Virtualization:"), if info.virtualization { l("Etkin", "Enabled") } else { l("Desteklenmiyor", "Not supported") }.into()));
    facts.push((l("L1 önbellek:", "L1 cache:"), fmt::memory(info.l1)));
    facts.push((l("L2 önbellek:", "L2 cache:"), fmt::memory(info.l2)));
    if info.l3 > 0 {
        facts.push((l("L3 önbellek:", "L3 cache:"), fmt::memory(info.l3)));
    }
    facts.push((l("Isıl durum:", "Thermal state:"), thermal().into()));
    figures(p, y, &big, &facts)
}

fn graph_menu(state: &Rc<State>) -> Menu {
    let menu = Menu::new(app().mtm);
    for (title, per_core) in [(l("Genel kullanım", "Overall utilization"), false), (l("Çekirdekler", "Logical processors"), true)] {
        let shared = state.clone();
        menu.item(title, move || {
            shared.per_core.set(per_core);
            settings::set_bool(PER_CORE, per_core);
            shared.update();
        })
        .checked(state.per_core.get() == per_core);
    }
    menu.separator();
    let shared = state.clone();
    menu.item(l("Çekirdek (kernel) sürelerini göster", "Show kernel times"), move || {
        shared.kernel.set(!shared.kernel.get());
        settings::set_bool(KERNEL, shared.kernel.get());
        shared.update();
    })
    .checked(state.kernel.get());
    menu.item(l("Kopyala", "Copy"), || copy_text(&summary(&app().live.borrow())));
    menu
}

fn max_clock(base: Option<f32>) -> Option<f32> {
    thread_local!(static TOP: Option<f32> = crate::monitor::power::Clocks::read().performance.last().copied());
    TOP.with(|t| *t).or(base)
}

fn thermal() -> &'static str {
    use objc2_foundation::{NSProcessInfo, NSProcessInfoThermalState as T};
    match NSProcessInfo::processInfo().thermalState() {
        T::Nominal => l("Normal", "Normal"),
        T::Fair => l("Ilık", "Fair"),
        T::Serious => l("Sıcak; yavaşlatılıyor", "Hot; slowed down"),
        _ => l("Kritik; çok yavaşlatılıyor", "Critical; slowed heavily"),
    }
}

fn paint_memory(p: &mut Painter, plot: &Plotter) -> f64 {
    let (m, tint) = (&plot.live.system.memory, Tone::VioletInk);
    let mut y = heading(p, l("Bellek", "Memory"), &fmt::memory(m.physical));
    let w = p.width - 2.0 * X;
    y += caption(p, y, l("Bellek kullanımı", "Memory usage"), &fmt::memory(m.physical));
    let advice = advice(plot.live);
    let height = main_height(p, 420.0 + if advice.is_some() { 70.0 } else { 0.0 });
    p.graph(plot.graph(rect(X, y, w, height), tint, 100.0, vec![plot.series(tint, |s| s.memory.percent() as f64)], true));
    y += height + 4.0;
    y += caption(p, y, &seconds(plot.span), "0") + 8.0;

    y += caption(p, y, l("Bellek bileşimi", "Memory composition"), "");
    let share = |bytes: u64| bytes as f64 / m.physical.max(1) as f64;
    let cached = m.cached.min(m.available());
    let parts: [(&str, u64, Color); 5] = [
        (l("Uygulamalar", "Apps"), m.apps, Tone::CyanInk.into()),
        (l("Sistem (wired)", "System (wired)"), m.wired, Tone::Violet.into()),
        (l("Sıkıştırılmış", "Compressed"), m.compressed, Tone::Amber.into()),
        (l("Önbellek", "Cached"), cached, Tone::Primary.alpha(0.22)),
        (l("Boş", "Free"), m.available() - cached, Tone::Primary.alpha(0.08)),
    ];
    p.bar(rect(X, y, w, 16.0), parts[..4].iter().map(|(_, bytes, color)| (share(*bytes), *color)).collect());
    y += 24.0;
    let legends: Vec<_> = parts.iter().map(|(label, bytes, color)| (*color, *label, Some(fmt::memory(*bytes)))).collect();
    y += p.legends(X, y, w, &legends, Tone::Secondary) + 14.0;

    if let Some(advice) = advice {
        let card = p.begin_card();
        p.symbol(rect(X + 14.0, y + 12.0, 20.0, 20.0), "lightbulb.fill", 15.0, Weight::Medium, Tone::AmberInk);
        let h = p.text(X + 46.0, y + 13.0, w - 62.0, &advice, &style(theme::CALLOUT, Tone::Label).wrap()).max(18.0) + 26.0;
        p.end_card_tinted(card, rect(X, y, w, h), Tone::Amber.alpha(0.10), Tone::Amber.alpha(0.28));
        y += h + 16.0;
    }

    let compressed = fmt::number(gb(m.compressed), 1);
    let used = format!("{} GB ({compressed} GB)", fmt::number(gb(m.used()), 1));
    let big = [
        (l("Kullanımda (sıkıştırılmış)", "In use (compressed)"), used),
        (l("Kullanılabilir", "Available"), fmt::memory(m.available())),
        (l("Önbelleğe alınmış", "Cached"), fmt::memory(m.cached)),
        ("Swap", fmt::memory(m.swap_used)),
        (l("Bellek basıncı", "Memory pressure"), m.pressure.title().to_string()),
    ];
    let facts = [
        (l("Ayrılmış swap:", "Swap allocated:"), fmt::memory(m.swap_total)),
        (l("Swap'ten okuma:", "Swap in:"), fmt::rate(m.swap_in)),
        (l("Swap'e yazma:", "Swap out:"), fmt::rate(m.swap_out)),
        (l("Sistem (wired):", "Wired:"), fmt::memory(m.wired)),
        (l("Sıkıştırma kazancı:", "Saved by compression:"), fmt::memory(m.compressed_from.saturating_sub(m.compressed))),
    ];
    figures(p, y, &big, &facts)
}

/// Points at the apps whose closing would help most, instead of a fake "free RAM" button.
pub fn advice(live: &Live) -> Option<String> {
    let m = &live.system.memory;
    if m.pressure == Pressure::Normal && !m.swap_heavy() {
        return None;
    }
    let own = std::process::id() as i32;
    let mut apps: Vec<_> = live.groups.iter().filter(|g| g.section == Section::Apps && g.leader != own && !g.bundle.as_ref().is_some_and(|b| b.starts_with("/System"))).collect();
    apps.sort_by_key(|g| std::cmp::Reverse(g.load.memory));
    apps.truncate(2);
    if apps.is_empty() {
        return None;
    }
    let names = apps.iter().map(|g| format!("{} ({})", g.name, fmt::memory(g.load.memory))).collect::<Vec<_>>().join(l(" ve ", " and "));
    let gain = fmt::memory(apps.iter().map(|g| g.load.memory).sum());
    let swap = fmt::memory(m.swap_used);
    let reason = if m.pressure == Pressure::Normal {
        t!("Swap'te {swap} var; bu hem yavaşlatır hem diskte yer kaplar.", "{swap} is in swap; that slows things down and takes up disk space.")
    } else {
        l("Bellek sıkışık ve macOS swap'e yazıyor.", "Memory is tight and macOS is writing to swap.").to_string()
    };
    Some(t!("{reason} {names} kapatılırsa yaklaşık {gain} boşalır.", "{reason} Quitting {names} would free about {gain}."))
}

fn paint_disk(p: &mut Painter, plot: &Plotter, id: &str) -> f64 {
    let s = &plot.live.system;
    let Some(d) = disk(s, id) else { return 0.0 };
    let index = s.disks.iter().position(|d| d.id == id).unwrap_or(0);
    let tint = Tone::Android;
    let mut y = heading(p, &format!("Disk {index} ({})", d.title()), &d.model);
    let w = p.width - 2.0 * X;
    y += caption(p, y, l("Etkin süre", "Active time"), &fmt::percent(100.0, 0));
    let height = main_height(p, 455.0);
    let key = id.to_string();
    p.graph(plot.graph(rect(X, y, w, height), tint, 100.0, vec![plot.series(tint, move |s| disk(s, &key).map_or(0.0, |d| d.active as f64))], true));
    y += height + 4.0;
    y += caption(p, y, &seconds(plot.span), "0") + 8.0;

    let (a, b) = (id.to_string(), id.to_string());
    let read = plot.series(tint, move |s| disk(s, &a).map_or(0.0, |d| d.read));
    let mut write = plot.series(tint, move |s| disk(s, &b).map_or(0.0, |d| d.write));
    (write.fill, write.dashed) = (None, true);
    let series = vec![read, write];
    let max = scale(highest(&series), 1e6);
    y += caption(p, y, l("Disk aktarım hızı", "Disk transfer rate"), &fmt::rate(max));
    p.graph(plot.graph(rect(X, y, w, 96.0), tint, max, series, true));
    y += 100.0;
    y += caption(p, y, &seconds(plot.span), "0") + 10.0;

    let big = [
        (l("Etkin süre", "Active time"), fmt::percent(d.active as f64, 0)),
        (l("Ortalama yanıt süresi", "Average response time"), format!("{} ms", fmt::number(d.response_ms, 1))),
        (l("Okuma hızı ──", "Read speed ──"), fmt::rate(d.read)),
        (l("Yazma hızı ╌╌", "Write speed ╌╌"), fmt::rate(d.write)),
    ];
    let yes = |on: bool| if on { l("Evet", "Yes") } else { l("Hayır", "No") }.to_string();
    let kind = match d.solid_state {
        Some(true) => "SSD",
        Some(false) => "HDD",
        None => l("Bilinmiyor", "Unknown"),
    };
    let mut facts = vec![(l("Kapasite:", "Capacity:"), fmt::file_size(d.capacity))];
    for v in d.volumes.iter().take(3) {
        facts.push((l("Boş alan:", "Free space:"), if d.volumes.len() > 1 { format!("{} ({})", fmt::file_size(v.available), v.name()) } else { fmt::file_size(v.available) }));
    }
    facts.extend([
        (l("Sistem diski:", "System disk:"), yes(d.is_system())),
        (l("Swap dosyası:", "Page file:"), yes(d.is_system() && s.memory.swap_total > 0)),
        (l("Tür:", "Type:"), if d.connection.is_empty() { kind.into() } else { format!("{kind} ({})", d.connection) }),
        (l("Toplam okunan:", "Read in total:"), fmt::file_size(d.total_read)),
        (l("Toplam yazılan:", "Written in total:"), fmt::file_size(d.total_written)),
    ]);
    figures(p, y, &big, &facts)
}

fn paint_net(p: &mut Painter, plot: &Plotter, id: &str) -> f64 {
    let s = &plot.live.system;
    let Some(n) = net(s, id) else { return 0.0 };
    let tint = Tone::Homebrew;
    let mut y = heading(p, &n.name, &n.id);
    let w = p.width - 2.0 * X;
    let (a, b) = (id.to_string(), id.to_string());
    let received = plot.series(tint, move |s| net(s, &a).map_or(0.0, |n| n.received));
    let mut sent = plot.series(tint, move |s| net(s, &b).map_or(0.0, |n| n.sent));
    (sent.fill, sent.dashed) = (None, true);
    let series = vec![received, sent];
    let max = scale(highest(&series) * 8.0, 100_000.0) / 8.0;
    y += caption(p, y, l("Aktarım hızı", "Throughput"), &fmt::bits(max));
    let height = main_height(p, 330.0);
    p.graph(plot.graph(rect(X, y, w, height), tint, max, series, true));
    y += height + 4.0;
    y += caption(p, y, &seconds(plot.span), "0") + 12.0;

    let big = [(l("Gönderme ╌╌", "Send ╌╌"), fmt::bits(n.sent)), (l("Alma ──", "Receive ──"), fmt::bits(n.received))];
    let kind = match n.kind {
        NetKind::WiFi => "Wi-Fi",
        NetKind::Ethernet => "Ethernet",
        NetKind::Vpn => "VPN",
    };
    let mut facts = vec![(l("Bağdaştırıcı:", "Adapter name:"), n.id.clone()), (l("Bağlantı türü:", "Connection type:"), kind.to_string())];
    if n.link_mbps > 0.0 {
        facts.push((l("Bağlantı hızı:", "Link speed:"), format!("{} Mbps", fmt::number(n.link_mbps, 0))));
    }
    facts.extend(n.ipv4.map(|ip| (l("IPv4 adresi:", "IPv4 address:"), ip.to_string())));
    facts.extend(n.ipv6.map(|ip| (l("IPv6 adresi:", "IPv6 address:"), ip.to_string())));
    facts.push((l("Toplam alınan:", "Received in total:"), fmt::file_size(n.total_received)));
    facts.push((l("Toplam gönderilen:", "Sent in total:"), fmt::file_size(n.total_sent)));
    figures(p, y, &big, &facts)
}

fn paint_gpu(p: &mut Painter, plot: &Plotter) -> f64 {
    let s = &plot.live.system;
    let Some(g) = &s.gpu else { return 0.0 };
    let tint = Tone::Apps;
    let mut y = heading(p, "GPU", &g.name);
    let w = p.width - 2.0 * X;
    y += caption(p, y, l("Kullanım, %", "% utilization"), &fmt::percent(100.0, 0));
    let height = main_height(p, 435.0);
    p.graph(plot.graph(rect(X, y, w, height), tint, 100.0, vec![plot.series(tint, |s| s.gpu.as_ref().map_or(0.0, |g| g.usage as f64))], true));
    y += height + 4.0;
    y += caption(p, y, &seconds(plot.span), "0") + 8.0;

    let half = (w - 12.0) / 2.0;
    let small = style(theme::CAPTION, Tone::Secondary);
    let (left, right) = (rect(X, y + 18.0, half, 92.0), rect(X + half + 12.0, y + 18.0, half, 92.0));
    for (r, title, value) in [(left, l("Çizim (renderer)", "Rendering"), g.renderer), (right, l("Geometri (tiler)", "Geometry (tiler)"), g.tiler)] {
        p.text(r.x, y, half, title, &small);
        p.text(r.x, y, half, &fmt::percent(value as f64, 0), &small.right());
    }
    p.graph(plot.graph(left, tint, 100.0, vec![plot.series(tint, |s| s.gpu.as_ref().map_or(0.0, |g| g.renderer as f64))], true));
    p.graph(plot.graph(right, tint, 100.0, vec![plot.series(tint, |s| s.gpu.as_ref().map_or(0.0, |g| g.tiler as f64))], true));
    y += 128.0;

    let mut big = vec![(l("Kullanım", "Utilization"), fmt::percent(g.usage as f64, 0)), (l("GPU belleği", "GPU memory"), fmt::memory(g.memory))];
    if let Some(mhz) = g.mhz {
        big.push((l("Hız", "Speed"), format!("{} MHz", fmt::number(mhz as f64, 0))));
    }
    if let Some(watts) = g.watts {
        big.push((l("Güç", "Power"), fmt::watts(watts as f64)));
    }
    let mut facts = Vec::new();
    if g.cores > 0 {
        facts.push((l("GPU çekirdeği:", "GPU cores:"), g.cores.to_string()));
    }
    facts.push((l("Paylaşılan bellek:", "Shared memory:"), fmt::memory(s.memory.physical)));
    figures(p, y, &big, &facts)
}

/// Everything in plain text, for the Copy button.
fn summary(live: &Live) -> String {
    let (s, info) = (&live.system, &live.cpu);
    let mut lines = vec![
        format!("CPU: {}  {}", info.name, fmt::percent(s.cpu.total as f64, 0)),
        format!("  {}: {}  {}: {}", l("İşlemler", "Processes"), s.cpu.processes, l("Çalışma süresi", "Up time"), fmt::uptime(s.cpu.uptime)),
        format!("{}: {} / {}  swap {}", l("Bellek", "Memory"), fmt::memory(s.memory.used()), fmt::memory(s.memory.physical), fmt::memory(s.memory.swap_used)),
    ];
    for d in &s.disks {
        lines.push(format!("{}: {}  {}  {} / {}", d.title(), d.model, fmt::percent(d.active as f64, 0), fmt::rate(d.read), fmt::rate(d.write)));
    }
    for n in &s.nets {
        lines.push(format!("{} ({}): ↑ {}  ↓ {}", n.name, n.id, fmt::bits(n.sent), fmt::bits(n.received)));
    }
    if let Some(g) = &s.gpu {
        lines.push(format!("GPU: {}  {}", g.name, fmt::percent(g.usage as f64, 0)));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_round_scales() {
        assert_eq!(scale(37e6, 1e6), 50e6);
        assert_eq!(scale(0.0, 1e6), 1e6);
        assert_eq!(scale(120.0, 1.0), 200.0);
    }
}
