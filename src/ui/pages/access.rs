//! Setting up Full Disk Access: explains it once, opens the right place in System Settings, notices when
//! the switch is on, and restarts the app so it takes effect.

use std::cell::Cell;

use objc2::rc::Retained;
use objc2_app_kit::{NSScrollView, NSView};
use objc2_foundation::NSBundle;

use crate::core::permissions;
use crate::i18n::l;
use crate::settings;
use crate::ui::app::{App, after, app, background};
use crate::ui::canvas::{ButtonKind, Canvas, Painter, id_of, rect, style};
use crate::ui::table::file_icon;
use crate::ui::theme::{self, Tone, Weight, rounded};
use crate::ui::window::{Page, PageId};

pub struct AccessPage {
    scroll: Retained<NSScrollView>,
    canvas: Retained<Canvas>,
}

impl AccessPage {
    pub fn new() -> AccessPage {
        let (scroll, canvas) = Canvas::scrolling(app().mtm);
        canvas.set_paint(paint);
        AccessPage { scroll, canvas }
    }
}

impl Page for AccessPage {
    fn view(&self) -> Retained<NSView> {
        self.scroll.clone().into_super()
    }

    fn refresh(&self) {
        self.canvas.refresh();
    }

    fn shown(&self) {
        watch();
    }
}

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

/// Whether the setup screen can be seen.
fn is_shown(app: &App) -> bool {
    app.window().is_some_and(|w| w.page() == PageId::Access && w.is_visible())
}

/// While the setup screen can be seen, looks every two seconds whether the switch was turned on.
fn watch() {
    if app().full_access || WATCHING.replace(true) {
        return;
    }
    fn round() {
        background(permissions::granted_for_new_process, |app, granted| {
            if granted {
                WATCHING.set(false);
                if !app.access_waiting.replace(true) {
                    app.data_changed();
                }
                return;
            }
            if is_shown(app) {
                after(2.0, |_| round());
            } else {
                WATCHING.set(false);
            }
        });
    }
    round();
}

/// The app came to the front or can be seen again, perhaps after System Settings.
pub fn check_soon() {
    let app = app();
    if !app.full_access && !app.access_waiting.get() && is_shown(&app) {
        watch();
    }
}

pub fn open_setup() {
    app().show(PageId::Access);
}

fn paint(p: &mut Painter) -> f64 {
    let app = app();
    let granted = app.full_access;
    let waiting = app.access_waiting.get();
    let w = (p.width - 60.0).min(620.0);
    let x = (p.width - w) / 2.0;
    let mut y = 34.0;

    let done = granted || waiting;
    p.icon_tile(x + w / 2.0 - 34.0, y, 68.0, if done { "lock.open.fill" } else { "lock.fill" }, if done { Tone::TealInk } else { Tone::CyanInk });
    y += 84.0;
    let title = if granted {
        l("Tam Disk Erişimi açık", "Full Disk Access is on")
    } else if waiting {
        l("İzin verildi", "Permission granted")
    } else {
        l("Tek izin, bir daha soru yok", "One permission, no more questions")
    };
    y += p.text(x, y, w, title, &style(rounded(26, Weight::Bold), Tone::Label).center()) + 8.0;
    let text = if granted {
        l("ZyManager bütün klasörleri sormadan ölçebiliyor. Yapman gereken bir şey yok.",
          "ZyManager can measure every folder without asking. There's nothing you need to do.")
    } else if waiting {
        l("macOS izni ancak uygulama yeniden açılınca uygular. Yeniden başlat, bir daha sorulmayacak.",
          "macOS applies the permission only when the app reopens. Restart it, and you won't be asked again.")
    } else {
        l("macOS normalde Masaüstü, Belgeler, harici diskler ve diğer uygulamaların klasörleri için ayrı ayrı izin sorar; bir kısmını her açılışta yeniden. Tam Disk Erişimi hepsinin yerine geçer ve bir kez verilir.",
          "macOS normally asks separately for the Desktop, Documents, external disks and other apps' folders, some of them on every launch. Full Disk Access replaces all of them and is given once.")
    };
    y += p.text(x + 20.0, y, w - 40.0, text, &style(theme::BODY, Tone::Secondary).center().wrap()) + 26.0;

    if !done {
        y = steps(p, x, y, w);
    }

    // Buttons
    let restart = l("Yeniden başlat", "Restart ZyManager");
    let settings_title = l("Sistem Ayarları'nı aç", "Open System Settings");
    let skip = l("Şimdilik sınırlı kullan", "Use with limits for now");
    if waiting {
        let bw = Painter::button_width(restart, Some("arrow.clockwise"));
        p.button(id_of("restart"), x + (w - bw) / 2.0, y, restart, Some("arrow.clockwise"), ButtonKind::Primary, true, || crate::ui::app::app().restart());
    } else if granted {
        let title = l("Genel Bakış'a git", "Go to Overview");
        let bw = Painter::button_width(title, None);
        p.button(id_of("go"), x + (w - bw) / 2.0, y, title, None, ButtonKind::Primary, true, || crate::ui::app::app().show(PageId::Overview));
    } else {
        let total = Painter::button_width(settings_title, Some("gear")) + 10.0 + Painter::button_width(skip, None);
        let left = x + (w - total) / 2.0;
        let used = p.button(id_of("settings"), left, y, settings_title, Some("gear"), ButtonKind::Primary, true, || {
            // Asking for a protected file first makes macOS put the app on the list.
            permissions::full_disk_access();
            permissions::open_settings();
        });
        p.button(id_of("skip"), left + used + 10.0, y, skip, None, ButtonKind::Plain, true, || {
            settings::set_bool(settings::LIMITED_ACCESS, true);
            crate::ui::app::app().show(PageId::Overview);
        });
    }
    y += 46.0;
    if !done {
        y += p.text(x + 20.0, y, w - 40.0,
            l("Sınırlı kullanımda Görev Yöneticisi ve önbellek temizliği tam çalışır; Masaüstü, Belgeler ve harici disklerdeki projeler taranmaz. İzni daha sonra Ayarlar'dan verebilirsin.",
              "With limits, Task Manager and cache cleaning work fully; projects on the Desktop, in Documents and on external disks aren't scanned. You can grant the permission later in Settings."),
            &style(theme::CAPTION, Tone::Secondary).center().wrap()) + 10.0;
        y += p.text(x + 20.0, y, w - 40.0,
            l("ZyManager hiçbir dosyanı bir yere göndermez; her şey bu Mac'te kalır.", "ZyManager sends none of your files anywhere; everything stays on this Mac."),
            &style(theme::CAPTION, Tone::Secondary).center().wrap());
    }
    y + 30.0
}

fn steps(p: &mut Painter, x: f64, top: f64, w: f64) -> f64 {
    let mut y = top;
    let card = p.begin_card();
    y += 8.0;
    let lines = [
        (l("Aşağıdaki düğmeyle Sistem Ayarları'nı aç", "Open System Settings with the button below"),
         l("Gizlilik ve Güvenlik → Tam Disk Erişimi sayfası gelir.", "It goes to Privacy & Security → Full Disk Access.")),
        (l("Listede ZyManager'ın anahtarını aç", "Turn on ZyManager's switch in the list"),
         l("Listede yoksa sağdaki simgeyi listenin içine sürükle.", "If it isn't there, drag the icon on the right into the list.")),
        (l("ZyManager'ı yeniden başlat", "Restart ZyManager"),
         l("İzin açılınca burada düğmesi belirir; hepsi bu.", "A button for it appears here once the permission is on. That's all.")),
    ];
    for (i, (title, detail)) in lines.iter().enumerate() {
        let row = 58.0;
        if i > 0 {
            p.line(x + 58.0, y, w - 74.0);
        }
        p.fill(rect(x + 18.0, y + 15.0, 28.0, 28.0), 14.0, Tone::CyanInk.alpha(0.16));
        p.text_in(rect(x + 18.0, y + 15.0, 28.0, 28.0), &(i + 1).to_string(), &style(rounded(14, Weight::Bold), Tone::CyanInk).center());
        let icon = i == 1;
        let tw = w - 76.0 - if icon { 70.0 } else { 0.0 };
        let h = p.text(x + 60.0, y + 12.0, tw, title, &style(theme::BODY_MEDIUM, Tone::Label));
        p.text(x + 60.0, y + 14.0 + h, tw, detail, &style(theme::CALLOUT, Tone::Secondary));
        if icon {
            let bundle = std::path::PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
            let r = rect(x + w - 62.0, y + 6.0, 46.0, 46.0);
            p.fill(r, 10.0, Tone::Primary.alpha(0.05));
            p.image(r.inset(3.0, 3.0), file_icon(&bundle));
            p.drag_file(id_of("drag"), r, l("Tam Disk Erişimi listesine sürükle", "Drag to the Full Disk Access list"), bundle);
            p.tooltip(l("Tam Disk Erişimi listesine sürükle", "Drag to the Full Disk Access list"));
        }
        y += row;
    }
    y += 8.0;
    p.end_card(card, rect(x, top, w, y - top));
    y + 24.0
}

/// A strip for screens that would show more with the permission, which `limited` explains. Returns the height
/// it took, 0 with the permission.
pub fn paint_hint(p: &mut Painter, x: f64, y: f64, w: f64, limited: &str) -> f64 {
    let app = app();
    if app.full_access {
        return 0.0;
    }
    let (text, button) = if app.access_waiting.get() {
        (l("Tam Disk Erişimi verildi. Uygulanması için ZyManager'ı yeniden başlat.", "Full Disk Access is granted. Restart ZyManager to apply it."), l("Yeniden başlat…", "Restart…"))
    } else {
        (limited, l("İzin ver…", "Allow…"))
    };
    let bw = Painter::button_width(button, None);
    let card = p.begin_card();
    let label = style(theme::CALLOUT, Tone::Label).wrap();
    let h = label.size(text, w - bw - 74.0).height.max(28.0) + 20.0;
    p.symbol(rect(x + 14.0, y, 18.0, h), "lock.fill", 14.0, Weight::Medium, Tone::AmberInk);
    p.text_in(rect(x + 44.0, y, w - bw - 74.0, h), text, &label);
    p.button(id_of("allow"), x + w - bw - 12.0, y + (h - 28.0) / 2.0, button, None, ButtonKind::Plain, true, open_setup);
    p.end_card_tinted(card, rect(x, y, w, h), Tone::Amber.alpha(0.10), Tone::Amber.alpha(0.28));
    h
}
