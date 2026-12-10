use std::cell::RefCell;

use crate::core::{i18n, startup};
use crate::features::{app_update, catalog_update, result, scan, settings, window};
use crate::ui::{main_window, shared_render_resources, status_window, theme};

#[derive(Default)]
pub struct AppState {
    // Field order governs drop order: revoke theme callbacks first, drop window visuals/targets
    // before shared DComp/D2D/D3D devices, and release the single-instance mutex last.
    pub theme: RefCell<theme::State>,
    pub status_window: RefCell<status_window::State>,
    pub main_window: RefCell<main_window::State>,
    pub shared_render_resources: RefCell<shared_render_resources::State>,
    pub scan: RefCell<scan::State>,
    pub app_update: RefCell<app_update::State>,
    pub catalog_update: RefCell<catalog_update::State>,
    pub window: RefCell<window::State>,
    pub result: RefCell<result::State>,
    pub settings: RefCell<settings::State>,
    pub i18n: RefCell<i18n::State>,
    pub startup: RefCell<startup::State>,
}
