//! The application's menus.

use objc2::sel;
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSEventType, NSStandardKeyBindingResponding, NSTextView};

use crate::i18n::l;
use crate::monitor::Speed;
use crate::settings;
use crate::ui::app::{App, app};
use crate::ui::control::Menu;
use crate::ui::window::PageId;
use crate::ui::{actions, dialogs};

pub fn install(owner: &App) {
    let mtm = owner.mtm;
    let bar = Menu::new(mtm);

    let own = Menu::titled("ZyManager", mtm);
    own.item(l("ZyManager Hakkında", "About ZyManager"), dialogs::about);
    own.separator();
    own.item(l("Ayarlar…", "Settings…"), || app().show(PageId::Settings)).key(",");
    own.separator();
    own.standard(l("ZyManager'ı Gizle", "Hide ZyManager"), sel!(hide:), "h");
    own.standard(l("Diğerlerini Gizle", "Hide Others"), sel!(hideOtherApplications:), "h")
        .modifiers(NSEventModifierFlags::Command | NSEventModifierFlags::Option);
    own.standard(l("Tümünü Göster", "Show All"), sel!(unhideAllApplications:), "");
    own.separator();
    own.standard(l("ZyManager'dan Çık", "Quit ZyManager"), sel!(terminate:), "q");
    bar.submenu("ZyManager", &own);

    let file = Menu::titled(l("Dosya", "File"), mtm);
    file.item(l("Yeni görev çalıştır…", "Run new task…"), actions::run_new_task).key("n");
    file.item(l("Görevi sonlandır", "End task"), end_task).key("\u{8}");
    file.separator();
    file.standard(l("Pencereyi Kapat", "Close Window"), sel!(performClose:), "w");
    bar.submenu(l("Dosya", "File"), &file);

    // Text fields rely on these for ⌘C, ⌘V and friends.
    let edit = Menu::titled(l("Düzen", "Edit"), mtm);
    edit.standard(l("Geri Al", "Undo"), sel!(undo:), "z");
    edit.separator();
    edit.standard(l("Kes", "Cut"), sel!(cut:), "x");
    edit.standard(l("Kopyala", "Copy"), sel!(copy:), "c");
    edit.standard(l("Yapıştır", "Paste"), sel!(paste:), "v");
    edit.standard(l("Tümünü Seç", "Select All"), sel!(selectAll:), "a");
    edit.separator();
    edit.item(l("Bul", "Find"), || app().delegate.focus_search()).key("f");
    bar.submenu(l("Düzen", "Edit"), &edit);

    let view = Menu::titled(l("Görünüm", "View"), mtm);
    for (i, page) in PageId::SIDEBAR.into_iter().enumerate().take(9) {
        view.item(page.title(), move || app().show(page)).key(&(i + 1).to_string());
    }
    for page in PageId::SIDEBAR.into_iter().skip(9).filter(|p| *p != PageId::Settings) {
        view.item(page.title(), move || app().show(page));
    }
    view.separator();
    view.item(l("Şimdi yenile", "Refresh now"), || {
        if let Some(window) = app().window() {
            window.rescan();
        }
    })
    .key("r");
    let speeds = Menu::titled("", mtm);
    for speed in Speed::ALL {
        speeds.item(speed_title(speed), move || app().set_speed(speed)).checked(speed == owner.speed());
    }
    view.submenu(l("Güncelleme hızı", "Update speed"), &speeds);
    view.item(l("Her zaman üstte", "Always on top"), || {
        settings::set_bool(settings::ALWAYS_ON_TOP, !settings::bool(settings::ALWAYS_ON_TOP, false));
        apply_window_level(&app());
        install(&app());
        app().data_changed();
    })
    .checked(settings::bool(settings::ALWAYS_ON_TOP, false));
    view.separator();
    view.standard(l("Kenar Çubuğunu Göster/Gizle", "Toggle Sidebar"), sel!(toggleSidebar:), "s")
        .modifiers(NSEventModifierFlags::Command | NSEventModifierFlags::Control);
    view.standard(l("Tam Ekran", "Full Screen"), sel!(toggleFullScreen:), "f")
        .modifiers(NSEventModifierFlags::Command | NSEventModifierFlags::Control);
    bar.submenu(l("Görünüm", "View"), &view);

    let window = Menu::titled(l("Pencere", "Window"), mtm);
    window.standard(l("Küçült", "Minimize"), sel!(performMiniaturize:), "m");
    window.standard(l("Büyüt/Küçült", "Zoom"), sel!(performZoom:), "");
    window.separator();
    window.item(l("ZyManager penceresi", "ZyManager window"), || app().open_window()).key("0");
    bar.submenu(l("Pencere", "Window"), &window);

    let ns = NSApplication::sharedApplication(mtm);
    ns.setMainMenu(Some(&bar.menu));
    ns.setWindowsMenu(Some(&window.menu));
}

/// The menu gets ⌘⌫ before a text field does. While somebody types, it deletes to the start of the line, as
/// everywhere on the Mac.
fn end_task() {
    let app = app();
    let ns = NSApplication::sharedApplication(app.mtm);
    let typed = ns.currentEvent().is_some_and(|e| e.r#type() == NSEventType::KeyDown && e.modifierFlags().contains(NSEventModifierFlags::Command));
    let editor = ns.keyWindow().and_then(|w| w.firstResponder()).and_then(|r| r.downcast::<NSTextView>().ok());
    if let Some(editor) = editor.filter(|_| typed) {
        // SAFETY: any sender will do.
        unsafe { editor.deleteToBeginningOfLine(None) };
    } else if let Some(window) = app.window() {
        window.end_task();
    }
}

pub fn speed_title(speed: Speed) -> &'static str {
    match speed {
        Speed::High => l("Yüksek", "High"),
        Speed::Normal => l("Normal", "Normal"),
        Speed::Low => l("Düşük", "Low"),
        Speed::Paused => l("Duraklatıldı", "Paused"),
    }
}

pub fn apply_window_level(app: &App) {
    if let Some(window) = app.window() {
        let level = if settings::bool(settings::ALWAYS_ON_TOP, false) {
            objc2_app_kit::NSFloatingWindowLevel
        } else {
            objc2_app_kit::NSNormalWindowLevel
        };
        window.window().setLevel(level);
    }
}
