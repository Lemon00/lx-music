use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use std::cell::{Cell, RefCell};

mod imp {
    use super::*;

    type ChangedHandler = Box<dyn Fn(bool)>;

    #[derive(Default)]
    pub struct AdaptiveShell {
        pub child: RefCell<Option<gtk::Widget>>,
        pub compact: Cell<Option<bool>>,
        pub breakpoint: Cell<i32>,
        pub minimum_width: Cell<Option<i32>>,
        pub changed: RefCell<Option<ChangedHandler>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for AdaptiveShell {
        const NAME: &'static str = "LxAdaptiveShell";
        type Type = super::AdaptiveShell;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for AdaptiveShell {
        fn dispose(&self) {
            self.changed.borrow_mut().take();
            if let Some(child) = self.child.borrow_mut().take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for AdaptiveShell {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let measured = self
                .child
                .borrow()
                .as_ref()
                .map_or((0, 0, -1, -1), |child| {
                    let constrained = if orientation == gtk::Orientation::Vertical && for_size >= 0
                    {
                        for_size.max(child.measure(gtk::Orientation::Horizontal, -1).0)
                    } else {
                        for_size
                    };
                    child.measure(orientation, constrained)
                });
            if orientation == gtk::Orientation::Horizontal {
                if let Some(minimum) = self.minimum_width.get() {
                    // The expanded header must not prevent allocating the compact
                    // shell. The window supplies the normal/mini minimum size.
                    return (measured.0.min(minimum), measured.1, measured.2, measured.3);
                }
            }
            measured
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(child) = self.child.borrow().as_ref() {
                // A breakpoint change is applied at the next idle. Keep the old
                // layout's minimum for this one frame, then allocate the compact
                // layout normally, without asking GTK to measure below its minimum.
                let child_width = width.max(child.measure(gtk::Orientation::Horizontal, -1).0);
                child.allocate(child_width, height, baseline, None);
            }
            let compact = width < self.breakpoint.get();
            if self.compact.replace(Some(compact)) != Some(compact) {
                // Reconfigure only at a breakpoint, outside allocation. No timer
                // or frame callback runs while the window is idle.
                let weak = self.obj().downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(shell) = weak.upgrade() {
                        if let Some(changed) = shell.imp().changed.borrow().as_ref() {
                            changed(shell.imp().compact.get().unwrap_or(false));
                        }
                    }
                });
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(child) = self.child.borrow().as_ref() {
                self.obj().snapshot_child(child, snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct AdaptiveShell(ObjectSubclass<imp::AdaptiveShell>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl AdaptiveShell {
    pub(in crate::ui) fn new(
        child: &impl IsA<gtk::Widget>,
        changed: impl Fn(bool) + 'static,
    ) -> Self {
        let shell = Self::with_breakpoint(child, 1040, changed);
        shell.imp().minimum_width.set(Some(480));
        shell
    }

    pub(in crate::ui) fn with_breakpoint(
        child: &impl IsA<gtk::Widget>,
        breakpoint: i32,
        changed: impl Fn(bool) + 'static,
    ) -> Self {
        let shell: Self = glib::Object::new();
        shell.imp().breakpoint.set(breakpoint);
        child.set_parent(&shell);
        *shell.imp().child.borrow_mut() = Some(child.as_ref().clone());
        *shell.imp().changed.borrow_mut() = Some(Box::new(changed));
        shell
    }
}
