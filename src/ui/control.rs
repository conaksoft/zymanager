//! Closures as targets for menu items and buttons, and a small menu builder.

use std::ffi::c_void;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSControl, NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventModifierFlags, NSImage, NSMenu, NSMenuItem, NSView};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSString};

define_class!(
    // SAFETY: NSObject has no subclassing requirements; this class doesn't implement Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<dyn Fn()>]
    pub struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(fire:))]
        fn fire(&self, _sender: Option<&AnyObject>) {
            let action = self.ivars().clone();
            action();
        }
    }
);

impl Target {
    pub fn new(mtm: MainThreadMarker, action: impl Fn() + 'static) -> Retained<Target> {
        let this = Target::alloc(mtm).set_ivars(Rc::new(action));
        // SAFETY: NSObject's init.
        unsafe { msg_send![super(this), init] }
    }
}

unsafe extern "C" {
    fn objc_setAssociatedObject(object: *const AnyObject, key: *const c_void, value: *const AnyObject, policy: usize);
}

/// Controls don't keep their target alive, so it's attached to the control itself.
pub fn on_action(control: &NSControl, action: impl Fn() + 'static) {
    static KEY: u8 = 0;
    const RETAIN_NONATOMIC: usize = 1;
    let target = Target::new(control.mtm(), action);
    // SAFETY: the target implements fire: and lives as long as the control.
    unsafe {
        control.setTarget(Some(&target));
        control.setAction(Some(sel!(fire:)));
        objc_setAssociatedObject((&raw const *control).cast(), (&raw const KEY).cast(), Retained::as_ptr(&target).cast(), RETAIN_NONATOMIC);
    }
}

pub struct Menu {
    pub menu: Retained<NSMenu>,
    mtm: MainThreadMarker,
}

impl Menu {
    pub fn new(mtm: MainThreadMarker) -> Menu {
        Menu::titled("", mtm)
    }

    pub fn titled(title: &str, mtm: MainThreadMarker) -> Menu {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
        // Items are enabled by hand, when the menu is built.
        menu.setAutoenablesItems(false);
        Menu { menu, mtm }
    }

    pub fn item(&self, title: &str, action: impl Fn() + 'static) -> Item {
        let item = NSMenuItem::new(self.mtm);
        item.setTitle(&NSString::from_str(title));
        let target = Target::new(self.mtm, action);
        // SAFETY: the target implements fire:; the represented object keeps it alive with the item.
        unsafe {
            item.setTarget(Some(&target));
            item.setAction(Some(sel!(fire:)));
            item.setRepresentedObject(Some(&target));
        }
        self.menu.addItem(&item);
        Item(item)
    }

    /// An item handled by whatever has the focus (Copy, Close…).
    pub fn standard(&self, title: &str, action: objc2::runtime::Sel, key: &str) -> Item {
        // SAFETY: standard AppKit actions.
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(self.mtm), &NSString::from_str(title), Some(action), &NSString::from_str(key))
        };
        self.menu.addItem(&item);
        Item(item)
    }

    pub fn separator(&self) {
        self.menu.addItem(&NSMenuItem::separatorItem(self.mtm));
    }

    pub fn submenu(&self, title: &str, menu: &Menu) -> Item {
        let item = NSMenuItem::new(self.mtm);
        item.setTitle(&NSString::from_str(title));
        item.setSubmenu(Some(&menu.menu));
        self.menu.addItem(&item);
        Item(item)
    }

    /// Opens at a place in the view. A toolbar button without room for it is in the "»" menu instead and in no
    /// window; its menu opens at the pointer.
    pub fn show(&self, view: &NSView, x: f64, y: f64) {
        let shown = view.window().is_some();
        let at = if shown { NSPoint::new(x, y) } else { NSEvent::mouseLocation() };
        self.menu.popUpMenuPositioningItem_atLocation_inView(None, at, shown.then_some(view));
    }
}

pub struct Item(pub Retained<NSMenuItem>);

impl Item {
    pub fn enabled(self, on: bool) -> Item {
        self.0.setEnabled(on);
        self
    }

    pub fn checked(self, on: bool) -> Item {
        self.0.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        self
    }

    pub fn symbol(self, name: &str) -> Item {
        self.0.setImage(NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None).as_deref());
        self
    }

    /// ⌘ plus this key.
    pub fn key(self, key: &str) -> Item {
        self.0.setKeyEquivalent(&NSString::from_str(key));
        self
    }

    pub fn modifiers(self, flags: NSEventModifierFlags) -> Item {
        self.0.setKeyEquivalentModifierMask(flags);
        self
    }
}
