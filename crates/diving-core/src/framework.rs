//! Which UI toolkit drew a window, and what that means for an agent: some
//! toolkits expose every control to UI Automation, others only pixels.
//!
//! The module-name markers for Qt, SDL, wxWidgets and GTK, and the Electron,
//! Unity and Flutter conventions, follow REA's desktop application
//! projection (`src/domain/desktopApplicationProjection.ts` and
//! `src/domain/nativeConvention.ts`, MIT License, Copyright (c) 2026
//! morluto). Window class names come from the toolkits' own window classes.

use regex::Regex;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Framework {
    Win32,
    Uwp,
    WinUi,
    Wpf,
    WinForms,
    ChromiumBrowser,
    /// Electron or another Chromium-embedding app (CEF).
    Electron,
    WebView2,
    Firefox,
    Qt,
    Gtk,
    WxWidgets,
    Java,
    Tk,
    Flutter,
    Unity,
    Sdl,
    Glfw,
}

impl Framework {
    pub fn name(&self) -> &'static str {
        match self {
            Framework::Win32 => "Win32",
            Framework::Uwp => "UWP",
            Framework::WinUi => "WinUI 3",
            Framework::Wpf => "WPF",
            Framework::WinForms => "Windows Forms",
            Framework::ChromiumBrowser => "Chromium browser",
            Framework::Electron => "Electron/Chromium app",
            Framework::WebView2 => "WebView2",
            Framework::Firefox => "Firefox",
            Framework::Qt => "Qt",
            Framework::Gtk => "GTK",
            Framework::WxWidgets => "wxWidgets",
            Framework::Java => "Java (AWT/Swing)",
            Framework::Tk => "Tk",
            Framework::Flutter => "Flutter",
            Framework::Unity => "Unity",
            Framework::Sdl => "SDL",
            Framework::Glfw => "GLFW",
        }
    }

    /// Advice when the accessibility tree is likely incomplete; None for
    /// toolkits whose controls UI Automation sees well.
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Framework::ChromiumBrowser => Some(
                "Web content is read through the browser's accessibility tree; if elements are missing, use a screenshot and click by coordinates.",
            ),
            Framework::Electron | Framework::WebView2 => Some(
                "Chromium-based apps may expose few elements until accessibility is on; if the outline looks empty, use a screenshot and click by coordinates.",
            ),
            Framework::Java => Some(
                "Java apps expose controls only with the Java Access Bridge enabled; otherwise use screenshots and coordinates.",
            ),
            Framework::Gtk | Framework::Tk => Some(
                "This toolkit exposes little to UI Automation; use screenshots (and read with ocr) and click by coordinates.",
            ),
            Framework::Flutter => Some(
                "Flutter exposes its semantics tree only when accessibility is on; screenshots and coordinates are reliable.",
            ),
            Framework::Unity | Framework::Sdl | Framework::Glfw => Some(
                "This app draws its own pixels and has no accessibility tree; use screenshots and coordinates.",
            ),
            _ => None,
        }
    }
}

const BROWSERS: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "brave.exe",
    "vivaldi.exe",
    "opera.exe",
    "chromium.exe",
    "arc.exe",
];

/// From a top-level window's class and process name alone.
pub fn from_window(class_name: &str, process: &str) -> Option<Framework> {
    static QT: OnceLock<Regex> = OnceLock::new();
    let qt = QT.get_or_init(|| Regex::new(r"^Qt\d*(QWindow|Window)").expect("valid regex"));
    let process = process.to_ascii_lowercase();
    let f = match class_name {
        c if c.starts_with("Chrome_WidgetWin_") => {
            if BROWSERS.contains(&process.as_str()) {
                Framework::ChromiumBrowser
            } else {
                Framework::Electron
            }
        }
        "MozillaWindowClass" | "MozillaDialogClass" => Framework::Firefox,
        "ApplicationFrameWindow" | "Windows.UI.Core.CoreWindow" => Framework::Uwp,
        "WinUIDesktopWin32WindowClass" => Framework::WinUi,
        c if c.starts_with("HwndWrapper[") => Framework::Wpf,
        c if c.starts_with("WindowsForms10.") => Framework::WinForms,
        c if c.starts_with("SunAwt") => Framework::Java,
        c if qt.is_match(c) => Framework::Qt,
        "gdkWindowToplevel" | "gdkWindowTemp" => Framework::Gtk,
        c if c.starts_with("wxWindow") => Framework::WxWidgets,
        "TkTopLevel" | "TkChild" => Framework::Tk,
        "FLUTTER_RUNNER_WIN32_WINDOW" => Framework::Flutter,
        "UnityWndClass" => Framework::Unity,
        "SDL_app" => Framework::Sdl,
        "GLFW30" => Framework::Glfw,
        _ => return None,
    };
    Some(f)
}

/// From the file names of the modules loaded in the process (base names or
/// full paths). Embedded toolkits that a window class cannot show.
pub fn from_modules<S: AsRef<str>>(modules: &[S]) -> Vec<Framework> {
    static MARKERS: OnceLock<Vec<(Regex, Framework)>> = OnceLock::new();
    let markers = MARKERS.get_or_init(|| {
        [
            // REA: Qt core library or Windows platform plugin.
            (
                r"^(?:lib)?qt[56]?core[^\\/]*\.dll$|^q(?:windows|direct2d)[^\\/]*\.dll$",
                Framework::Qt,
            ),
            // REA: SDL 1/2/3.
            (r"^(?:lib)?sdl[23]?(?:-[0-9.]+)?\.dll$", Framework::Sdl),
            // REA: wxWidgets ports.
            (
                r"^(?:lib)?wx_?(?:msw|base)[^\\/]*\.dll$",
                Framework::WxWidgets,
            ),
            // REA: GTK 3 and 4.
            (r"^libgtk-[34][^\\/]*\.dll$", Framework::Gtk),
            // REA's Unity convention (player and IL2CPP library).
            (r"^(?:unityplayer|gameassembly)\.dll$", Framework::Unity),
            (r"^flutter_windows\.dll$", Framework::Flutter),
            (r"^libcef\.dll$", Framework::Electron),
            (r"^embeddedbrowserwebview\.dll$", Framework::WebView2),
            (
                r"^presentationframework(?:\.ni)?\.dll$|^wpfgfx_(?:cor3|v0400)\.dll$",
                Framework::Wpf,
            ),
            (
                r"^system\.windows\.forms(?:\.ni)?\.dll$",
                Framework::WinForms,
            ),
            (r"^microsoft\.ui\.xaml\.dll$", Framework::WinUi),
            (r"^jvm\.dll$|^awt\.dll$", Framework::Java),
            (r"^tk\d+t?\.dll$", Framework::Tk),
            (r"^xul\.dll$", Framework::Firefox),
        ]
        .into_iter()
        .map(|(re, f)| (Regex::new(&format!("(?i){re}")).expect("valid regex"), f))
        .collect()
    });
    let mut found = Vec::new();
    for m in modules {
        let name = m.as_ref().rsplit(['\\', '/']).next().unwrap_or("");
        for (re, f) in markers {
            if re.is_match(name) && !found.contains(f) {
                found.push(*f);
            }
        }
    }
    found
}

/// The best single answer: the window class when it is specific, refined
/// by modules (a Win32 frame hosting WebView2 or Qt).
pub fn detect<S: AsRef<str>>(class_name: &str, process: &str, modules: &[S]) -> Framework {
    let by_class = from_window(class_name, process);
    let by_modules = from_modules(modules);
    match by_class {
        Some(Framework::Electron) if by_modules.contains(&Framework::WebView2) => {
            Framework::WebView2
        }
        Some(f) => f,
        None => {
            // Prefer the embedded web or canvas toolkit: those decide how
            // much UI Automation sees.
            for f in [
                Framework::WebView2,
                Framework::Electron,
                Framework::Flutter,
                Framework::Unity,
                Framework::Java,
                Framework::Qt,
                Framework::Gtk,
                Framework::Sdl,
                Framework::WinUi,
                Framework::Wpf,
                Framework::WinForms,
                Framework::WxWidgets,
                Framework::Tk,
            ] {
                if by_modules.contains(&f) {
                    return f;
                }
            }
            Framework::Win32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_classes() {
        assert_eq!(
            from_window("Chrome_WidgetWin_1", "chrome.exe"),
            Some(Framework::ChromiumBrowser)
        );
        assert_eq!(
            from_window("Chrome_WidgetWin_1", "Code.exe"),
            Some(Framework::Electron)
        );
        assert_eq!(
            from_window("MozillaWindowClass", "firefox.exe"),
            Some(Framework::Firefox)
        );
        assert_eq!(
            from_window("HwndWrapper[App;;abc]", "App.exe"),
            Some(Framework::Wpf)
        );
        assert_eq!(
            from_window("WindowsForms10.Window.8.app.0.141b42a_r6_ad1", "x.exe"),
            Some(Framework::WinForms)
        );
        assert_eq!(
            from_window("Qt5152QWindowIcon", "x.exe"),
            Some(Framework::Qt)
        );
        assert_eq!(
            from_window("Qt661QWindowIcon", "x.exe"),
            Some(Framework::Qt)
        );
        assert_eq!(
            from_window("SunAwtFrame", "javaw.exe"),
            Some(Framework::Java)
        );
        assert_eq!(from_window("Notepad", "notepad.exe"), None);
    }

    #[test]
    fn module_markers_from_rea() {
        let m = ["C:\\App\\Qt6Core.dll", "kernel32.dll"];
        assert_eq!(from_modules(&m), vec![Framework::Qt]);
        assert_eq!(from_modules(&["qwindows.dll"]), vec![Framework::Qt]);
        assert_eq!(from_modules(&["SDL2.dll"]), vec![Framework::Sdl]);
        assert_eq!(
            from_modules(&["wxmsw32u_core_vc14x_x64.dll"]),
            vec![Framework::WxWidgets]
        );
        assert_eq!(from_modules(&["libgtk-3-0.dll"]), vec![Framework::Gtk]);
        assert_eq!(
            from_modules(&["UnityPlayer.dll", "GameAssembly.dll"]),
            vec![Framework::Unity]
        );
        assert!(from_modules(&["qtcorehelper.txt", "notsdl2.dll"]).is_empty());
    }

    #[test]
    fn detection_combines_both() {
        let none: [&str; 0] = [];
        assert_eq!(detect("Notepad", "notepad.exe", &none), Framework::Win32);
        assert_eq!(
            detect("MyAppFrame", "app.exe", &["EmbeddedBrowserWebView.dll"]),
            Framework::WebView2
        );
        assert_eq!(
            detect(
                "MyAppFrame",
                "app.exe",
                &["Qt5Core.dll", "PresentationFramework.dll"]
            ),
            Framework::Qt
        );
        assert!(Framework::Unity.hint().is_some());
        assert!(Framework::Wpf.hint().is_none());
    }
}
