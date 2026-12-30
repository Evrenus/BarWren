//! Locks down the web view: it shows our own page and nothing else, and it never goes online.

use std::path::PathBuf;

use tauri::utils::config::Color;
use tauri::webview::{DownloadEvent, NewWindowResponse, PermissionResponse};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED, ICoreWebView2Controller,
    ICoreWebView2Settings3, ICoreWebView2Settings4, ICoreWebView2Settings8,
};
use webview2_com::ProcessFailedEventHandler;
use windows::core::Interface;

use super::panel;

const BROWSER_ARGUMENTS: &str = concat!(
    // The defaults of wry, without SmartScreen and other extras.
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection",
    // Else Edge signs in with the Windows account and loads its profile from Microsoft 365.
    ",msOneAuthWAM,msForceOneAuthWAM",
    // The page has only local content, so the browser has no reason to use the network.
    " --disable-background-networking",
    " --disable-component-update",
    " --disable-domain-reliability",
    " --disable-sync",
    " --no-pings",
    " --no-proxy-server",
    " --host-resolver-rules=\"MAP * ~NOTFOUND\"",
);

fn is_own_page(url: &Url) -> bool {
    let own = url.scheme() == "http" && url.host_str() == Some("tauri.localhost");
    let vite = tauri::is_dev()
        && url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port() == Some(1420);
    own || vite
}

/// The page stores nothing, so every start begins with an empty browser profile. An old profile
/// is also what makes Edge look for a signed-in user.
fn empty_data_directory(app: &AppHandle) -> tauri::Result<PathBuf> {
    let directory = app.path().app_local_data_dir()?.join("webview");
    // Fails while a browser process of the last run still ends. Then the old profile stays.
    let _ = std::fs::remove_dir_all(&directory);
    Ok(directory)
}

pub fn builder(app: &AppHandle) -> tauri::Result<WebviewWindowBuilder<'_, tauri::Wry, AppHandle>> {
    let builder = WebviewWindowBuilder::new(app, super::PANEL, WebviewUrl::default())
        .data_directory(empty_data_directory(app)?)
        .additional_browser_args(BROWSER_ARGUMENTS)
        // Nothing of the page is written to the disk.
        .incognito(true)
        .devtools(cfg!(debug_assertions))
        .general_autofill_enabled(false)
        .zoom_hotkeys_enabled(false)
        .browser_extensions_enabled(false)
        .background_color(Color(0, 0, 0, 0))
        .on_navigation(is_own_page)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, event| {
            debug_assert!(matches!(event, DownloadEvent::Requested { .. }));
            false
        })
        .on_permission_request(|_, _| PermissionResponse::Deny);
    Ok(builder)
}

/// Settings that Tauri does not offer. Hands the controller to the panel.
pub fn finish(app: &AppHandle, window: &WebviewWindow) -> tauri::Result<()> {
    let app = app.clone();
    window.with_webview(move |webview| {
        let controller = webview.controller();
        // Each of these only takes comfort away from the page, so an old runtime without one of
        // them is no reason to stop.
        let _ = restrict(&controller);
        let _ = watch(&app, &controller);
        panel::attach(&app, controller);
    })
}

fn restrict(controller: &ICoreWebView2Controller) -> windows::core::Result<()> {
    // SAFETY: plain COM calls on the thread that owns the controller.
    unsafe {
        let settings = controller.CoreWebView2()?.Settings()?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings
            .cast::<ICoreWebView2Settings3>()?
            .SetAreBrowserAcceleratorKeysEnabled(false)?;
        settings
            .cast::<ICoreWebView2Settings4>()?
            .SetIsPasswordAutosaveEnabled(false)?;
        settings
            .cast::<ICoreWebView2Settings8>()?
            .SetIsReputationCheckingRequired(false)
    }
}

/// Brings the page back after a crash of a browser process.
fn watch(app: &AppHandle, controller: &ICoreWebView2Controller) -> windows::core::Result<()> {
    let app = app.clone();
    let handler = ProcessFailedEventHandler::create(Box::new(move |webview, details| {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        if let Some(details) = details {
            // SAFETY: `kind` is a valid out pointer.
            unsafe { details.ProcessFailedKind(&mut kind) }?;
        }
        match kind {
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => panel::recreate(&app),
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
                if let Some(webview) = webview {
                    // SAFETY: called on the thread that owns the web view.
                    unsafe { webview.Reload() }?;
                }
            }
            _ => {}
        }
        Ok(())
    }));
    let mut token = Default::default();
    // SAFETY: `token` is a valid out pointer. The handler stays for the life of the web view.
    unsafe {
        controller
            .CoreWebView2()?
            .add_ProcessFailed(&handler, &mut token)
    }
}
