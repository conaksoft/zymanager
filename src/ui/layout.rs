//! A view that places its children with a plain function of its size.

use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSResponder, NSView};
use objc2_foundation::{NSObjectProtocol, NSRect, NSSize};

use crate::ui::canvas::{Rect, rect};

type Arrange = Rc<dyn Fn(Rect)>;

pub struct FramesIvars {
    arrange: RefCell<Option<Arrange>>,
    /// Keep the children out from under the window's toolbar.
    below_toolbar: bool,
}

define_class!(
    // SAFETY: NSView may be subclassed; this class doesn't implement Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = FramesIvars]
    pub struct Frames;

    unsafe impl NSObjectProtocol for Frames {}

    impl Frames {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.arrange();
        }

        #[unsafe(method(layout))]
        fn layout(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            self.arrange();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            self.arrange();
        }
    }
);

impl Frames {
    pub fn new(mtm: MainThreadMarker, below_toolbar: bool) -> Retained<Frames> {
        let this = Frames::alloc(mtm).set_ivars(FramesIvars { arrange: RefCell::new(None), below_toolbar });
        // SAFETY: NSView's designated initializer.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    /// A view holding `children`, placed by `arrange` whenever the size changes.
    pub fn with(mtm: MainThreadMarker, children: &[&NSView], arrange: impl Fn(Rect) + 'static) -> Retained<Frames> {
        let frames = Frames::new(mtm, false);
        for child in children {
            frames.addSubview(child);
        }
        frames.set_arrange(arrange);
        frames
    }

    pub fn set_arrange(&self, arrange: impl Fn(Rect) + 'static) {
        self.ivars().arrange.replace(Some(Rc::new(arrange)));
        self.arrange();
    }

    pub fn arrange(&self) {
        let size = self.frame().size;
        let mut top = 0.0;
        if self.ivars().below_toolbar && let Some(window) = self.window() {
            let content = window.contentView().map_or(size.height, |v| v.frame().size.height);
            let usable = window.contentLayoutRect();
            top = (content - usable.origin.y - usable.size.height).max(0.0);
        }
        let arrange = self.ivars().arrange.borrow().clone();
        if let Some(arrange) = arrange
            && size.width > 1.0
        {
            arrange(rect(0.0, top, size.width, (size.height - top).max(0.0)));
        }
    }
}
