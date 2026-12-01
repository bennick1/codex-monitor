//! Window visibility drives presentation work, never the online quota scheduler.
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

use crate::{token_stats::TokenStatisticsService, AppState, WidgetMode};

#[derive(Default)]
pub(crate) struct WindowActivity {
    visible: AtomicBool,
}

fn read_visibility(window: &WebviewWindow) -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::macos_widget::is_visible(window).unwrap_or(false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(false)
    }
}

fn statistics_needed(visible: bool, mode: &str, expanded: bool) -> bool {
    // Sidebar shows account statistics, not the local Token Statistics view.
    visible && (mode == "menubar" || (mode == "floating" && expanded))
}

pub(crate) fn sync_statistics(app: &AppHandle) {
    let Some(activity) = app.try_state::<WindowActivity>() else {
        return;
    };
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let mode = crate::preferences_lock(&state).display_mode.clone();
    let expanded = state
        .geometry
        .lock()
        .ok()
        .and_then(|geometry| *geometry)
        .is_some_and(|geometry| matches!(geometry.mode, WidgetMode::Expanded));
    if let Some(service) = app.try_state::<TokenStatisticsService>() {
        service.set_foreground(statistics_needed(
            activity.visible.load(Ordering::Acquire),
            &mode,
            expanded,
        ));
    }
}

pub(crate) fn publish(app: &AppHandle, visible: bool) {
    let Some(activity) = app.try_state::<WindowActivity>() else {
        return;
    };
    let previous = activity.visible.swap(visible, Ordering::AcqRel);
    sync_statistics(app);
    if previous != visible {
        let _ = app.emit_to("widget", "widget-visibility-changed", visible);
    }
}

/// Called at explicit show/hide/mode transitions and native window events.
/// No periodic timer or focus-based visibility assumption is needed.
pub(crate) fn sync(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        let _ = crate::macos_widget::sync_pointer_monitors(app);
    }
    #[cfg(not(target_os = "macos"))]
    if let Some(window) = app.get_webview_window("widget") {
        publish(app, read_visibility(&window));
    }
}

#[tauri::command]
pub(crate) fn get_widget_visible(app: AppHandle) -> bool {
    // This is a read only reply. Native transitions publish on the UI thread;
    // never publish a sampled value later from an IPC caller's thread.
    app.get_webview_window("widget")
        .is_some_and(|window| read_visibility(&window))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_visible_local_statistics_views_need_foreground_scanning() {
        for mode in ["floating", "menubar", "sidebar"] {
            assert!(!statistics_needed(false, mode, true));
        }
        assert!(!statistics_needed(true, "floating", false));
        assert!(statistics_needed(true, "floating", true));
        assert!(statistics_needed(true, "menubar", false));
        assert!(!statistics_needed(true, "sidebar", true));
    }
}
