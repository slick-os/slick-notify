mod dbus;
mod ui;

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::gio;
use gtk4::prelude::*;
use gtk4::Application;

use crate::ui::NotificationCenter;

fn main() -> gtk4::glib::ExitCode {
    let app = Application::builder()
        .application_id("org.slickos.Notify")
        .build();

    let owner_guard: Rc<RefCell<Option<gio::OwnerId>>> = Rc::new(RefCell::new(None));
    let owner_guard_activate = Rc::clone(&owner_guard);

    app.connect_activate(move |app| {
        if owner_guard_activate.borrow().is_some() {
            return;
        }
        let center = Rc::new(NotificationCenter::new(app));
        let owner_id = dbus::start_dbus_server(center);
        *owner_guard_activate.borrow_mut() = Some(owner_id);
    });

    // Keep the GTK main loop alive even when no notification window is visible.
    let _hold = app.hold();
    app.run()
}
