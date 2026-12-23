//! Settings, all on one page like in Task Manager.

use std::rc::Rc;

use objc2::rc::Retained;
use objc2_app_kit::{NSScrollView, NSView};

use crate::core::launch::{self, OpensAtLogin};
use crate::i18n::{self, Language, l};
use crate::monitor::Speed;
use crate::settings;
use crate::ui::app::{app, open_website};
use crate::ui::canvas::{ButtonKind, Canvas, Painter, id_of, rect, style};
use crate::ui::control::Menu;
use crate::ui::dialogs;
use crate::ui::menu_bar::{self, speed_title};
use crate::ui::pages::access;
use crate::ui::state::Notice;
use crate::ui::status::Figure;
use crate::ui::theme::{self, Tone, Weight, font};
use crate::ui::window::{Page, PageId};
use crate::t;

const SOURCE: &str = "https://github.com/conaksoft/zymanager";

pub struct SettingsPage {
    scroll: Retained<NSScrollView>,
    canvas: Retained<Canvas>,
}

impl SettingsPage {
    pub fn new() -> SettingsPage {
        let (scroll, canvas) = Canvas::scrolling(app().mtm);
        canvas.set_paint(paint);
        SettingsPage { scroll, canvas }
    }
}

impl Page for SettingsPage {
    fn view(&self) -> Retained<NSView> {
        self.scroll.clone().into_super()
    }

    fn refresh(&self) {
        self.canvas.refresh();
    }

    fn shown(&self) {
        // The login item can be switched in System Settings too.
        self.canvas.refresh();
    }
}

enum Control {
    Switch(bool, Rc<dyn Fn()>),
    Choice { titles: Vec<String>, current: usize, pick: Rc<dyn Fn(usize)> },
    Button { title: &'static str, action: Rc<dyn Fn()> },
    State(&'static str),
}

struct Setting {
    title: String,
    detail: String,
    warning: bool,
    control: Control,
}

impl Setting {
    fn new(title: &str, detail: &str, control: Control) -> Setting {
        Setting { title: title.into(), detail: detail.into(), warning: false, control }
    }
}

fn switch(key: &'static str, default: bool, after: fn()) -> Control {
    let on = settings::bool(key, default);
    Control::Switch(on, Rc::new(move || {
        settings::set_bool(key, !on);
        after();
        app().data_changed();
    }))
}

fn choice(titles: Vec<String>, current: usize, pick: impl Fn(usize) + 'static) -> Control {
    Control::Choice { titles, current, pick: Rc::new(pick) }
}

fn general() -> Vec<Setting> {
    let pages: Vec<PageId> = PageId::SIDEBAR.into_iter().filter(|p| *p != PageId::Settings).collect();
    let saved = settings::string(settings::START_PAGE).and_then(|k| PageId::from_key(&k));
    let titles = std::iter::once(l("En son açık olan", "Last open page")).chain(pages.iter().map(|p| p.title())).map(String::from).collect();
    let current = saved.and_then(|s| pages.iter().position(|p| *p == s)).map_or(0, |i| i + 1);
    let start = choice(titles, current, move |i| {
        settings::set_string(settings::START_PAGE, if i == 0 { "" } else { pages[i - 1].key() });
        app().data_changed();
    });

    let language = i18n::saved();
    let current = Language::ALL.iter().position(|l| *l == language).unwrap_or(0);
    let languages = choice(Language::ALL.iter().map(|l| l.title().to_string()).collect(), current, |i| app().set_language(Language::ALL[i]));

    const THEMES: [&str; 3] = ["auto", "light", "dark"];
    let theme = settings::string(settings::THEME).unwrap_or_default();
    let titles = [l("Mac ile aynı", "Same as the Mac"), l("Açık", "Light"), l("Koyu", "Dark")].map(String::from).to_vec();
    let themes = choice(titles, THEMES.iter().position(|t| *t == theme).unwrap_or(0), |i| {
        settings::set_string(settings::THEME, THEMES[i]);
        app().apply_theme();
        app().data_changed();
    });

    vec![
        Setting::new(l("Açılış sayfası", "Start page"), "", start),
        Setting::new(l("Dil", "Language"), l("Otomatik, Mac'in dili Türkçeyse Türkçe, değilse İngilizce kullanır.", "Automatic uses Turkish if your Mac's language is Turkish, English otherwise."), languages),
        Setting::new(l("Görünüm", "Appearance"), "", themes),
        login(),
    ]
}

fn login() -> Setting {
    let state = launch::opens_at_login();
    let title = l("Oturum açılınca başlat", "Open at login");
    if state == OpensAtLogin::NeedsApproval {
        let button = Control::Button { title: l("Giriş Öğeleri…", "Login Items…"), action: Rc::new(launch::open_login_items_settings) };
        let detail = l("macOS onayını bekliyor: Sistem Ayarları'ndaki Giriş Öğeleri listesinde ZyManager'ı aç.", "Waiting for macOS: turn on ZyManager in the Login Items list in System Settings.");
        return Setting { warning: true, ..Setting::new(title, detail, button) };
    }
    let on = state == OpensAtLogin::On;
    let toggle = move || {
        if let Err(why) = launch::set_opens_at_login(!on) {
            app().notify(Notice::failed(t!("Ayar değiştirilemedi. {why}", "The setting couldn't be changed. {why}")));
        }
        app().data_changed();
    };
    let detail = l("Pencere açılmaz; menü çubuğunda bekler.", "Its window stays closed; it waits in the menu bar.");
    Setting::new(title, detail, Control::Switch(on, Rc::new(toggle)))
}

fn task_manager() -> Vec<Setting> {
    let speeds = Speed::ALL
        .iter()
        .map(|&s| match s {
            Speed::High => format!("{} · {}", speed_title(s), l("saniyede iki kez", "twice a second")),
            Speed::Normal => format!("{} · {}", speed_title(s), l("saniyede bir", "every second")),
            Speed::Low => format!("{} · {}", speed_title(s), l("4 saniyede bir", "every 4 seconds")),
            Speed::Paused => speed_title(s).to_string(),
        })
        .collect();
    let speed = app().speed();
    let speed = choice(speeds, Speed::ALL.iter().position(|s| *s == speed).unwrap_or(1), |i| app().set_speed(Speed::ALL[i]));
    let on_top = switch(settings::ALWAYS_ON_TOP, false, || {
        menu_bar::apply_window_level(&app());
        menu_bar::install(&app());
    });
    vec![
        Setting::new(l("Güncelleme hızı", "Update speed"), "", speed),
        Setting::new(l("Her zaman üstte", "Always on top"), l("Pencere diğerlerinin önünde kalır.", "Keeps the window in front of others."), on_top),
        Setting::new(l("Ayrıntılar'da CPU'yu çekirdek başına göster", "Show CPU per core in Details"),
            l("Açıkken %100 tek çekirdek demektir, Etkinlik Monitörü'ndeki gibi. Kapalıyken bütün işlemcidir, Windows'taki gibi.",
              "On: 100% is one core, like in Activity Monitor. Off: 100% is the whole processor, like in Windows."), switch(settings::CPU_PER_CORE, false, || {})),
        Setting::new(l("Görevi sonlandırmadan önce sor", "Ask before ending a task"),
            l("Kapalıyken de sistem işlemleri için her zaman sorulur.", "Even when off, it always asks for system processes."), switch(settings::CONFIRM_END, true, || {})),
    ]
}

fn menu_bar_item() -> Vec<Setting> {
    let current = Figure::current();
    let titles = Figure::ALL.iter().map(|f| f.title().to_string()).collect();
    let figure = choice(titles, Figure::ALL.iter().position(|f| *f == current).unwrap_or(0), |i| {
        settings::set_string(settings::MENU_BAR_ITEM, Figure::ALL[i].key());
        app().data_changed();
    });
    vec![Setting::new(l("Menü çubuğunda göster", "Show in the menu bar"), l("Tıklayınca özet ve en çok kaynak kullananlar açılır.", "Click it for a summary and what's using the most."), figure)]
}

fn permission() -> Vec<Setting> {
    let app = app();
    let title = l("Tam Disk Erişimi", "Full Disk Access");
    let (detail, control) = if app.full_access {
        (l("Bütün klasörler sorulmadan ölçülüyor.", "Every folder is measured without asking."), Control::State(l("Açık", "On")))
    } else if app.access_waiting.get() {
        (l("İzin verildi; yeniden başlatınca geçerli olur.", "Granted; it takes effect after a restart."), Control::Button { title: l("Yeniden başlat…", "Restart…"), action: Rc::new(access::open_setup) })
    } else {
        (l("Masaüstü, Belgeler, harici diskler ve diğer uygulamaların klasörleri için tek izin. Bir kez verilir.",
           "One permission for the Desktop, Documents, external disks and other apps' folders. Given once."), Control::Button { title: l("İzin ver…", "Allow…"), action: Rc::new(access::open_setup) })
    };
    vec![Setting { warning: !app.full_access, ..Setting::new(title, detail, control) }]
}

fn about() -> Vec<Setting> {
    let version = settings::app_version();
    vec![
        Setting::new(&format!("ZyManager {version}"), "© Conaksoft", Control::Button { title: l("Hakkında…", "About…"), action: Rc::new(dialogs::about) }),
        Setting::new(l("Kaynak kod ve yeni sürümler", "Source code and new versions"), "github.com/conaksoft/zymanager", Control::Button { title: l("GitHub'da aç", "Open on GitHub"), action: Rc::new(|| open_website(SOURCE)) }),
    ]
}

fn paint(p: &mut Painter) -> f64 {
    let w = (p.width - 44.0).min(720.0);
    let x = (p.width - w) / 2.0;
    let mut y = 20.0;
    let sections = [
        (l("Genel", "General"), general()),
        (l("Görev Yöneticisi", "Task Manager"), task_manager()),
        (l("Menü çubuğu", "Menu bar"), menu_bar_item()),
        (l("İzin", "Permission"), permission()),
        (l("Hakkında", "About"), about()),
    ];
    for (title, rows) in sections {
        y += p.text(x + 4.0, y, w, title, &style(font(13, Weight::Semibold), Tone::Secondary)) + 7.0;
        let (card, top) = (p.begin_card(), y);
        for (i, row) in rows.into_iter().enumerate() {
            if i > 0 {
                p.line(x + 16.0, y, w - 32.0);
            }
            y += paint_setting(p, x + 16.0, y, w - 32.0, row);
        }
        p.end_card(card, rect(x, top, w, y - top));
        y += 20.0;
    }
    y + 4.0
}

fn paint_setting(p: &mut Painter, x: f64, y: f64, w: f64, s: Setting) -> f64 {
    let control = match &s.control {
        Control::Switch(..) => 38.0,
        Control::Choice { titles, .. } => Painter::popup_width(&titles.iter().map(String::as_str).collect::<Vec<_>>()),
        Control::Button { title, .. } => Painter::button_width(title, None),
        Control::State(_) => 60.0,
    };
    let title = style(theme::BODY, Tone::Label);
    let detail = style(theme::CAPTION, if s.warning { Tone::AmberInk } else { Tone::Secondary }).wrap();
    let room = w - control - 20.0;
    let title_h = title.size(&s.title, 1000.0).height;
    let detail_h = if s.detail.is_empty() { 0.0 } else { 2.0 + detail.size(&s.detail, room).height };
    let h = (title_h + detail_h).max(28.0) + 18.0;
    let top = y + (h - title_h - detail_h) / 2.0;
    p.text(x, top, room, &s.title, &title);
    if !s.detail.is_empty() {
        p.text(x, top + title_h + 2.0, room, &s.detail, &detail);
    }
    let (id, left) = (id_of(&s.title), x + w - control);
    match s.control {
        Control::Switch(on, toggle) => p.switch(id, left, y + (h - 22.0) / 2.0, on, &s.title, move || toggle()),
        Control::Choice { titles, current, pick } => {
            let text = titles[current].clone();
            p.popup(id, rect(left, y + (h - 28.0) / 2.0, control, 28.0), &text, &s.title, move || {
                let menu = Menu::new(app().mtm);
                for (i, title) in titles.iter().enumerate() {
                    let pick = pick.clone();
                    menu.item(title, move || pick(i)).checked(i == current);
                }
                menu
            });
        }
        Control::Button { title, action } => {
            p.button(id, left, y + (h - 28.0) / 2.0, title, None, ButtonKind::Plain, true, move || action());
        }
        Control::State(text) => {
            let chip = style(theme::SMALL_BOLD, Tone::TealInk).size(text, 100.0).width + 29.0;
            p.chip(x + w - chip, y + (h - 18.0) / 2.0, text, Some("checkmark"), Tone::TealInk, theme::SMALL_BOLD);
        }
    }
    h
}
