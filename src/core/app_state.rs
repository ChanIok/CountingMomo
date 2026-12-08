use std::cell::RefCell;

use crate::core::{i18n, startup};
use crate::features::{catalog_update, result, scan, settings, window};
use crate::ui::{main_window, shared_render_resources, status_window, theme};

#[derive(Default)]
pub struct AppState {
    pub startup: RefCell<startup::State>,
    pub settings: RefCell<settings::State>,
    pub catalog_update: RefCell<catalog_update::State>,
    pub result: RefCell<result::State>,
    pub i18n: RefCell<i18n::State>,
    pub scan: RefCell<scan::State>,
    pub window: RefCell<window::State>,
    pub theme: RefCell<theme::State>,
    pub shared_render_resources: RefCell<shared_render_resources::State>,
    pub main_window: RefCell<main_window::State>,
    pub status_window: RefCell<status_window::State>,
}
