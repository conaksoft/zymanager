//! AppKit's callbacks for the application, the window and its toolbar.

use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationDelegate, NSBezelStyle, NSButton, NSCellImagePosition, NSFont, NSImage, NSPopoverDelegate, NSSearchToolbarItem,
    NSToolbar, NSToolbarDelegate, NSToolbarFlexibleSpaceItemIdentifier, NSToolbarItem, NSToolbarSidebarTrackingSeparatorItemIdentifier,
    NSToolbarToggleSidebarItemIdentifier, NSWindowDelegate,
};
use objc2_foundation::{NSArray, NSNotification, NSObject, NSObjectProtocol, NSString};

use crate::ui::app::{App, app};
use crate::ui::control::{Menu, on_action};

pub type Action = Rc<dyn Fn()>;

/// A button in the toolbar.
#[derive(Clone)]
pub struct Tool {
    pub id: &'static str,
    pub title: String,
    pub symbol: &'static str,
    pub enabled: bool,
    pub action: ToolAction,
}

#[derive(Clone)]
pub enum ToolAction {
    Run(Action),
    Menu(Rc<dyn Fn() -> Menu>),
}

impl Tool {
    pub fn new(id: &'static str, title: &str, symbol: &'static str, action: impl Fn() + 'static) -> Tool {
        Tool { id, title: title.into(), symbol, enabled: true, action: ToolAction::Run(Rc::new(action)) }
    }

    pub fn menu(id: &'static str, title: &str, symbol: &'static str, menu: impl Fn() -> Menu + 'static) -> Tool {
        Tool { action: ToolAction::Menu(Rc::new(menu)), ..Tool::new(id, title, symbol, || {}) }
    }

    pub fn enabled(mut self, on: bool) -> Tool {
        self.enabled = on;
        self
    }
}

pub const SEARCH: &str = "search";

#[derive(Default)]
pub struct DelegateIvars {
    tools: RefCell<Vec<Tool>>,
    /// In the order of the tools.
    buttons: RefCell<Vec<(Retained<NSToolbarItem>, Retained<NSButton>)>>,
    search: RefCell<Option<(String, Retained<NSSearchToolbarItem>)>>,
    prompt: RefCell<String>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; this class doesn't implement Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    pub struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self, _notification: &NSNotification) {
            App::launch(self.mtm(), self.retain_self());
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _sender: &NSApplication, _visible: bool) -> bool {
            app().open_window();
            false
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn quits_with_window(&self, _sender: &NSApplication) -> bool {
            // It stays in the menu bar.
            false
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn terminating(&self, _notification: &NSNotification) {
            app().live.borrow_mut().history.save();
        }

        #[unsafe(method(applicationSupportsSecureRestorableState:))]
        fn secure_state(&self, _sender: &NSApplication) -> bool {
            true
        }

        #[unsafe(method(applicationDidBecomeActive:))]
        fn became_active(&self, _notification: &NSNotification) {
            // Perhaps back from System Settings with the permission switched on.
            crate::ui::pages::access::check_soon();
        }
    }

    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn occlusion_changed(&self, _notification: &NSNotification) {
            app().visibility_changed();
        }

        #[unsafe(method(windowDidResize:))]
        fn resized(&self, _notification: &NSNotification) {
            if let Some(window) = app().window() {
                window.layout_banner();
            }
        }
    }

    unsafe impl NSPopoverDelegate for Delegate {
        #[unsafe(method(popoverDidClose:))]
        fn popover_closed(&self, _notification: &NSNotification) {
            app().update_monitoring();
        }
    }

    unsafe impl NSToolbarDelegate for Delegate {
        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn toolbar_item(&self, _toolbar: &NSToolbar, id: &NSString, _inserted: bool) -> Option<Retained<NSToolbarItem>> {
            self.make_item(id)
        }

        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn default_items(&self, _toolbar: &NSToolbar) -> Retained<NSArray<NSString>> {
            fixed_items()
        }

        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed_items(&self, _toolbar: &NSToolbar) -> Retained<NSArray<NSString>> {
            fixed_items()
        }
    }
);

/// The sidebar button and the line that follows the sidebar's edge; the rest changes with the page.
fn fixed_items() -> Retained<NSArray<NSString>> {
    // SAFETY: AppKit constants.
    let (toggle, separator) = unsafe { (NSToolbarToggleSidebarItemIdentifier, NSToolbarSidebarTrackingSeparatorItemIdentifier) };
    NSArray::from_slice(&[toggle, separator])
}

/// Writes a tool's title and symbol on its button.
fn label(item: &NSToolbarItem, button: &NSButton, tool: &Tool) {
    let title = NSString::from_str(&tool.title);
    button.setTitle(&title);
    button.setImage(NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(tool.symbol), Some(&title)).as_deref());
    button.setToolTip(Some(&title));
    item.setLabel(&title);
}

impl Delegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Delegate> {
        let this = Delegate::alloc(mtm).set_ivars(DelegateIvars::default());
        // SAFETY: NSObject's init.
        unsafe { msg_send![super(this), init] }
    }

    fn retain_self(&self) -> Retained<Delegate> {
        objc2::Message::retain(self)
    }

    fn make_item(&self, id: &NSString) -> Option<Retained<NSToolbarItem>> {
        let name = id.to_string();
        let mtm = self.mtm();
        if name == SEARCH {
            let item = NSSearchToolbarItem::initWithItemIdentifier(NSSearchToolbarItem::alloc(mtm), id);
            let field = item.searchField();
            field.setPlaceholderString(Some(&NSString::from_str(&self.ivars().prompt.borrow())));
            field.setSendsSearchStringImmediately(true);
            item.setPreferredWidthForSearchField(200.0);
            let source = field.clone();
            on_action(&field, move || {
                let query = source.stringValue().to_string();
                if let Some(window) = app().window() {
                    window.search(&query);
                }
            });
            self.ivars().search.replace(Some((self.ivars().prompt.borrow().clone(), item.clone())));
            return Some(item.into_super());
        }
        let tool = self.ivars().tools.borrow().iter().find(|t| t.id == name)?.clone();
        let button = NSButton::new(mtm);
        button.setBezelStyle(NSBezelStyle::Toolbar);
        button.setImagePosition(NSCellImagePosition::ImageLeading);
        button.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        button.setEnabled(tool.enabled);
        let (own, weak) = (tool.id, button.clone());
        on_action(&button, move || {
            // Looked up at click time: the tool may have been replaced since the button was made.
            let action = app().delegate.ivars().tools.borrow().iter().find(|t| t.id == own).map(|t| t.action.clone());
            match action {
                Some(ToolAction::Run(run)) => run(),
                Some(ToolAction::Menu(menu)) => menu().show(&weak, 0.0, weak.bounds().size.height + 6.0),
                None => {}
            }
        });
        let item = NSToolbarItem::initWithItemIdentifier(NSToolbarItem::alloc(mtm), id);
        label(&item, &button, &tool);
        item.setView(Some(&button));
        self.ivars().buttons.borrow_mut().push((item.clone(), button));
        Some(item)
    }

    /// Replaces the page's buttons. As long as they are the same ones, only what they show changes: a new toolbar
    /// would also replace the search field somebody may be typing in.
    pub fn set_tools(&self, toolbar: &NSToolbar, tools: Vec<Tool>, prompt: Option<String>) {
        let ivars = self.ivars();
        let same = {
            let old = ivars.tools.borrow();
            let old_prompt = ivars.search.borrow().as_ref().map(|(p, _)| p.clone());
            old.iter().map(|t| t.id).eq(tools.iter().map(|t| t.id)) && old_prompt == prompt
        };
        if same {
            let old = ivars.tools.replace(tools.clone());
            let buttons = ivars.buttons.borrow().clone();
            for ((old, new), (item, button)) in old.iter().zip(&tools).zip(&buttons) {
                if (&old.title, old.symbol) != (&new.title, new.symbol) {
                    label(item, button, new);
                }
                if button.isEnabled() != new.enabled {
                    button.setEnabled(new.enabled);
                }
            }
            return;
        }
        self.end_search();
        ivars.search.replace(None);
        ivars.buttons.borrow_mut().clear();
        // Everything after the sidebar's own two items belongs to the page.
        while toolbar.items().count() > 2 {
            toolbar.removeItemAtIndex(toolbar.items().count() as isize - 1);
        }
        let ids: Vec<&'static str> = tools.iter().map(|t| t.id).collect();
        ivars.tools.replace(tools);
        // SAFETY: an AppKit constant.
        toolbar.insertItemWithItemIdentifier_atIndex(unsafe { NSToolbarFlexibleSpaceItemIdentifier }, toolbar.items().count() as isize);
        for id in ids {
            toolbar.insertItemWithItemIdentifier_atIndex(&NSString::from_str(id), toolbar.items().count() as isize);
        }
        if let Some(prompt) = prompt {
            ivars.prompt.replace(prompt);
            toolbar.insertItemWithItemIdentifier_atIndex(&NSString::from_str(SEARCH), toolbar.items().count() as isize);
        }
    }

    fn search_item(&self) -> Option<Retained<NSSearchToolbarItem>> {
        self.ivars().search.borrow().as_ref().map(|(_, item)| item.clone())
    }

    pub fn focus_search(&self) {
        if let Some(item) = self.search_item() {
            item.beginSearchInteraction();
        }
    }

    /// Empties and leaves the search field. AppKit raises an exception, which ends the app, when the field is
    /// taken out of the toolbar while somebody types in it.
    pub fn end_search(&self) {
        if let Some(item) = self.search_item() {
            item.searchField().setStringValue(&NSString::new());
            item.endSearchInteraction();
        }
    }

    pub fn as_window_delegate(&self) -> &ProtocolObject<dyn NSWindowDelegate> {
        ProtocolObject::from_ref(self)
    }
}
