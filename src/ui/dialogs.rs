//! Questions and sheets: confirmations, "Run new task", what a cleanup will delete, process properties.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadOnly;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSBackingStoreType, NSBezelStyle, NSButton, NSControlStateValueOn, NSModalResponse,
    NSOpenPanel, NSTextField, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString, ns_string};

use crate::core::apps::{InstalledApp, Leftover, publisher};
use crate::core::caches::Safety;
use crate::core::{file_name, tilde};
use crate::i18n::l;
use crate::monitor::processes::{self, Process, State};
use crate::ui::app::{app, background, copy_text};
use crate::ui::canvas::{Canvas, Painter, id_of, rect, style};
use crate::ui::control::on_action;
use crate::ui::layout::Frames;
use crate::ui::table::{file_icon, has_icon};
use crate::ui::theme::{self, Tone, Weight, rounded};
use crate::{fmt, settings, t};

fn main_window() -> Option<Retained<NSWindow>> {
    let app = app();
    app.open_window();
    app.window().map(|w| objc2::Message::retain(w.window()))
}

/// Shows a question on the main window. By default macOS refuses to quit the app, or even to log out, while one is open.
fn show_sheet(parent: &NSWindow, alert: &NSAlert, done: &RcBlock<dyn Fn(NSModalResponse)>) {
    alert.beginSheetModalForWindow_completionHandler(parent, Some(done));
    alert.window().setPreventsApplicationTerminationWhenModal(false);
}

// Questions

pub struct Ask {
    pub title: String,
    pub text: String,
    pub button: String,
    pub destructive: bool,
    /// Offers "Don't ask again", which switches this setting off.
    pub remember: Option<&'static str>,
}

pub fn confirm(ask: Ask, yes: impl Fn() + 'static) {
    let Some(window) = main_window() else { return };
    let alert = NSAlert::new(window.mtm());
    alert.setMessageText(&NSString::from_str(&ask.title));
    alert.setInformativeText(&NSString::from_str(&ask.text));
    alert.setAlertStyle(if ask.destructive { NSAlertStyle::Warning } else { NSAlertStyle::Informational });
    let ok = alert.addButtonWithTitle(&NSString::from_str(&ask.button));
    ok.setHasDestructiveAction(ask.destructive);
    alert.addButtonWithTitle(&NSString::from_str(l("Vazgeç", "Cancel"))).setKeyEquivalent(ns_string!("\u{1b}"));
    if ask.remember.is_some() {
        alert.setShowsSuppressionButton(true);
        if let Some(button) = alert.suppressionButton() {
            button.setTitle(&NSString::from_str(l("Bir daha sorma", "Don't ask again")));
        }
    }
    let source = alert.clone();
    let done = RcBlock::new(move |response: NSModalResponse| {
        if response == NSAlertFirstButtonReturn {
            if let Some(key) = ask.remember
                && source.suppressionButton().is_some_and(|b| b.state() == NSControlStateValueOn)
            {
                settings::set_bool(key, false);
                app().data_changed();
            }
            yes();
        }
    });
    show_sheet(&window, &alert, &done);
}

/// "Run new task": what to open, and whether as administrator.
pub fn run_task(run: impl Fn(&str, bool) + 'static) {
    let Some(window) = main_window() else { return };
    let mtm = window.mtm();
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(l("Yeni görev çalıştır", "Run new task")));
    alert.setInformativeText(&NSString::from_str(l(
        "Bir uygulamanın, klasörün, belgenin ya da internet adresinin adını yaz; terminal komutu da olur.",
        "Type the name of an app, folder, document or web address; a terminal command works too.",
    )));
    alert.addButtonWithTitle(&NSString::from_str(l("Çalıştır", "Run")));
    alert.addButtonWithTitle(&NSString::from_str(l("Vazgeç", "Cancel"))).setKeyEquivalent(ns_string!("\u{1b}"));

    let field = NSTextField::textFieldWithString(ns_string!(""), mtm);
    field.setPlaceholderString(Some(&NSString::from_str(l("Örneğin: Safari, ~/Desktop, npm run dev", "For example: Safari, ~/Desktop, npm run dev"))));
    field.setFrame(rect(0.0, 30.0, 300.0, 24.0).ns());
    // SAFETY: targets are set by on_action below.
    let (browse, admin) = unsafe {
        (
            NSButton::buttonWithTitle_target_action(&NSString::from_str(l("Gözat…", "Browse…")), None, None, mtm),
            NSButton::checkboxWithTitle_target_action(
                &NSString::from_str(l("Bu görevi yönetici ayrıcalıklarıyla çalıştır", "Run this task with administrator privileges")),
                None,
                None,
                mtm,
            ),
        )
    };
    browse.setFrame(rect(306.0, 26.0, 84.0, 32.0).ns());
    admin.setFrame(rect(0.0, 0.0, 390.0, 20.0).ns());
    let target = field.clone();
    on_action(&browse, move || {
        if let Some(path) = pick(false).pop() {
            target.setStringValue(&NSString::from_str(&path.to_string_lossy()));
        }
    });
    let accessory = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, 390.0, 58.0).ns());
    accessory.addSubview(&field);
    accessory.addSubview(&browse);
    accessory.addSubview(&admin);
    alert.setAccessoryView(Some(&accessory));
    alert.window().setInitialFirstResponder(Some(&field));

    let done = RcBlock::new(move |response: NSModalResponse| {
        if response == NSAlertFirstButtonReturn {
            run(&field.stringValue().to_string(), admin.state() == NSControlStateValueOn);
        }
    });
    show_sheet(&window, &alert, &done);
}

/// The system's file picker. Picking a folder by hand also gives the app permission to read it.
pub fn pick(folders: bool) -> Vec<PathBuf> {
    let panel = NSOpenPanel::openPanel(app().mtm);
    panel.setCanChooseDirectories(true);
    panel.setCanChooseFiles(!folders);
    panel.setAllowsMultipleSelection(folders);
    panel.setPrompt(Some(&NSString::from_str(l("Seç", "Choose"))));
    if panel.runModal() != objc2_app_kit::NSModalResponseOK {
        return Vec::new();
    }
    panel.URLs().iter().filter_map(|u| u.path()).map(|p| PathBuf::from(p.to_string())).collect()
}

pub fn about() {
    let mtm = app().mtm;
    let text = l(
        "Görev yöneticisi, geliştirici önbelleği temizleyicisi ve uygulama kaldırıcı.\nRust ile yazıldı. © Conaksoft",
        "Task manager, developer cache cleaner and app uninstaller.\nWritten in Rust. © Conaksoft",
    );
    let credits = style(theme::CAPTION, Tone::Secondary).center().wrap().attributed(text);
    // SAFETY: "Credits" takes an attributed string.
    unsafe {
        let options = NSDictionary::from_slices(&[ns_string!("Credits")], &[&*credits as &AnyObject]);
        NSApplication::sharedApplication(mtm).orderFrontStandardAboutPanelWithOptions(&options);
    }
}

// Sheets

/// A sheet with painted content above native buttons, so Return and Escape work as everywhere else.
struct Sheet {
    window: Retained<NSWindow>,
    canvas: Retained<Canvas>,
    foot: Retained<Canvas>,
}

const BUTTON_ROW: f64 = 60.0;

impl Sheet {
    /// `paint` scrolls when it's too tall; what `foot` paints always stays in view above the buttons.
    /// `button` gives the title of the confirming button and whether it destroys something; it's asked again
    /// after every repaint. Without one the sheet only has "Close".
    fn open(
        width: f64,
        paint: impl Fn(&mut Painter) -> f64 + 'static,
        foot: impl Fn(&mut Painter) -> f64 + 'static,
        button: Option<Box<dyn Fn() -> (String, bool)>>,
        yes: impl Fn() + 'static,
    ) -> Option<Rc<Sheet>> {
        let parent = main_window()?;
        let mtm = parent.mtm();
        let foot_height = Painter::height_of(width, &foot);
        let wanted = Painter::height_of(width, &paint) + foot_height + BUTTON_ROW;
        let height = wanted.min(parent.frame().size.height - 80.0).min(680.0);
        let scrolls = wanted > height;
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
        // SAFETY: released-when-closed is switched off, so Rust alone decides its lifetime.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), frame, NSWindowStyleMask::Titled, NSBackingStoreType::Buffered, false);
            window.setReleasedWhenClosed(false);
            window
        };
        window.setPreventsApplicationTerminationWhenModal(false);
        let (scroll, canvas) = Canvas::scrolling(mtm);
        let foot_canvas = Canvas::new(mtm);
        foot_canvas.set_paint(move |p| {
            if scrolls {
                p.line(0.0, 0.0, p.width);
            }
            foot(p)
        });
        let make = |title: &str, key: &str| {
            // SAFETY: targets are set by on_action below.
            let b = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(title), None, None, mtm) };
            b.setBezelStyle(NSBezelStyle::Push);
            b.setKeyEquivalent(&NSString::from_str(key));
            b
        };
        let cancel = make(if button.is_some() { l("Vazgeç", "Cancel") } else { l("Kapat", "Close") }, "\u{1b}");
        let ok = button.as_ref().map(|b| make(&b().0, "\r"));
        let sheet = Rc::new(Sheet { window: window.clone(), canvas: canvas.clone(), foot: foot_canvas.clone() });
        let end = |sheet: &Rc<Sheet>| {
            let sheet = Rc::downgrade(sheet);
            move || {
                if let Some(sheet) = sheet.upgrade() {
                    sheet.close();
                }
            }
        };
        on_action(&cancel, end(&sheet));
        if let Some(ok) = &ok {
            let close = end(&sheet);
            on_action(ok, move || {
                close();
                yes();
            });
        }
        let mut views: Vec<&NSView> = vec![&scroll, &foot_canvas, &cancel];
        if let Some(ok) = &ok {
            views.push(ok);
        }
        let (scroll2, foot2, cancel2, ok2) = (scroll.clone(), foot_canvas.clone(), cancel.clone(), ok.clone());
        let root = Frames::with(mtm, &views, move |r| {
            let body = r.h - BUTTON_ROW - foot_height;
            scroll2.setFrame(rect(r.x, r.y, r.w, body).ns());
            foot2.setFrame(rect(r.x, r.y + body, r.w, foot_height).ns());
            let mut right = r.right() - 18.0;
            for b in [ok2.as_ref(), Some(&cancel2)].into_iter().flatten() {
                let w = (b.intrinsicContentSize().width + 16.0).max(92.0);
                b.setFrame(rect(right - w, r.bottom() - 46.0, w, 30.0).ns());
                right -= w + 8.0;
            }
        });
        window.setContentView(Some(&root));
        let root2 = root.clone();
        canvas.set_paint(move |p| {
            let height = paint(p);
            if let (Some(ok), Some(button)) = (&ok, &button) {
                let (title, destructive) = button();
                ok.setTitle(&NSString::from_str(&title));
                ok.setHasDestructiveAction(destructive);
                ok.setBezelColor(Some(&theme::Color::from(if destructive { Tone::Red } else { Tone::CyanInk }).ns()));
                root2.arrange();
            }
            height
        });
        parent.beginSheet_completionHandler(&window, None);
        SHEET.with(|s| s.replace(Some(sheet.clone())));
        Some(sheet)
    }

    fn close(&self) {
        if let Some(parent) = self.window.sheetParent() {
            parent.endSheet(&self.window);
        }
        self.window.orderOut(None);
        SHEET.with(|s| s.replace(None));
        PROPERTIES.with(|p| p.replace(None));
    }
}

thread_local! {
    static SHEET: RefCell<Option<Rc<Sheet>>> = const { RefCell::new(None) };
    static PROPERTIES: RefCell<Option<Rc<Properties>>> = const { RefCell::new(None) };
}

/// One thing a cleanup removes.
pub struct Line {
    pub title: String,
    pub subtitle: String,
    pub size: u64,
    pub safety: Safety,
    /// Deleted by a command of macOS, which knows no Trash.
    pub permanent: bool,
}

/// Shown before any deletion: what goes, how much space comes back, and where it goes.
pub fn cleanup(lines: Vec<Line>, yes: impl Fn(bool) + 'static) {
    if lines.is_empty() {
        return;
    }
    let to_trash = Rc::new(Cell::new(false));
    let (state, for_button, for_yes) = (to_trash.clone(), to_trash.clone(), to_trash);
    let caution = lines.iter().any(|l| l.safety == Safety::Caution);
    let permanent = lines.iter().filter(|l| l.permanent).map(|l| l.title.as_str()).collect::<Vec<_>>().join(", ");
    let paint = move |p: &mut Painter| paint_cleanup(p, &lines);
    let foot = move |p: &mut Painter| paint_cleanup_foot(p, caution, &permanent, &state);
    let button = move || if for_button.get() { (l("Çöp Kutusu'na taşı", "Move to Trash").into(), false) } else { (l("Sil", "Delete").into(), true) };
    Sheet::open(560.0, paint, foot, Some(Box::new(button)), move || yes(for_yes.get()));
}

#[cfg(debug_assertions)]
pub fn close() {
    if let Some(sheet) = SHEET.with(|s| s.borrow().clone()) {
        sheet.close();
    }
}

fn refresh_sheet() {
    if let Some(sheet) = SHEET.with(|s| s.borrow().clone()) {
        sheet.canvas.refresh();
        sheet.foot.refresh();
    }
}

const PAD: f64 = 22.0;

fn paint_cleanup(p: &mut Painter, lines: &[Line]) -> f64 {
    let w = p.width - 2.0 * PAD;
    let total = fmt::file_size(lines.iter().map(|l| l.size).sum());
    p.icon_tile(PAD, PAD, 44.0, "sparkles", Tone::CyanInk);
    let mut y = PAD;
    y += p.text(PAD + 58.0, y, w - 58.0, &t!("{total} temizlenecek", "{total} to clean"), &style(rounded(21, Weight::Bold), Tone::Label)) + 3.0;
    let n = fmt::items(lines.len(), "öğe", "item", "items");
    let what = if lines.iter().all(|l| l.safety == Safety::Safe) {
        t!("{n} silinecek. Bunlar yeniden üretilebilir dosyalar; ilgili araç gerektiğinde tekrar indirir ya da derler.",
           "{n} will be deleted. These are regenerable files; the tools that made them download or rebuild them when needed.")
    } else {
        t!("{n} silinecek.", "{n} will be deleted.")
    };
    y += p.text(PAD + 58.0, y, w - 58.0, &what, &style(theme::CALLOUT, Tone::Secondary).wrap()) + 16.0;
    y = y.max(PAD + 60.0);

    let card = p.begin_card();
    let top = y;
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            p.line(PAD + 12.0, y, w - 12.0);
        }
        let size = fmt::file_size(line.size);
        p.text_in(rect(PAD + w - 112.0, y, 100.0, 44.0), &size, &style(theme::CALLOUT_BOLD, Tone::Label).right());
        let mut right = PAD + w - 122.0;
        if line.safety == Safety::Caution {
            right -= 72.0;
            p.chip(right, y + 13.0, l("Dikkat", "Caution"), Some("exclamationmark.triangle.fill"), Tone::AmberInk, theme::SMALL_BOLD);
            right -= 8.0;
        }
        let h = p.text(PAD + 12.0, y + 6.0, right - PAD - 12.0, &line.title, &style(theme::CALLOUT_MEDIUM, Tone::Label));
        p.text(PAD + 12.0, y + 7.0 + h, right - PAD - 12.0, &line.subtitle, &style(theme::CAPTION, Tone::Secondary).middle());
        y += 44.0;
    }
    p.end_card(card, rect(PAD, top, w, y - top));
    y
}

fn paint_cleanup_foot(p: &mut Painter, caution: bool, permanent: &str, to_trash: &Rc<Cell<bool>>) -> f64 {
    let (w, mut y) = (p.width - 2.0 * PAD, 14.0);
    if caution {
        y += paint_note(p, y, w, "exclamationmark.triangle.fill", true,
            l("“Dikkat” işaretli öğeler kendiliğinden geri gelmez; gerekirse elle yeniden oluşturman gerekir.",
              "Items marked “Caution” don't come back on their own; you may need to recreate them by hand.")) + 12.0;
    }
    if !permanent.is_empty() {
        // Shown whether the switch is on or not: appearing with it, the note would push the switch away.
        y += paint_note(p, y, w, "trash.slash.fill", true,
            &t!("{permanent}: Çöp Kutusu'na taşınamaz, her durumda kalıcı olarak silinir.", "{permanent}: can't go to the Trash, so this is always deleted permanently.")) + 12.0;
    }
    y + paint_trash_switch(p, y, w, to_trash,
        l("Silmek yerine Çöp Kutusu'na taşı", "Move to the Trash instead of deleting"),
        l("Alan, Çöp Kutusu boşaltılana kadar geri kazanılmaz.", "The space isn't freed until the Trash is emptied."),
        l("Kalıcı olarak silinir; bu geri alınamaz.", "Deleted permanently; this can't be undone.")) + 6.0
}

fn paint_note(p: &mut Painter, y: f64, w: f64, symbol: &str, warning: bool, text: &str) -> f64 {
    let card = p.begin_card();
    let ink = if warning { Tone::AmberInk } else { Tone::Secondary };
    p.symbol(rect(PAD + 11.0, y + 9.0, 16.0, 16.0), symbol, 12.0, Weight::Medium, ink);
    let h = p.text(PAD + 36.0, y + 9.0, w - 48.0, text, &style(theme::CALLOUT, ink).wrap()) + 18.0;
    let (fill, border) = if warning { (Tone::Amber.alpha(0.11), Tone::Amber.alpha(0.25)) } else { (Tone::Primary.alpha(0.035), Tone::Primary.alpha(0.07)) };
    p.end_card_tinted(card, rect(PAD, y, w, h), fill, border);
    h
}

fn paint_trash_switch(p: &mut Painter, y: f64, w: f64, to_trash: &Rc<Cell<bool>>, label: &str, on: &str, off: &str) -> f64 {
    let state = to_trash.clone();
    p.switch(id_of("trash"), PAD, y, to_trash.get(), label, move || {
        state.set(!state.get());
        refresh_sheet();
    });
    let h = p.text(PAD + 48.0, y + 3.0, w - 48.0, label, &style(theme::CALLOUT_MEDIUM, Tone::Label));
    let (text, tone) = if to_trash.get() { (on, Tone::Secondary) } else { (off, Tone::AmberInk) };
    27.0 + p.text(PAD + 48.0, y + h + 5.0, w - 48.0, text, &style(theme::CAPTION, tone).wrap())
}

/// Before removing an app: what goes where, and what can't come back.
pub fn uninstall(installed: InstalledApp, leftovers: Vec<Leftover>, running: bool, yes: impl Fn(bool) + 'static) {
    let to_trash = Rc::new(Cell::new(true));
    let (state, for_foot, for_button, for_yes) = (to_trash.clone(), to_trash.clone(), to_trash.clone(), to_trash);
    let open = running.then(|| installed.name.clone());
    let user_data = leftovers.iter().any(|l| l.kind.is_user_data());
    let any = !leftovers.is_empty();
    let paint = move |p: &mut Painter| paint_uninstall(p, &installed, &leftovers, state.get());
    let foot = move |p: &mut Painter| paint_uninstall_foot(p, open.as_deref(), user_data, any.then_some(&for_foot));
    let button = move || (l("Kaldır", "Uninstall").into(), !for_button.get());
    Sheet::open(580.0, paint, foot, Some(Box::new(button)), move || yes(for_yes.get()));
}

fn paint_uninstall(p: &mut Painter, a: &InstalledApp, leftovers: &[Leftover], to_trash: bool) -> f64 {
    let w = p.width - 2.0 * PAD;
    let name = &a.name;
    p.image(rect(PAD, PAD - 2.0, 52.0, 52.0), file_icon(&a.path));
    let mut y = PAD;
    y += p.text(PAD + 66.0, y, w - 66.0, &t!("{name} kaldırılacak", "Uninstall {name}"), &style(rounded(21, Weight::Bold), Tone::Label)) + 3.0;
    let total = fmt::file_size(a.size + leftovers.iter().map(|l| l.size).sum::<u64>());
    let what = if leftovers.is_empty() {
        t!("Yalnızca uygulama paketi, {total}.", "Only the app bundle, {total}.")
    } else {
        let n = fmt::items(leftovers.len(), "kalıntı öğe", "leftover item", "leftover items");
        t!("Uygulama paketi ve {n}, toplam {total}.", "The app bundle and {n}, {total} in total.")
    };
    p.text(PAD + 66.0, y, w - 66.0, &what, &style(theme::CALLOUT, Tone::Secondary).wrap());
    y = PAD + 66.0;

    let card = p.begin_card();
    let top = y;
    let trash = l("Çöp Kutusu'na", "to Trash");
    let rows = std::iter::once((a.name.clone(), tilde(&a.path), a.size, trash)).chain(leftovers.iter().map(|item| {
        let place = item.path.parent().map(tilde).unwrap_or_default();
        (file_name(&item.path), format!("{} · {place}", item.kind.title()), item.size, if to_trash { trash } else { l("kalıcı silinir", "deleted") })
    }));
    for (i, (title, subtitle, size, fate)) in rows.enumerate() {
        if i > 0 {
            p.line(PAD + 12.0, y, w - 12.0);
        }
        p.text_in(rect(PAD + w - 92.0, y, 80.0, 42.0), &fmt::file_size(size), &style(theme::CALLOUT_BOLD, Tone::Label).right());
        p.text_in(rect(PAD + w - 186.0, y, 90.0, 42.0), fate, &style(theme::font(10, Weight::Regular), Tone::Secondary).right());
        let h = p.text(PAD + 12.0, y + 5.0, w - 208.0, &title, &style(theme::CALLOUT_MEDIUM, Tone::Label).middle());
        p.text(PAD + 12.0, y + 6.0 + h, w - 208.0, &subtitle, &style(theme::CAPTION, Tone::Secondary).middle());
        y += 42.0;
    }
    p.end_card(card, rect(PAD, top, w, y - top));
    y += 12.0;

    y + paint_note(p, y, w, "trash", false,
        l("Uygulama paketi her zaman Çöp Kutusu'na taşınır; geri almak için oradan sürüklemen yeterli. Bazı uygulamalar için macOS yönetici parolası isteyebilir.",
          "The app bundle always goes to the Trash; to get it back, just drag it out. For some apps, macOS may ask for an administrator password."))
}

/// `open` is the app's name while it's running; the switch is only there when there are leftovers.
fn paint_uninstall_foot(p: &mut Painter, open: Option<&str>, user_data: bool, to_trash: Option<&Rc<Cell<bool>>>) -> f64 {
    let (w, mut y) = (p.width - 2.0 * PAD, 8.0);
    if let Some(name) = open {
        y += paint_note(p, y, w, "power", true,
            &t!("{name} şu anda açık. Önce normal yoldan kapanması istenecek; kaydedilmemiş işin varsa şimdi kaydet.",
                "{name} is running. It will be asked to quit normally first; if you have unsaved work, save it now.")) + 8.0;
    }
    if user_data {
        y += paint_note(p, y, w, "exclamationmark.triangle.fill", true,
            l("Seçili kalıntılarda uygulama verisi var: ayarlar, profiller ve oturumlar. Uygulamayı sonra yeniden kurarsan bunlar geri gelmez.",
              "The selected leftovers include app data: settings, profiles and sessions. They won't come back if you reinstall the app later.")) + 8.0;
    }
    if let Some(to_trash) = to_trash {
        y += 4.0;
        y += paint_trash_switch(p, y, w, to_trash,
            l("Kalıntı dosyaları da Çöp Kutusu'na taşı", "Move leftover files to the Trash too"),
            l("Alan, Çöp Kutusu boşaltılana kadar geri kazanılmaz.", "The space isn't freed until the Trash is emptied."),
            l("Kalıntılar kalıcı olarak silinir; bu geri alınamaz.", "Leftovers are deleted permanently; this can't be undone."));
    }
    y + 6.0
}

// Properties

struct Properties {
    process: Process,
    title: String,
    /// Found out in the background: command line, publisher.
    extra: RefCell<Option<(String, Option<String>)>>,
}

pub fn properties(pid: i32) {
    let app = app();
    let live = app.live.borrow();
    let Some(process) = live.process(pid).cloned() else { return };
    let title = live.group(pid).map(|g| g.name.clone()).unwrap_or_else(|| crate::monitor::groups::display_name(&process));
    drop(live);
    let path = process.info.bundle.clone().unwrap_or_else(|| process.info.path.clone());
    let properties = Rc::new(Properties { process, title, extra: RefCell::new(None) });
    let shown = properties.clone();
    if Sheet::open(560.0, move |p| paint_properties(p, &shown), |_| 0.0, None, || {}).is_none() {
        return;
    }
    PROPERTIES.with(|p| p.replace(Some(properties)));
    background(move || (processes::command_line(pid), publisher(&path)), move |_, found| {
        if let Some(properties) = PROPERTIES.with(|p| p.borrow().clone()).filter(|p| p.process.pid == pid) {
            properties.extra.replace(Some(found));
            refresh_sheet();
        }
    });
}

fn paint_properties(p: &mut Painter, shown: &Properties) -> f64 {
    let Properties { process, title, extra } = shown;
    let (w, info) = (p.width - 2.0 * PAD, &process.info);
    let extra = extra.borrow();
    match &info.bundle {
        Some(bundle) if has_icon(bundle) => p.image(rect(PAD, PAD - 2.0, 48.0, 48.0), file_icon(bundle)),
        _ => p.icon_tile(PAD, PAD, 44.0, "terminal", Tone::CyanInk),
    }
    let mut y = PAD;
    y += p.text(PAD + 60.0, y, w - 60.0, title, &style(rounded(20, Weight::Bold), Tone::Label)) + 2.0;
    p.text(PAD + 60.0, y, w - 60.0, &format!("PID {}", process.pid), &style(theme::CALLOUT, Tone::Secondary));
    y = PAD + 60.0;

    let wait = "…".to_string();
    let yes_no = |on: bool| if on { l("Evet", "Yes") } else { l("Hayır", "No") }.to_string();
    let parent = app().live.borrow().process(process.parent).map(|q| format!("{} ({})", q.info.name, q.pid)).unwrap_or_else(|| process.parent.to_string());
    let state = match process.state {
        State::Running => l("Çalışıyor", "Running"),
        State::Suspended => l("Askıya alındı", "Suspended"),
        State::Zombie => l("Kapanıyor", "Exiting"),
    };
    let rows: Vec<(&str, String)> = vec![
        (l("İşlem adı", "Process name"), info.name.clone()),
        (l("Yayımcı", "Publisher"), extra.as_ref().map_or(wait.clone(), |(_, p)| p.clone().unwrap_or_else(|| l("bilinmiyor", "unknown").into()))),
        (l("Konum", "Location"), tilde(&info.path)),
        (l("Komut satırı", "Command line"), extra.as_ref().map_or(wait, |(c, _)| c.clone())),
        (l("Kullanıcı", "User"), info.user.clone()),
        (l("Başlatan işlem", "Started by"), parent),
        (l("Başlangıç", "Started"), info.started.map(|s| format!("{} ({})", fmt::date_time(s), fmt::relative(s))).unwrap_or_default()),
        (l("Durum", "Status"), state.into()),
        (l("CPU süresi", "CPU time"), fmt::cpu_time(process.cpu_time)),
        (l("Bellek", "Memory"), fmt::memory(process.memory)),
        (l("İş parçacıkları", "Threads"), process.threads.map_or("—".into(), |n| n.to_string())),
        (l("Öncelik", "Priority"), format!("{} ({})", crate::ui::actions::priority_title(process.nice), process.nice)),
        (l("Mimari", "Architecture"), architecture(process)),
        (l("Verimlilik modu", "Efficiency mode"), yes_no(process.efficient)),
    ];
    let card = p.begin_card();
    let top = y;
    y += 6.0;
    let copy: String = rows.iter().map(|(k, v)| format!("{k}: {v}\n")).collect();
    for (key, value) in rows.iter().filter(|(_, v)| !v.is_empty()) {
        p.text(PAD + 14.0, y + 4.0, 130.0, key, &style(theme::CALLOUT, Tone::Secondary));
        // Long command lines are cut; copying gives the whole text.
        let value: String = if value.chars().count() > 600 { value.chars().take(600).chain("…".chars()).collect() } else { value.clone() };
        y += p.text(PAD + 150.0, y + 4.0, w - 164.0, &value, &style(theme::CALLOUT, Tone::Label).wrap()).max(15.0) + 8.0;
    }
    y += 6.0;
    p.end_card(card, rect(PAD, top, w, y - top));
    y += 12.0;
    let path = info.path.clone();
    let mut x = PAD;
    x += p.button(id_of("reveal"), x, y, l("Finder'da göster", "Show in Finder"), Some("magnifyingglass"), crate::ui::canvas::ButtonKind::Plain, true, move || {
        crate::ui::actions::show_file(path.clone());
    }) + 8.0;
    p.button(id_of("copy"), x, y, l("Bilgileri kopyala", "Copy details"), Some("doc.on.doc"), crate::ui::canvas::ButtonKind::Plain, true, move || copy_text(&copy));
    y + 30.0
}

pub fn architecture(p: &Process) -> String {
    if p.info.translated {
        "x64 (Rosetta)".into()
    } else if cfg!(target_arch = "aarch64") {
        "ARM64".into()
    } else {
        "x64".into()
    }
}
