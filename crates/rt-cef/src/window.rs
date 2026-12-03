//! The top-level window: the page area and status bar stacked vertically,
//! a tab bar on any side (`tabs.position`), and a completion overlay that
//! floats above the status bar.

use std::cell::Cell;

use cef::*;
use rt_core::tabs::Position;

use crate::client::{Role, RtClient};
use crate::shell;
use crate::storage;
use crate::tabs;
use crate::ui;

pub const STATUSBAR_HEIGHT: i32 = 20;
pub const TABBAR_HEIGHT: i32 = 20;
const CHROME_BACKGROUND: u32 = 0xFF00_0000;

thread_local! {
    /// Open DevTools windows, by the browser id of the tab they inspect.
    static DEVTOOLS_WINDOWS: std::cell::RefCell<std::collections::HashMap<i32, Window>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    /// The tab bar's preferred size. CEF asks for it during layout, which
    /// can happen while the shell is borrowed, so it lives outside the shell.
    static TABBAR_SIZE: Cell<(i32, i32)> = const { Cell::new((1, TABBAR_HEIGHT)) };
    /// The heights the bars' pages asked for (fonts, padding, ui.css).
    static BAR_HEIGHTS: Cell<(i32, i32)> = const { Cell::new((TABBAR_HEIGHT, STATUSBAR_HEIGHT)) };
}

/// The DevTools window inspecting browser `id`, if one is open.
pub fn devtools_window(id: i32) -> Option<Window> {
    DEVTOOLS_WINDOWS.with(|d| d.borrow().get(&id).cloned())
}

/// Where the bars go: `tabs.position`, `tabs.width` and `statusbar.position`.
#[derive(Clone, Default, PartialEq)]
pub struct BarPlacement {
    pub tabs: String,
    pub tabs_width: i64,
    pub statusbar: String,
}

/// Where the tab bar goes relative to the page area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabBarSlot {
    Top,
    Bottom,
    Left,
    Right,
}

impl BarPlacement {
    pub fn from_settings(settings: &rt_core::settings::Settings) -> Self {
        Self {
            tabs: settings.str("tabs.position").to_string(),
            tabs_width: settings.int("tabs.width"),
            statusbar: settings.str("statusbar.position").to_string(),
        }
    }

    /// Unknown values fall back to the top, like the default.
    pub fn tab_bar_slot(&self) -> TabBarSlot {
        match self.tabs.as_str() {
            "left" => TabBarSlot::Left,
            "right" => TabBarSlot::Right,
            "bottom" => TabBarSlot::Bottom,
            _ => TabBarSlot::Top,
        }
    }

    /// The tab bar's preferred size, where 1 means "stretch": a column
    /// `tabs.width` wide beside the page, or a row `TABBAR_HEIGHT` high.
    pub fn tab_bar_size(&self) -> (i32, i32) {
        match self.tab_bar_slot() {
            TabBarSlot::Left | TabBarSlot::Right => {
                (i32::try_from(self.tabs_width).unwrap_or(i32::MAX).max(1), 1)
            }
            TabBarSlot::Top | TabBarSlot::Bottom => (1, TABBAR_HEIGHT),
        }
    }

    pub fn statusbar_on_top(&self) -> bool {
        self.statusbar == "top"
    }
}

/// A bar's page asked for `height` pixels: lay every window out again.
pub fn set_bar_height(bar: rt_core::ui_message::Bar, height: i32) {
    let changed = BAR_HEIGHTS.with(|h| {
        let (tabbar, statusbar) = h.get();
        let next = match bar {
            rt_core::ui_message::Bar::Tabbar => (height, statusbar),
            rt_core::ui_message::Bar::Statusbar => (tabbar, height),
        };
        h.replace(next) != next
    });
    if !changed {
        return;
    }
    let windows: Vec<Window> =
        shell::with(|s| s.windows.iter().filter_map(|w| w.window.clone()).collect())
            .unwrap_or_default();
    for window in windows {
        View::from(&window).invalidate_layout();
    }
    shell::position_overlay();
}

/// Put the bars where `placement` says. Top and bottom bars go in the
/// window's column, around the row that holds the page area; a left or
/// right tab bar goes in that row. A top status bar sits above a top tab bar.
pub fn arrange_bars(
    window: &Window,
    row: &Panel,
    tabbar: &BrowserView,
    statusbar: &BrowserView,
    placement: &BarPlacement,
) {
    TABBAR_SIZE.with(|size| size.set(placement.tab_bar_size()));
    let mut tabbar = View::from(tabbar);
    let mut statusbar = View::from(statusbar);
    for view in [&mut tabbar, &mut statusbar] {
        if let Some(parent) = view.parent_view().and_then(|p| p.as_panel()) {
            parent.remove_child_view(Some(view));
        }
    }
    // The window's only child is now the row.
    match placement.tab_bar_slot() {
        TabBarSlot::Left => row.add_child_view_at(Some(&mut tabbar), 0),
        TabBarSlot::Right => row.add_child_view(Some(&mut tabbar)),
        TabBarSlot::Bottom => window.add_child_view(Some(&mut tabbar)),
        TabBarSlot::Top => window.add_child_view_at(Some(&mut tabbar), 0),
    }
    if placement.statusbar_on_top() {
        window.add_child_view_at(Some(&mut statusbar), 0);
    } else {
        window.add_child_view(Some(&mut statusbar));
    }
    window.layout();
}

/// Open a window with one tab per URL, or `url.start_pages` if none.
/// `commands` (from the command line) run once the tabs are open. The first
/// window may restore the saved session instead.
pub fn create(urls: Vec<String>, commands: Vec<String>, private: bool) {
    open(urls, commands, private, None, None, false);
}

/// A window for one window of a saved session.
pub fn create_from_session(window: rt_storage::WindowState) {
    let call = window.call_tab().map(|i| window.tabs[i].url.clone());
    open(
        call.iter().cloned().collect(),
        Vec::new(),
        false,
        Some(window),
        None,
        call.is_some(),
    );
}

/// A window for a page's popup, under `tabs.tabs_are_windows`.
pub fn create_for_popup(popup: BrowserView, private: bool) {
    open(Vec::new(), Vec::new(), private, None, Some(popup), false);
}

/// A call window for `url` (`:open --call`). Its window and first tab are
/// Chrome style, so screen sharing gets Chrome's picker (a tab, a window or
/// a screen). CEF allows one Chrome-style tab per window, so the rest of its
/// tabs, and everything else, stay Alloy.
pub fn create_call(url: String) {
    open(vec![url], Vec::new(), false, None, None, true);
}

/// `tabs.tabs_are_windows`: whether a new tab should get its own window.
pub fn tabs_are_windows() -> bool {
    shell::with(|s| s.engine.settings().bool("tabs.tabs_are_windows") && !s.tabs.is_empty())
        .unwrap_or(false)
}

fn open(
    urls: Vec<String>,
    commands: Vec<String>,
    private: bool,
    session: Option<rt_storage::WindowState>,
    popup: Option<BrowserView>,
    call: bool,
) {
    let Some((id, first, active)) = shell::with(|s| {
        let active = s.windows.get(s.active).and_then(|w| w.geometry());
        let id = s.new_window(private);
        let index = s.window_index(id)?;
        s.windows[index].call = call;
        Some((id, s.windows.len() == 1, active))
    })
    .flatten() else {
        return;
    };
    // A saved window goes back where it was, and so does the first window at
    // startup. Other new windows take the active window's size.
    let placement = match session.as_ref().and_then(|w| w.geometry) {
        Some(saved) => Some(Placement {
            geometry: saved,
            positioned: true,
        }),
        None if first => storage::last_window_geometry().map(|geometry| Placement {
            geometry,
            positioned: true,
        }),
        None => active.map(|geometry| Placement {
            geometry,
            positioned: false,
        }),
    };
    // A window that opens maximized never reports the bounds it unmaximizes to.
    if let Some(Placement { geometry: g, .. }) =
        placement.filter(|p| p.geometry.maximized && p.positioned)
    {
        shell::with(|s| {
            if let Some(index) = s.window_index(id) {
                s.windows[index].note_bounds(&shell::geometry_bounds(&g));
            }
        });
    }
    let mut delegate = RtWindowDelegate::new(id, urls, commands, session, popup, call, placement);
    window_create_top_level(Some(&mut delegate));
}

/// Where a new window opens: the geometry's size, and with `positioned` its place too.
#[derive(Clone, Copy)]
struct Placement {
    geometry: rt_storage::Geometry,
    positioned: bool,
}

/// The work areas of the screens, in DIPs.
fn screens() -> Vec<rt_storage::Geometry> {
    let mut displays = vec![None; display_get_count()];
    display_get_alls(Some(&mut displays));
    displays
        .into_iter()
        .flatten()
        .map(|d| shell::bounds_geometry(&d.work_area()))
        .collect()
}

/// Move and size `window` as `geometry` says, for `:session-load`.
pub fn apply_geometry(window: &Window, geometry: &rt_storage::Geometry) {
    if geometry.is_on(&screens()) {
        window.set_bounds(Some(&shell::geometry_bounds(geometry)));
    } else {
        window.set_size(Some(&Size {
            width: geometry.width,
            height: geometry.height,
        }));
    }
    if geometry.maximized {
        window.maximize();
    }
}

/// Whether `browser` uses the private windows' in-memory profile. Safe on any thread.
pub fn is_private(browser: &Browser) -> bool {
    browser
        .host()
        .and_then(|h| h.request_context())
        .is_some_and(|c| c.is_global() == 0)
}

/// The request context for new tabs in the active window: the shared
/// in-memory one for private windows, the profile's otherwise.
pub fn request_context() -> Option<RequestContext> {
    let (context, created) = shell::with(|s| {
        if !s.private {
            return (None, false);
        }
        let created = s.private_context.is_none();
        if created {
            // An empty cache path keeps everything in memory.
            s.private_context =
                request_context_create_context(Some(&RequestContextSettings::default()), None);
        }
        (s.private_context.clone(), created)
    })
    .unwrap_or((None, false));
    // Outside the shell borrow: setting preferences can call back into us.
    if created && let Some(context) = &context {
        crate::scheme::install_in(context);
        if let Some(settings) = shell::with(|s| s.engine.settings().clone()) {
            crate::content::apply_prefs(context, &settings);
        }
    }
    context
}

/// After a crash: reopen its tabs, or (with URLs on the command line, or when
/// reopening them crashed the browser again) say where they're kept. Returns
/// whether they were reopened.
fn recover_crashed_tabs(urls_given: bool) -> bool {
    use rt_core::engine::Level;
    use rt_storage::recovery::{Recovery, recovery};

    let crashed = storage::take_crashed();
    let was_recovering = storage::was_recovering();
    match (
        recovery(crashed.is_some(), urls_given, was_recovering),
        crashed,
    ) {
        (Recovery::Restore, Some((name, session))) => {
            tabs::restore(&session);
            storage::start_recovery_probation();
            shell::show_message_after_load(
                Level::Info,
                format!("Restored the tabs open before the crash (kept as :session-load {name})"),
            );
            true
        }
        (Recovery::Offer, Some((name, _))) => {
            shell::show_message_after_load(
                Level::Info,
                format!("The tabs open before the crash are in :recover (or :session-load {name})"),
            );
            false
        }
        (Recovery::OfferAfterLoop, Some((name, _))) => {
            storage::set_recovering(false);
            shell::show_message_after_load(
                Level::Error,
                format!(
                    "riptide crashed again soon after reopening the last crash's tabs, \
                     so they weren't reopened: pick some in :recover ({name})"
                ),
            );
            false
        }
        _ => {
            // A clean exit during probation leaves nothing to suspect.
            if was_recovering {
                storage::set_recovering(false);
            }
            false
        }
    }
}

pub fn create_browser_view(role: Role, url: &str) -> Option<BrowserView> {
    create_view(role, url, false)
}

/// A call window's tab: Chrome style. It only exists once it's in a window.
pub fn create_call_tab_view(url: &str) -> Option<BrowserView> {
    create_view(Role::Tab, url, true)
}

fn create_view(role: Role, url: &str, chrome: bool) -> Option<BrowserView> {
    let mut client = RtClient::new(role);
    let settings = BrowserSettings {
        // colors.webpage.bg: what a new tab shows before its page paints.
        background_color: if matches!(role, Role::Tab | Role::Popup) {
            shell::with(|s| rt_core::theme::argb(s.engine.settings().str("colors.webpage.bg")))
                .flatten()
                .unwrap_or(0xFFFF_FFFF)
        } else {
            CHROME_BACKGROUND
        },
        ..Default::default()
    };
    let mut delegate = RtBrowserViewDelegate::new(role, chrome);
    let mut extra_info = (role == Role::Tab)
        .then(crate::greasemonkey::extra_info)
        .flatten();
    // A plugin page in a panel shares its window's profile, private or not.
    let mut context = matches!(role, Role::Tab | Role::PanelPage | Role::Popup)
        .then(request_context)
        .flatten();
    browser_view_create(
        Some(&mut client),
        Some(&CefString::from(url)),
        Some(&settings),
        extra_info.as_mut(),
        context.as_mut(),
        Some(&mut delegate),
    )
}

wrap_window_delegate! {
    struct RtWindowDelegate {
        id: u32,
        urls: Vec<String>,
        commands: Vec<String>,
        session: Option<rt_storage::WindowState>,
        // A popup to show as this window's tab (`tabs.tabs_are_windows`).
        popup: Option<BrowserView>,
        call: bool,
        placement: Option<Placement>,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            match self.placement {
                Some(Placement { geometry: g, .. }) => Size { width: g.width, height: g.height },
                None => Size { width: 1280, height: 800 },
            }
        }

        /// Without it, views use the preferred size as the minimum, and the
        /// window says it can't be smaller than 1280×800.
        fn minimum_size(&self, _view: Option<&mut View>) -> Size {
            Size { width: 320, height: 240 }
        }
    }

    impl PanelDelegate {}

    impl WindowDelegate {
        /// An empty rect lets CEF place a window of the preferred size. A saved
        /// place on a screen that's gone is dropped.
        fn initial_bounds(&self, _window: Option<&mut Window>) -> Rect {
            match self.placement {
                Some(Placement { geometry: g, positioned: true }) if g.is_on(&screens()) => shell::geometry_bounds(&g),
                _ => Rect::default(),
            }
        }

        fn initial_show_state(&self, _window: Option<&mut Window>) -> ShowState {
            if self.placement.is_some_and(|p| p.geometry.maximized) {
                ShowState::MAXIMIZED
            } else {
                ShowState::NORMAL
            }
        }

        /// Kept for when it's maximized, so a session saves the size it goes back to.
        fn on_window_bounds_changed(&self, window: Option<&mut Window>, new_bounds: Option<&Rect>) {
            let (Some(window), Some(bounds)) = (window, new_bounds) else { return };
            crate::panes::arrange(self.id);
            if window.is_maximized() != 0 || window.is_minimized() != 0 || window.is_fullscreen() != 0 {
                return;
            }
            let id = self.id;
            shell::with(|s| {
                if let Some(index) = s.window_index(id) {
                    s.windows[index].note_bounds(bounds);
                }
            });
        }

        /// `window.hide_decoration`: no title bar or borders from the window manager.
        fn is_frameless(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            shell::with(|s| s.engine.settings().bool("window.hide_decoration"))
                .unwrap_or(false)
                .into()
        }

        fn on_window_created(&self, window: Option<&mut Window>) {
            let Some(window) = window else { return };
            set_icons(window);
            let (Some(tabbar), Some(row), Some(content), Some(statusbar), Some(completion)) = (
                create_browser_view(Role::Tabbar, ui::TABBAR_URL),
                panel_create(None),
                panel_create(None),
                create_browser_view(Role::Statusbar, ui::STATUSBAR_URL),
                create_browser_view(Role::Completion, ui::COMPLETION_URL),
            ) else {
                tracing::error!("failed to create window views");
                return;
            };

            // The bars are Alloy style even in a call window, so they exist already.
            View::from(&tabbar).set_focusable(0);
            View::from(&statusbar).set_focusable(0);
            View::from(&completion).set_focusable(0);

            let layout = window.set_to_box_layout(Some(&BoxLayoutSettings {
                horizontal: 0,
                cross_axis_alignment: AxisAlignment::STRETCH,
                ..Default::default()
            }));

            // The row holds the page area, and the tab bar when it's on the left or right.
            let row_layout = row.set_to_box_layout(Some(&BoxLayoutSettings {
                horizontal: 1,
                cross_axis_alignment: AxisAlignment::STRETCH,
                ..Default::default()
            }));
            let mut row_view = View::from(&row);
            window.add_child_view(Some(&mut row_view));
            if let Some(layout) = layout {
                layout.set_flex_for_view(Some(&mut row_view), 1);
            }

            // The page area holds a pane's panel, or the panels of its splits (`panes::arrange`).
            let mut content_view = View::from(&content);
            row.add_child_view(Some(&mut content_view));
            if let Some(layout) = row_layout {
                layout.set_flex_for_view(Some(&mut content_view), 1);
            }

            let id = self.id;
            let first = shell::with(|s| {
                let Some(index) = s.window_index(id) else { return false };
                s.active = index;
                s.window = Some(window.clone());
                s.content = Some(content.clone());
                s.tabbar = Some(tabbar.clone());
                s.row = Some(row.clone());
                s.statusbar = Some(statusbar.clone());
                s.completion = Some(completion.clone());
                s.windows.len() == 1
            })
            .unwrap_or(false);
            crate::panes::arrange(id);

            // The first view added decides the window's profile, and CEF then
            // refuses a Chrome-style tab, so a call window's tab goes first.
            if self.call {
                match (&self.popup, self.urls.first()) {
                    (Some(popup), _) => {
                        tabs::add_call_view(popup.clone());
                    }
                    (None, Some(url)) => tabs::open_call(url),
                    (None, None) => {}
                }
            }

            let mut completion_view = View::from(&completion);
            let overlay = window.add_overlay_view(Some(&mut completion_view), DockingMode::CUSTOM, 0);
            if let Some(overlay) = &overlay {
                overlay.set_visible(0);
            }
            shell::with(|s| {
                if let Some(index) = s.window_index(id) {
                    s.windows[index].overlay = overlay;
                }
            });

            let placement = shell::with(|s| {
                let placement = BarPlacement::from_settings(s.engine.settings());
                s.bar_placement = placement.clone();
                placement
            });
            if let Some(placement) = placement {
                arrange_bars(window, &row, &tabbar, &statusbar, &placement);
            }
            window.show();
            if self.call {
                // Its call tab is already open.
                if let Some(session) = &self.session {
                    tabs::restore_call_window(session);
                }
            } else if let Some(popup) = &self.popup {
                tabs::add_view(popup.clone(), Position::Last, true);
            } else if let Some(session) = &self.session {
                tabs::restore_window(session);
            } else {
                let recovered = first && recover_crashed_tabs(!self.urls.is_empty());
                let restore = first
                    && !recovered
                    && self.urls.is_empty()
                    && shell::with(|s| s.engine.settings().bool("auto_save.session")).unwrap_or(false);
                let restored = recovered || restore
                    && match storage::load_session(&storage::default_session()) {
                        Ok(session) => {
                            tabs::restore(&session);
                            true
                        }
                        Err(e) => {
                            tracing::info!("no session to restore: {e}");
                            false
                        }
                    };
                if !restored {
                    open_start_tabs(&self.urls);
                }
                if first {
                    storage::start_autosave();
                    crate::crash::mention_last_report();
                    crate::extensions::after_startup();
                    crate::adblock::after_startup();
                    #[cfg(unix)]
                    crate::upgrade::after_startup();
                }
            }
            let private = shell::with(|s| s.private).unwrap_or(false).to_string();
            crate::lua::emit("window_opened", &[("private", &private)]);
            if first {
                crate::lua::emit("startup", &[]);
            }
            crate::remote::run_commands(&self.commands);
        }

        fn on_window_activation_changed(&self, _window: Option<&mut Window>, active: ::std::os::raw::c_int) {
            if active != 0 {
                shell::activate_window(self.id);
                crate::lua::emit("focus_gained", &[]);
            } else {
                crate::lua::emit("focus_lost", &[]);
            }
        }

        fn on_window_destroyed(&self, _window: Option<&mut Window>) {
            // Dropping the last view reference closes its browser synchronously,
            // which re-enters the shell, so drop them outside the borrow.
            let id = self.id;
            let state = shell::with(|s| {
                let index = s.window_index(id)?;
                let state = if s.windows.len() > 1 {
                    let state = s.windows.remove(index);
                    if s.active >= index && s.active > 0 {
                        s.active -= 1;
                    }
                    state
                } else {
                    // The shell always has a window; keep a closed placeholder.
                    let mut placeholder = shell::WindowState::new(id, false);
                    placeholder.window_closing = true;
                    std::mem::replace(&mut s.windows[index], placeholder)
                };
                Some(state)
            })
            .flatten();
            drop(state);
            if shell::with(|s| !s.windows.iter().any(|w| w.private && !w.window_closing)).unwrap_or(false) {
                crate::downloads::forget_private();
            }
            crate::lua::emit("window_closed", &[]);
            shell::refresh_ui();
        }

        fn can_close(&self, window: Option<&mut Window>) -> ::std::os::raw::c_int {
            // Let every page run its unload handlers; CEF closes the window
            // once all of them agree. CEF may ask again while pages unload,
            // so save the session only the first time, and only when the
            // last window closes (`:quit` saves all windows itself).
            let id = self.id;
            let window = window.map(|w| w.clone());
            // Closing the last window quits, so confirm_quit may ask first.
            let last = shell::with(|s| {
                let index = s.window_index(id)?;
                let open = s.windows.iter().filter(|w| !w.window_closing).count();
                Some(!s.quitting && !s.windows[index].window_closing && open == 1)
            })
            .flatten()
            .unwrap_or(false);
            let close = {
                let window = window.clone();
                move || {
                    if let Some(window) = window {
                        window.close();
                    }
                }
            };
            if last {
                if !shell::confirm_quit(close) {
                    return 0;
                }
                // `:quit` keeps the active window's itself.
                storage::save_window_geometry(Some(id));
            } else {
                // The last private window takes its downloads with it.
                let last_private = shell::with(|s| {
                    let index = s.window_index(id)?;
                    let open = s.windows.iter().filter(|w| w.private && !w.window_closing).count();
                    Some(!s.quitting && s.windows[index].private && !s.windows[index].window_closing && open == 1)
                })
                .flatten()
                .unwrap_or(false);
                if last_private && !crate::downloads::confirm_close_private(close) {
                    return 0;
                }
            }
            let save = shell::with(|s| {
                let index = s.window_index(id)?;
                let first = !s.windows[index].window_closing;
                s.windows[index].window_closing = true;
                let last = s.windows.iter().filter(|w| !w.window_closing).count() == 0;
                Some(first && last && !s.quitting && s.engine.settings().bool("auto_save.session"))
            })
            .flatten()
            .unwrap_or(false);
            if save && let Err(e) = storage::save_session(&storage::default_session()) {
                tracing::warn!("could not save session: {e}");
            }
            // Floats and panels hold browsers too; the window waits for every one.
            crate::float::close_window(id);
            crate::panel::close_window(id);
            let hosts: Vec<BrowserHost> = shell::with(|s| {
                let index = s.window_index(id)?;
                Some(s.windows[index].all_tabs().filter_map(|t| t.browser()?.host()).collect())
            })
            .flatten()
            .unwrap_or_default();
            let closable = hosts.iter().map(|h| h.try_close_browser()).filter(|&ok| ok == 0).count() == 0;
            closable.into()
        }

        fn window_runtime_style(&self) -> RuntimeStyle {
            if self.call {
                RuntimeStyle::CHROME
            } else {
                RuntimeStyle::ALLOY
            }
        }

        // The cef crate answers "no" for these unless they're implemented,
        // where CEF's own default is "yes". A window that can't be resized
        // asks for a fixed size, which tiling window managers float.
        fn can_resize(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            1
        }

        fn can_maximize(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            1
        }

        fn can_minimize(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            1
        }

        fn linux_window_properties(
            &self,
            _window: Option<&mut Window>,
            properties: Option<&mut LinuxWindowProperties>,
        ) -> ::std::os::raw::c_int {
            properties.is_some_and(set_window_class).into()
        }
    }
}

wrap_browser_view_delegate! {
    struct RtBrowserViewDelegate {
        role: Role,
        // A call window's tab.
        chrome: bool,
    }

    impl ViewDelegate {
        fn preferred_size(&self, view: Option<&mut View>) -> Size {
            match view {
                Some(view) if matches!(self.role, Role::Panel | Role::PanelPage) => {
                    crate::panel::size_for(view).unwrap_or(Size { width: 1, height: 1 })
                }
                _ => bar_size(self.role),
            }
        }

        fn minimum_size(&self, view: Option<&mut View>) -> Size {
            self.preferred_size(view)
        }

        fn on_layout_changed(&self, _view: Option<&mut View>, _new_bounds: Option<&Rect>) {
            if self.role == Role::Statusbar {
                shell::position_overlay();
            }
        }
    }

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            if self.chrome {
                RuntimeStyle::CHROME
            } else {
                RuntimeStyle::ALLOY
            }
        }

        fn delegate_for_popup_browser_view(
            &self,
            _browser_view: Option<&mut BrowserView>,
            _settings: Option<&BrowserSettings>,
            _client: Option<&mut Client>,
            is_devtools: ::std::os::raw::c_int,
        ) -> Option<BrowserViewDelegate> {
            if is_devtools != 0 {
                return Some(DevToolsViewDelegate::new());
            }
            // CEF requires a popup to have its opener's style.
            Some(RtBrowserViewDelegate::new(Role::Tab, self.chrome))
        }

        // Popups become tabs. Letting CEF create them (rather than opening the
        // URL ourselves) keeps `window.opener`, which login flows rely on.
        fn on_popup_browser_view_created(
            &self,
            browser_view: Option<&mut BrowserView>,
            popup_browser_view: Option<&mut BrowserView>,
            is_devtools: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let Some(popup) = popup_browser_view else { return 0 };
            if is_devtools != 0 {
                let inspected = browser_view.and_then(|v| v.browser()).map_or(0, |b| b.identifier());
                let mut delegate = DevToolsWindowDelegate::new(popup.clone(), inspected);
                if let Some(window) = window_create_top_level(Some(&mut delegate)) {
                    DEVTOOLS_WINDOWS.with(|d| d.borrow_mut().insert(inspected, window));
                }
                return 1;
            }
            // The popup becomes a tab in its opener's window.
            if let Some(opener) = browser_view.and_then(|v| v.browser()) {
                shell::activate_browser(opener.identifier());
            }
            let background = shell::with(|s| std::mem::take(&mut s.popup_in_background)).unwrap_or(false);
            // A call tab's popup is Chrome style too, and a window holds only
            // one Chrome-style tab, so it gets a call window of its own.
            if self.chrome {
                open(Vec::new(), Vec::new(), false, None, Some(popup.clone()), true);
                return 1;
            }
            if tabs_are_windows() {
                let private = shell::with(|s| s.private).unwrap_or(false);
                create_for_popup(popup.clone(), private);
                return 1;
            }
            let position = shell::with(|s| s.new_tab_position(true)).unwrap_or(Position::Next);
            tabs::add_view(popup.clone(), position, !background);
            1
        }
    }
}

// CEF only supports Chrome-style DevTools; an Alloy-style one aborts.
wrap_window_delegate! {
    struct DevToolsWindowDelegate {
        view: BrowserView,
        // The tab being inspected, for `:devtools-focus`.
        inspected: i32,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            Size { width: 1100, height: 750 }
        }
    }

    impl PanelDelegate {}

    impl WindowDelegate {
        fn on_window_created(&self, window: Option<&mut Window>) {
            let Some(window) = window else { return };
            window.set_to_fill_layout();
            window.add_child_view(Some(&mut View::from(&self.view)));
            // Chrome-style windows ignore the preferred size.
            window.center_window(Some(&Size { width: 1100, height: 750 }));
            window.set_title(Some(&CefString::from("DevTools - Riptide")));
            set_icons(window);
            window.show();
        }

        fn can_close(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            let closing = self
                .view
                .browser()
                .and_then(|b| b.host())
                .is_none_or(|h| h.try_close_browser() != 0);
            if closing {
                DEVTOOLS_WINDOWS.with(|d| d.borrow_mut().remove(&self.inspected));
            }
            closing.into()
        }

        fn window_runtime_style(&self) -> RuntimeStyle {
            RuntimeStyle::CHROME
        }

        // The cef crate answers "no" for these unless they're implemented,
        // where CEF's own default is "yes". A window that can't be resized
        // asks for a fixed size, which tiling window managers float.
        fn can_resize(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            1
        }

        fn can_maximize(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            1
        }

        fn can_minimize(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            1
        }

        fn linux_window_properties(
            &self,
            _window: Option<&mut Window>,
            properties: Option<&mut LinuxWindowProperties>,
        ) -> ::std::os::raw::c_int {
            properties.is_some_and(set_window_class).into()
        }
    }
}

wrap_browser_view_delegate! {
    struct DevToolsViewDelegate {}

    impl ViewDelegate {}

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            RuntimeStyle::CHROME
        }
    }
}

/// One tab per command-line URL, or `url.start_pages` if there were none.
fn open_start_tabs(urls: &[String]) {
    let urls = shell::with(|s| {
        if urls.is_empty() {
            s.engine.settings().list("url.start_pages").to_vec()
        } else {
            urls.iter().map(|u| s.fuzzy_url(u)).collect()
        }
    })
    .unwrap_or_default();
    let urls = if urls.is_empty() {
        vec!["about:blank".to_string()]
    } else {
        urls
    };
    for (i, url) in urls.iter().enumerate() {
        tabs::open(url, Position::Last, i == 0);
    }
}

/// Non-empty sizes: a zero dimension counts as "unset" and falls back to the
/// browser's large default, which squeezes the page out of the layout.
fn bar_size(role: Role) -> Size {
    let (tabbar_height, statusbar_height) = BAR_HEIGHTS.with(Cell::get);
    match role {
        Role::Statusbar => Size {
            width: 1,
            height: statusbar_height,
        },
        // A gap between panes, as wide as the split's box layout makes it across.
        Role::SplitHandle => Size {
            width: crate::panes::GAP,
            height: crate::panes::GAP,
        },
        Role::PaneTabbar => Size {
            width: 1,
            height: tabbar_height,
        },
        Role::Tabbar => {
            let (width, height) = TABBAR_SIZE.with(Cell::get);
            // A row (height above 1) takes the height its page asked for; a
            // side bar stretches.
            let height = if height > 1 { tabbar_height } else { height };
            Size { width, height }
        }
        _ => Size {
            width: 1,
            height: 1,
        },
    }
}

/// riptide's logo as the window icon (`_NET_WM_ICON`), which task bars,
/// window switchers and screen-share pickers show. CEF's default is Chromium's.
fn set_icons(window: &Window) {
    let icon = |sizes: [&[u8]; 2]| {
        let image = image_create()?;
        for (scale, png) in [1.0, 2.0].into_iter().zip(sizes) {
            image.add_png(scale, Some(png));
        }
        Some(image)
    };
    if let Some(mut small) = icon([
        include_bytes!("../icons/riptide-32.png"),
        include_bytes!("../icons/riptide-64.png"),
    ]) {
        window.set_window_icon(Some(&mut small));
    }
    if let Some(mut large) = icon([
        include_bytes!("../icons/riptide-128.png"),
        include_bytes!("../icons/riptide-256.png"),
    ]) {
        window.set_window_app_icon(Some(&mut large));
    }
}

/// `WM_CLASS` `riptide`, `Riptide` (and the Wayland app ID), so window
/// managers, docks and screen-share pickers can tell riptide's windows apart.
/// Without it CEF leaves the main window unnamed.
fn set_window_class(properties: &mut LinuxWindowProperties) -> bool {
    properties.wm_class_name = string_for_cef("riptide");
    properties.wm_class_class = string_for_cef("Riptide");
    properties.wayland_app_id = string_for_cef("riptide");
    true
}

/// A string to write into a struct CEF passed in. The `cef` crate turns
/// `CefString::from(&str)` into an empty string on the way back to C, so
/// this allocates CEF's own, which CEF frees with the struct.
fn string_for_cef(text: &str) -> CefString {
    // SAFETY: a zeroed cef_string_t is empty; the conversion fills it in.
    let mut raw: sys::cef_string_utf16_t = unsafe { std::mem::zeroed() };
    // SAFETY: `text` is valid UTF-8 for its length, and `raw` is a cef_string_t to fill.
    unsafe { sys::cef_string_utf8_to_utf16(text.as_ptr().cast(), text.len(), &mut raw) };
    CefString::from(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(tabs: &str, width: i64, statusbar: &str) -> BarPlacement {
        BarPlacement {
            tabs: tabs.into(),
            tabs_width: width,
            statusbar: statusbar.into(),
        }
    }

    #[test]
    fn tab_bar_slots() {
        assert_eq!(
            placement("top", 200, "bottom").tab_bar_slot(),
            TabBarSlot::Top
        );
        assert_eq!(
            placement("bottom", 200, "bottom").tab_bar_slot(),
            TabBarSlot::Bottom
        );
        assert_eq!(
            placement("left", 200, "bottom").tab_bar_slot(),
            TabBarSlot::Left
        );
        assert_eq!(
            placement("right", 200, "bottom").tab_bar_slot(),
            TabBarSlot::Right
        );
        assert_eq!(
            placement("sideways", 200, "bottom").tab_bar_slot(),
            TabBarSlot::Top
        );
    }

    #[test]
    fn a_side_tab_bar_is_tabs_width_wide_and_a_top_one_is_a_row() {
        assert_eq!(placement("left", 250, "bottom").tab_bar_size(), (250, 1));
        assert_eq!(placement("right", 0, "bottom").tab_bar_size(), (1, 1));
        assert_eq!(
            placement("right", i64::MAX, "bottom").tab_bar_size(),
            (i32::MAX, 1)
        );
        assert_eq!(
            placement("top", 250, "bottom").tab_bar_size(),
            (1, TABBAR_HEIGHT)
        );
        assert_eq!(
            placement("bottom", 250, "bottom").tab_bar_size(),
            (1, TABBAR_HEIGHT)
        );
    }

    #[test]
    fn defaults_put_tabs_on_top_and_the_status_bar_below() {
        let defaults = BarPlacement::from_settings(&rt_core::settings::Settings::default());
        assert_eq!(defaults.tab_bar_slot(), TabBarSlot::Top);
        assert!(!defaults.statusbar_on_top());
        assert!(placement("top", 200, "top").statusbar_on_top());
    }
}
