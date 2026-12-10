use crate::core::app_state::AppState;
use crate::core::startup;
use crate::features::{app_update, catalog_update, scan};
use crate::ui::{main_window, status_window, theme};

pub fn shutdown_application(state: &AppState) {
    // Close UI entry points before waiting on worker thread cleanup (such as window restore).
    main_window::prepare_shutdown(state);
    app_update::shutdown(state);
    catalog_update::shutdown(state);
    scan::job::shutdown(state);
    // Revoke theme watcher before destroying the message target window.
    theme::shutdown(state);
    status_window::destroy(state);
    main_window::destroy(state);
    startup::release_instance(state);
}
