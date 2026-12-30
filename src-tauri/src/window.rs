//! The popover and the settings window exist only while someone is using them. A hidden webview
//! keeps a display link running at the screen's refresh rate and its web process resident, so
//! each window is built from its config when first shown and destroyed once it has stayed hidden.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use tauri::{
    AppHandle, Manager, WebviewWindow, WebviewWindowBuilder, WindowEvent, webview::PageLoadEvent,
};
use tauri_plugin_positioner::{Position, WindowExt};

use crate::app_state::AppState;

pub const POPOVER: &str = "main";
pub const SETTINGS: &str = "settings";

/// How long a hidden window is kept, so that reopening it soon is immediate.
///
/// shortcut: tao never frees an `NSWindow` it created, so each rebuild leaves about 0.4 MB behind;
/// keep windows longer if they are ever rebuilt hundreds of times between two launches.
const HIDDEN_LIFETIME: Duration = Duration::from_secs(60);

/// Pressing the menu bar icon takes the focus from an open popover, which hides it just before
/// the press itself is reported.
const PRESS_DELAY: Duration = Duration::from_millis(250);

#[derive(Default)]
pub struct Windows(Mutex<HashMap<String, Slot>>);

#[derive(Default)]
struct Slot {
    loaded: bool,
    wanted: bool,
    /// Counts shows and hides, so an expiry from an earlier hide cannot destroy the window.
    turn: u64,
    hidden_at: Option<Instant>,
}

impl Slot {
    /// Returns whether the page can go on screen now; otherwise its load will put it there. Asking
    /// twice does not wait for the load, so a page that failed to load cannot keep the window away.
    fn show(&mut self) -> bool {
        let asked_before = std::mem::replace(&mut self.wanted, true);
        self.hidden_at = None;
        self.turn += 1;
        self.loaded || asked_before
    }

    /// Returns whether the page that just loaded is still asked for.
    fn load(&mut self) -> bool {
        self.loaded = true;
        self.wanted
    }

    /// Returns the turn the expiry of this hide has to match.
    fn hide(&mut self) -> u64 {
        self.wanted = false;
        self.hidden_at = Some(Instant::now());
        self.turn += 1;
        self.turn
    }

    /// Returns whether a press that is reported now is what hid the window.
    fn hidden_by_press(&self) -> bool {
        self.hidden_at
            .is_some_and(|hidden| hidden.elapsed() < PRESS_DELAY)
    }

    fn expired(&self, turn: u64) -> bool {
        !self.wanted && self.turn == turn
    }
}

fn with_slot<T>(app: &AppHandle, label: &str, change: impl FnOnce(&mut Slot) -> T) -> T {
    let windows = app.state::<Windows>();
    let mut slots = windows
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    change(slots.entry(label.to_owned()).or_default())
}

/// Puts a window on screen: at once when it exists, and after its page has loaded when it has to
/// be built, so that no blank frame flashes. Call it on the main thread.
pub fn show(app: &AppHandle, label: &'static str) -> tauri::Result<()> {
    let existing = app.get_webview_window(label);
    let ready = with_slot(app, label, |slot| {
        slot.loaded &= existing.is_some();
        slot.show()
    });
    match existing {
        Some(window) if ready => present(&window),
        Some(_) => Ok(()),
        None => build(app, label),
    }
}

/// Brings the settings back in front after the browser was needed, unless they were closed.
pub fn return_to_settings(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if is_visible(&handle, SETTINGS) {
            let _ = show(&handle, SETTINGS);
        }
    });
}

pub fn is_visible(app: &AppHandle, label: &str) -> bool {
    app.get_webview_window(label)
        .is_some_and(|window| window.is_visible().unwrap_or(false))
}

/// Whether a press of the menu bar icon, reported just now, should close the window.
pub fn open_when_pressed(app: &AppHandle, label: &str) -> bool {
    is_visible(app, label) || with_slot(app, label, |slot| slot.hidden_by_press())
}

fn build(app: &AppHandle, label: &'static str) -> tauri::Result<()> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == label)
        .ok_or(tauri::Error::WindowNotFound)?;
    WebviewWindowBuilder::from_config(app, config)?
        .on_page_load(move |window, payload| {
            if payload.event() == PageLoadEvent::Finished
                && with_slot(window.app_handle(), label, Slot::load)
            {
                let _ = present(&window);
            }
        })
        .build()?;
    Ok(())
}

fn present(window: &WebviewWindow) -> tauri::Result<()> {
    if window.label() == POPOVER {
        // Without a tray click there is no icon position yet; the window then stays centered.
        let _ = window.move_window_constrained(Position::TrayCenter);
    }
    window.show()?;
    window.set_focus()
}

/// Hides a window and destroys it unless it is shown again within [`HIDDEN_LIFETIME`].
pub fn hide(app: &AppHandle, label: &str) -> tauri::Result<()> {
    let Some(window) = app.get_webview_window(label) else {
        return Ok(());
    };
    window.hide()?;
    let turn = with_slot(app, label, Slot::hide);
    expire(app.clone(), label.to_owned(), turn);
    Ok(())
}

/// Destroys a window that is still hidden after [`HIDDEN_LIFETIME`], or looks again after another
/// one while it is held open.
fn expire(app: AppHandle, label: String, turn: u64) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(HIDDEN_LIFETIME).await;
        let handle = app.clone();
        // Shows and hides happen on the main thread, so deciding there cannot race them.
        let _ = app.run_on_main_thread(move || {
            if !with_slot(&handle, &label, |slot| slot.expired(turn)) {
                return;
            }
            if is_held_open(&handle, &label) {
                expire(handle, label, turn);
            } else if let Some(window) = handle.get_webview_window(&label) {
                let _ = window.destroy();
            }
        });
    });
}

/// The popover may have a folder picker attached or a confirmation waiting, which must outlive a
/// focus loss and the window's own expiry.
fn is_held_open(app: &AppHandle, label: &str) -> bool {
    label == POPOVER && app.state::<AppState>().should_keep_window_open()
}

pub fn handle_event(window: &tauri::Window, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            let _ = hide(window.app_handle(), window.label());
        }
        WindowEvent::Focused(false)
            if window.label() == POPOVER && !is_held_open(window.app_handle(), POPOVER) =>
        {
            let _ = hide(window.app_handle(), window.label());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{PRESS_DELAY, Slot};

    #[test]
    fn a_window_hidden_while_loading_does_not_appear_when_it_loads() {
        let mut slot = Slot::default();
        assert!(!slot.show(), "an unloaded page must not be put on screen");
        slot.hide();

        assert!(!slot.load());
        assert!(slot.show(), "a loaded page shows at once");
    }

    #[test]
    fn a_page_that_never_loads_still_shows_when_asked_for_again() {
        let mut slot = Slot::default();
        assert!(!slot.show());
        assert!(slot.show());

        slot.hide();
        assert!(!slot.show(), "a hide starts the wait over");
    }

    #[test]
    fn only_the_latest_hide_can_expire_a_window() {
        let mut slot = Slot::default();
        slot.show();
        assert!(slot.load());

        let first = slot.hide();
        assert!(slot.expired(first));
        slot.show();
        assert!(!slot.expired(first), "showing again keeps the window");
        let second = slot.hide();
        assert!(!slot.expired(first), "the minute restarts at each hide");
        assert!(slot.expired(second));
    }

    #[test]
    fn only_a_press_right_after_the_hide_counts_as_closing_the_window() {
        let mut slot = Slot::default();
        slot.show();
        assert!(!slot.hidden_by_press());

        slot.hide();
        assert!(slot.hidden_by_press());
        std::thread::sleep(PRESS_DELAY);
        assert!(!slot.hidden_by_press(), "a later press opens it again");

        slot.show();
        slot.hide();
        slot.show();
        assert!(!slot.hidden_by_press());
    }
}
