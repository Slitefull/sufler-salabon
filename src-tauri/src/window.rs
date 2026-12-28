//! Opens the window. On macOS it is made of the system's Liquid Glass. On Windows
//! it is opaque, because a see-through window might show up in a capture there.

#[cfg(target_os = "macos")]
use tauri::ActivationPolicy;
use tauri::{App, Manager, Runtime, WebviewWindowBuilder};

pub fn open(app: &mut App) -> tauri::Result<()> {
    // macOS shows a window above another app's full-screen window, such as a call,
    // only if the window was made while its app had no Dock icon.
    #[cfg(target_os = "macos")]
    app.set_activation_policy(ActivationPolicy::Accessory);

    let window = WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?
        // On Windows, F5 would load the page again in the middle of a call.
        .browser_accelerator_keys(false);
    let window = system::prepare(window).build()?;
    #[cfg(windows)]
    system::paint_title_bar(&window)?;
    #[cfg(target_os = "macos")]
    {
        app.set_activation_policy(ActivationPolicy::Regular);
        window.set_focus()?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod system {
    use objc2::{MainThreadMarker, msg_send, rc::Retained, sel};
    use objc2_foundation::NSObjectProtocol;
    use objc2_web_kit::WKWebViewConfiguration;
    use tauri::{
        LogicalPosition, TitleBarStyle,
        window::{Effect, EffectsBuilder},
    };

    use super::*;

    pub fn prepare<R: Runtime, M: Manager<R>>(
        window: WebviewWindowBuilder<'_, R, M>,
    ) -> WebviewWindowBuilder<'_, R, M> {
        window
            .transparent(true)
            .title_bar_style(TitleBarStyle::Overlay)
            .hidden_title(true)
            .traffic_light_position(LogicalPosition::new(18.0, 30.0))
            .effects(
                EffectsBuilder::new()
                    .effect(Effect::LiquidGlassRegular)
                    .build(),
            )
            .with_webview_configuration(configuration())
    }

    /// Lets the page use `-apple-visual-effect`, which draws real glass behind an
    /// element. WebKit has no public setting for it. Without it the page paints
    /// its own background, see `@supports` in style.css.
    fn configuration() -> Retained<WKWebViewConfiguration> {
        let main = MainThreadMarker::new().expect("the window opens on the main thread");
        // SAFETY: the setter is called only if it exists, and it takes one BOOL.
        unsafe {
            let configuration = WKWebViewConfiguration::new(main);
            let preferences = configuration.preferences();
            if preferences.respondsToSelector(sel!(_setUseSystemAppearance:)) {
                let () = msg_send![&preferences, _setUseSystemAppearance: true];
            }
            configuration
        }
    }
}

#[cfg(windows)]
mod system {
    use tauri::{WebviewWindow, window::Color};
    use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DwmSetWindowAttribute};

    use super::*;

    /// The top edge of the page, see `body` in style.css.
    const TOP: Color = Color(0x18, 0x1c, 0x26, 0xff);

    /// Without the colour the window flashes white until the page is drawn.
    pub fn prepare<R: Runtime, M: Manager<R>>(
        window: WebviewWindowBuilder<'_, R, M>,
    ) -> WebviewWindowBuilder<'_, R, M> {
        window.background_color(TOP)
    }

    /// Makes the title bar and the page one surface. Windows 10 can't do it and
    /// keeps its dark title bar.
    pub fn paint_title_bar<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
        let Color(red, green, blue, _) = TOP;
        let color = u32::from_le_bytes([red, green, blue, 0]);
        // SAFETY: the handle is of an open window, and the attribute is a 4-byte colour.
        let _ = unsafe {
            DwmSetWindowAttribute(
                window.hwnd()?,
                DWMWA_CAPTION_COLOR,
                (&raw const color).cast(),
                size_of_val(&color) as u32,
            )
        };
        Ok(())
    }
}
