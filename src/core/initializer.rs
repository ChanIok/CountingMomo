use crate::core::app_state::AppState;
use crate::core::message::Error;
use crate::core::{i18n, startup};
use crate::features::{app_update, catalog_update, scan, settings, window};
use crate::ui::{composition, main_window, status_window, theme};

pub fn initialize_application(
    state: &AppState,
    arguments: &[u16],
    show_command: i32,
) -> Result<startup::Action, Error> {
    i18n::set_language(state, i18n::system_language());
    let action = startup::prepare(state, arguments, show_command)?;
    if action == startup::Action::ActivateExisting {
        main_window::activate_existing()?;
        return Ok(startup::Action::Exit);
    }
    if action == startup::Action::Exit {
        return Ok(startup::Action::Exit);
    }

    settings::initialize(state)?;

    let game = window::find(None, window::GAME_EXECUTABLE).ok();
    state.window.borrow_mut().game = game;

    theme::initialize(state)?;
    composition::initialize(state)?;
    main_window::create(state)?;
    let main_hwnd = state.main_window.borrow().hwnd;
    theme::watch(state, main_hwnd, main_window::THEME_UPDATE)?;
    status_window::create(state)?;
    scan::check_hotkey(state);
    main_window::refresh(state);
    app_update::cleanup_stale_files();
    app_update::start_auto(state);
    catalog_update::start_auto(state);

    Ok(startup::Action::Run)
}
