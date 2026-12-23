//! Overview: what can be freed, how the Mac is doing right now, and what takes the space.

use objc2::rc::Retained;
use objc2_app_kit::{NSScrollView, NSView};

use crate::core::caches::{Ecosystem, Safety};
use crate::core::projects;
use crate::i18n::l;
use crate::monitor::system::startup_disk_name;
use crate::ui::app::app;
use crate::ui::canvas::{ButtonKind, Canvas, Painter, id_of, rect, style};
use crate::ui::delegate::Tool;
use crate::ui::pages::{access, caches, performance};
use crate::ui::parts::{rescan_tool, safety_chip, section_title};
use crate::ui::state::graph_span;
use crate::ui::theme::{self, Tone, Weight, font, rounded};
use crate::ui::window::{Page, PageId};
use crate::{fmt, t};

pub struct OverviewPage {
    scroll: Retained<NSScrollView>,
    canvas: Retained<Canvas>,
}

impl OverviewPage {
    pub fn new() -> OverviewPage {
        let (scroll, canvas) = Canvas::scrolling(app().mtm);
        canvas.set_paint(paint);
        OverviewPage { scroll, canvas }
    }
}

impl Page for OverviewPage {
    fn view(&self) -> Retained<NSView> {
        self.scroll.clone().into_super()
    }

    fn subtitle(&self) -> String {
        let up = fmt::uptime(app().live.borrow().system.cpu.uptime);
        t!("Çalışma süresi {up}", "Up time {up}")
    }

    fn tools(&self) -> Vec<Tool> {
        vec![rescan_tool(app().storage.is_scanning(), || app().storage.scan_all())]
    }

    fn sample(&self) {
        self.canvas.refresh();
    }

    fn refresh(&self) {
        self.canvas.refresh();
    }

    fn rescan(&self) {
        app().storage.scan_all();
    }
}

const M: f64 = 22.0;
const GAP: f64 = 12.0;

fn paint(p: &mut Painter) -> f64 {
    let app = app();
    let w = p.width - 2.0 * M;
    let mut y = 20.0;
    y += hero(p, M, y, w) + 16.0;
    if !app.full_access {
        y += access::paint_hint(p, M, y, w,
            l("Masaüstü, Belgeler ve harici disklerdeki projeler taranmıyor. Tam Disk Erişimi verirsen macOS bir daha tek tek sormaz.",
              "Projects on the Desktop, in Documents and on external disks aren't scanned. With Full Disk Access macOS won't ask about each of them again.")) + 14.0;
    }
    y += live_tiles(p, M, y, w) + GAP;
    y += storage_tiles(p, M, y, w) + 16.0;

    let half = (w - 16.0) / 2.0;
    let (left, right) = (p.begin_card(), p.begin_card());
    let h = ecosystems(p, M, y, half).max(largest(p, M + half + 16.0, y, half));
    p.end_card(left, rect(M, y, half, h));
    p.end_card(right, rect(M + half + 16.0, y, half, h));
    y + h + M
}

// Hero

fn hero(p: &mut Painter, x: f64, y: f64, w: f64) -> f64 {
    const RING: f64 = 148.0;
    let (tx, tw) = (x + RING + 52.0, w - RING - 78.0);
    let text_h = Painter::height_of(p.width, &|p| hero_text(p, tx, 0.0, tw));
    let h = text_h.max(RING) + 44.0;
    let card = rect(x, y, w, h);
    p.gradient(card, 18.0, Tone::Indigo, Tone::Dusk, 28.0);
    p.glow(card, 18.0, (card.right() - 40.0, card.y + 6.0), 230.0, Tone::Teal.alpha(0.30));
    p.glow(card, 18.0, (card.x + 30.0, card.bottom() - 6.0), 200.0, Tone::Cyan.alpha(0.22));
    p.stroke(card.inset(0.5, 0.5), 17.5, Tone::White.alpha(0.10), 1.0);

    let app = app();
    let volume = *app.storage.volume.borrow();
    let total = volume.total.max(1) as f64;
    let caches = app.storage.caches.borrow().total_at_home() as f64;
    let projects = app.storage.projects.borrow().total_at_home() as f64;
    let other = (volume.used() as f64 - caches - projects).max(0.0);
    let free = volume.available as f64;
    let ring = rect(x + 24.0, y + (h - RING) / 2.0, RING, RING);
    let segments = vec![
        (other / total, Tone::White.alpha(0.24)),
        (caches / total, Tone::Amber.into()),
        (projects / total, Tone::Cyan.into()),
        (free / total, Tone::Teal.into()),
    ];
    p.ring(ring, 16.0, Tone::White.alpha(0.08), segments);
    let middle = ring.y + RING / 2.0;
    p.text(ring.x, middle - 25.0, RING, &fmt::percent(free / total * 100.0, 0), &style(rounded(28, Weight::Bold), Tone::White).center());
    p.text(ring.x, middle + 9.0, RING, l("boş", "free"), &style(theme::CAPTION, Tone::White.alpha(0.7)).center());

    hero_text(p, tx, y + (h - text_h) / 2.0, tw);
    h
}

fn hero_text(p: &mut Painter, x: f64, top: f64, w: f64) -> f64 {
    let app = app();
    let storage = &app.storage;
    let volume = *storage.volume.borrow();
    let (ready, safe, can_clean) = {
        let caches = storage.caches.borrow();
        let ready = caches.progress.has_results() && storage.projects.borrow().progress.has_results();
        (ready, caches.safe_at_home(), caches.safe_at_home() > 0 && !caches.cleaning)
    };
    let white = |alpha| Tone::White.alpha(alpha);
    let mut y = top;

    let (disk, free, total) = (startup_disk_name(), fmt::file_size(volume.available), fmt::file_size(volume.total));
    p.symbol(rect(x, y, 14.0, 14.0), "internaldrive.fill", 10.5, Weight::Medium, white(0.75));
    y += p.text(x + 20.0, y, w - 20.0, &t!("{disk}  ·  {free} boş / {total}", "{disk}  ·  {free} free of {total}"), &style(theme::CAPTION_MEDIUM, white(0.75))) + 6.0;

    if ready {
        let big = style(rounded(38, Weight::Bold), Tone::White);
        let amount = fmt::file_size(storage.reclaimable());
        let size = big.size(&amount, 1000.0);
        p.text_run(x, y, &amount, &big);
        p.text(x + size.width + 10.0, y + size.height - 31.0, w - size.width - 10.0, l("kazanılabilir", "can be freed"), &style(font(17, Weight::Medium), white(0.85)));
        y += size.height + 2.0;
        let mut parts = vec![(l("Güvenle temizlenebilir önbellek", "Caches safe to clean"), safe)];
        parts.push((l("30+ gündür dokunulmamış proje bağımlılıkları", "Project dependencies untouched for 30+ days"), storage.projects.borrow().stale_at_home(30)));
        let text: Vec<String> = parts.iter().filter(|(_, size)| *size > 0).map(|(title, size)| format!("{title} {}", fmt::file_size(*size))).collect();
        y += p.text(x, y, w, &text.join(" · "), &style(theme::CALLOUT, white(0.7)).wrap()) + 14.0;
    } else {
        p.spinner(x, y + 16.0, true);
        p.text(x + 26.0, y + 13.0, w - 26.0, l("Önbellekler ve projeler taranıyor…", "Scanning caches and projects…"), &style(font(17, Weight::Medium), white(0.85)));
        y += 47.0;
        y += p.text(x, y, w, l("Diskteki geliştirici önbellekleri ve bağımlılık klasörleri ölçülüyor.", "Measuring developer caches and dependency folders on disk."),
            &style(theme::CALLOUT, white(0.6)).wrap()) + 14.0;
    }

    let used = p.button(id_of("clean"), x, y, l("Güvenlileri temizle…", "Clean safe items…"), Some("sparkles"), ButtonKind::Hero, can_clean, || {
        crate::ui::app::app().storage.caches.borrow_mut().select_safe(true);
        caches::confirm_clean();
    });
    p.button(id_of("details"), x + used + 10.0, y, l("Ayrıntılar", "Details"), None, ButtonKind::HeroPlain, true, || crate::ui::app::app().show(PageId::Caches));
    y += 28.0 + 16.0;

    let legends = [
        (white(0.4), l("Diğer", "Other"), None),
        (Tone::Amber.into(), l("Geliştirici önbellekleri", "Developer caches"), None),
        (Tone::Cyan.into(), l("Proje bağımlılıkları", "Project dependencies"), None),
        (Tone::Teal.into(), l("Boş", "Free"), None),
    ];
    y += p.legends(x, y, w, &legends, white(0.75)) - 4.0;

    if volume.total > 0 && volume.available * 10 < volume.total {
        y += 10.0;
        p.symbol(rect(x, y, 15.0, 15.0), "exclamationmark.triangle.fill", 11.5, Weight::Medium, Tone::Amber);
        let disk = fmt::percent(90.0, 0);
        y += p.text(x + 21.0, y, w - 21.0,
            &t!("Diskin {disk}'dan fazlası dolu. macOS'un swap ve güncellemeler için boş alana ihtiyacı var.", "The disk is more than {disk} full. macOS needs free space for swap and updates."),
            &style(theme::CALLOUT, Tone::Amber).wrap());
    }
    y - top
}

// Tiles

fn live_tiles(p: &mut Painter, x: f64, y: f64, w: f64) -> f64 {
    const H: f64 = 122.0;
    let app = app();
    let live = app.live.borrow();
    let span = graph_span(app.speed());
    let briefs = performance::briefs(&live, span);
    let n = briefs.len().max(1) as f64;
    let tile = (w - GAP * (n - 1.0)) / n;
    for (i, brief) in briefs.into_iter().enumerate() {
        let r = rect(x + i as f64 * (tile + GAP), y, tile, H);
        let id = id_of(&brief.key);
        let card = p.begin_card();
        p.end_card(card, r);
        p.on_hover(id, |p| p.fill(r, 12.0, Tone::Primary.alpha(0.04)));
        let (left, inner) = (r.x + 13.0, tile - 26.0);
        p.text(left, y + 10.0, inner, &brief.title, &style(theme::CAPTION_MEDIUM, Tone::Secondary));
        p.text(left, y + 25.0, inner, &brief.value, &style(rounded(18, Weight::Semibold), Tone::Label));
        p.graph(brief.graph(&live, span, rect(left, y + 53.0, inner, 36.0)));
        // Without room for both parts, the figure matters more.
        let small = style(theme::CAPTION, Tone::Secondary);
        let short = brief.detail.rsplit(" · ").next().unwrap_or_default();
        p.text(left, y + 97.0, inner, if small.size(&brief.detail, 1000.0).width > inner { short } else { &brief.detail }, &small);
        let key = brief.key.clone();
        p.click(id, r, &format!("{} {}, {}", brief.title, brief.value, brief.detail), move || performance::open(&key));
    }
    H
}

fn storage_tiles(p: &mut Painter, x: f64, y: f64, w: f64) -> f64 {
    const H: f64 = 98.0;
    let app = app();
    let scanning = l("taranıyor", "scanning").to_string();
    // Explains why a figure here can be larger than the one at the top.
    let elsewhere = |all: u64, at_home: u64| {
        let size = fmt::file_size(all - at_home);
        (all - at_home > 1_000_000).then(|| t!("{size} kadarı başka diskte", "{size} of it on another disk"))
    };
    let mut tiles = Vec::new();
    {
        let s = app.storage.caches.borrow();
        let found = s.progress.has_results().then(|| {
            let total = fmt::file_size(s.total());
            let detail = elsewhere(s.safe(), s.safe_at_home()).unwrap_or_else(|| t!("toplam bulunan {total}", "{total} found in total"));
            (fmt::file_size(s.safe()), detail)
        });
        tiles.push(("archivebox.fill", l("Güvenli önbellekler", "Safe caches"), found, Tone::AmberInk, PageId::Caches));
        let s = app.storage.projects.borrow();
        let total = fmt::file_size(s.total());
        let locked = s.artifacts.is_empty() && s.roots.iter().any(|r| !projects::is_readable(r, app.full_access, &s.picked));
        let found = s.progress.has_results().then(|| {
            if locked {
                ("—".to_string(), l("klasörler kilitli, izin gerekiyor", "folders are locked, permission needed").to_string())
            } else {
                let old = s.stale(30).map(|a| a.size).sum();
                let detail = elsewhere(old, s.stale_at_home(30)).map_or_else(|| t!("30+ gün · toplam {total}", "30+ days · {total} total"), |more| t!("30+ gün · {more}", "30+ days · {more}"));
                (fmt::file_size(old), detail)
            }
        });
        tiles.push(("folder.fill", l("Eski bağımlılıklar", "Old dependencies"), found, Tone::CyanInk, PageId::Projects));
        let s = app.storage.apps.borrow();
        let found = s.progress.has_results().then(|| {
            let unused = s.unused();
            let size = fmt::file_size(unused.iter().map(|a| a.size).sum());
            (unused.len().to_string(), t!("90+ gündür açılmamış · {size}", "Unused 90+ days · {size}"))
        });
        tiles.push(("square.grid.2x2.fill", l("Atıl uygulamalar", "Unused apps"), found, Tone::VioletInk, PageId::Apps));
    }
    let tile = (w - GAP * 2.0) / 3.0;
    for (i, (symbol, title, found, tint, page)) in tiles.into_iter().enumerate() {
        let r = rect(x + i as f64 * (tile + GAP), y, tile, H);
        let id = id_of(title);
        let card = p.begin_card();
        p.end_card(card, r);
        p.on_hover(id, |p| p.fill(r, 12.0, Tone::Primary.alpha(0.04)));
        p.icon_tile(r.x + 14.0, y + 13.0, 26.0, symbol, tint);
        p.text(r.x + 48.0, y + 19.0, tile - 60.0, title, &style(theme::CALLOUT_MEDIUM, Tone::Secondary));
        let (value, detail) = found.unwrap_or_else(|| ("…".into(), scanning.clone()));
        p.text(r.x + 14.0, y + 44.0, tile - 28.0, &value, &style(rounded(20, Weight::Semibold), Tone::Label));
        p.text(r.x + 14.0, y + 73.0, tile - 28.0, &detail, &style(theme::CAPTION, Tone::Secondary));
        p.click(id, r, &format!("{title}, {value}, {detail}"), move || crate::ui::app::app().show(page));
    }
    H
}

// What takes the space

const ROW: f64 = 43.0;
/// About as tall as the filled card, so the page doesn't jump when the scan finishes.
const WAITING: f64 = 7.0 * ROW;

fn waiting(p: &mut Painter, x: f64, y: f64, w: f64) -> f64 {
    let text = l("Taranıyor…", "Scanning…");
    let label = style(theme::CALLOUT, Tone::Secondary);
    let width = label.size(text, 1000.0).width;
    let left = x + (w - width - 24.0) / 2.0;
    p.spinner(left, y + WAITING / 2.0 - 8.0, false);
    p.text_run(left + 24.0, y + WAITING / 2.0 - 7.5, text, &label);
    WAITING
}

fn ecosystems(p: &mut Painter, x: f64, top: f64, w: f64) -> f64 {
    let app = app();
    let s = app.storage.caches.borrow();
    let mut y = top + 14.0;
    y += section_title(p, x + 16.0, y, w - 32.0, l("Ekosisteme göre", "By ecosystem"), l("Önbellekler, araç ailesine göre", "Caches by tool family")) + 6.0;
    if !s.progress.has_results() {
        return y + waiting(p, x, y, w) - top;
    }
    let mut rows: Vec<(Ecosystem, u64)> = Ecosystem::ALL.iter().map(|e| (*e, s.entries.iter().filter(|i| i.item.ecosystem == *e).map(|i| i.size).sum())).filter(|r| r.1 > 0).collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.1));
    let most = rows.first().map_or(1, |r| r.1) as f64;
    if rows.is_empty() {
        p.text(x + 16.0, y + 40.0, w - 32.0, l("Hiçbir geliştirici önbelleği 1 MB'ı geçmiyor.", "No developer cache is larger than 1 MB."), &style(theme::CALLOUT, Tone::Secondary).center());
        y += 100.0;
    }
    for (ecosystem, size) in rows {
        p.icon_tile(x + 16.0, y + 7.0, 28.0, ecosystem.symbol(), ecosystem.tint());
        p.text(x + 54.0, y + 7.0, w - 160.0, ecosystem.title(), &style(theme::CALLOUT_MEDIUM, Tone::Label));
        p.text(x + 54.0, y + 7.0, w - 70.0, &fmt::file_size(size), &style(theme::CALLOUT_BOLD, Tone::Label).right());
        p.bar(rect(x + 54.0, y + 28.0, w - 70.0, 5.0), vec![(size as f64 / most, ecosystem.tint().into())]);
        y += ROW;
    }
    y + 10.0 - top
}

fn largest(p: &mut Painter, x: f64, top: f64, w: f64) -> f64 {
    let app = app();
    let s = app.storage.caches.borrow();
    let mut y = top + 14.0;
    let all = l("Tümü", "All");
    let link = style(theme::CALLOUT, Tone::CyanInk).size(all, 200.0).width;
    p.link(id_of("all caches"), x + w - 16.0 - link, y + 1.0, all, theme::CALLOUT, || crate::ui::app::app().show(PageId::Caches));
    y += section_title(p, x + 16.0, y, w - 40.0 - link, l("En çok yer kaplayanlar", "Largest items"), l("Tek tek en büyük önbellekler", "The biggest individual caches")) + 6.0;
    if !s.progress.has_results() {
        return y + waiting(p, x, y, w) - top;
    }
    let mut entries: Vec<_> = s.entries.iter().collect();
    entries.sort_by_key(|e| std::cmp::Reverse(e.size));
    for (i, entry) in entries.iter().take(7).enumerate() {
        if i > 0 {
            p.line(x + 54.0, y, w - 70.0);
        }
        let tint = entry.item.ecosystem.tint();
        p.icon_tile(x + 16.0, y + 8.0, 28.0, entry.item.ecosystem.symbol(), tint);
        let size = fmt::file_size(entry.size);
        let mut right = x + w - 16.0 - style(theme::CALLOUT_BOLD, Tone::Label).size(&size, 200.0).width;
        p.text(x + 54.0, y + 14.0, w - 70.0, &size, &style(theme::CALLOUT_BOLD, Tone::Label).right());
        if entry.item.safety == Safety::Caution {
            // Measured by drawing it off to the side would show; its width is close to constant.
            right -= 78.0;
            safety_chip(p, right, y + 13.0, Safety::Caution);
        }
        let inner = right - x - 64.0;
        let h = p.text(x + 54.0, y + 6.0, inner, entry.item.name.get(), &style(theme::CALLOUT_MEDIUM, Tone::Label));
        p.text(x + 54.0, y + 7.0 + h, inner, entry.item.ecosystem.title(), &style(theme::CAPTION, Tone::Secondary));
        y += ROW;
    }
    y + 10.0 - top
}
