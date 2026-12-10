//! Popups a page opens without a click, under
//! `content.javascript.can_open_tabs_automatically = "ask"`: riptide refuses
//! them and asks, and a yes opens the popup's URL in a new tab.

use std::cell::RefCell;
use std::collections::HashSet;

use rt_core::engine::Level;
use rt_core::prompt::{PromptAnswer, PromptKind, Remember};
use rt_core::tabs::Position;

use crate::prompts;
use crate::shell;

const SETTING: &str = "content.javascript.can_open_tabs_automatically";

thread_local! {
    /// Tabs with a popup question open, so a page opening many asks once.
    static ASKING: RefCell<HashSet<i32>> = RefCell::new(HashSet::new());
}

/// Whether a popup from `opener` (a page URL) to `target` without a click
/// should be refused and asked about; asks if so.
pub fn intercept(browser: i32, opener: &str, target: &str) -> bool {
    let value = shell::with(|s| s.engine.settings().str_for(SETTING, opener).to_string())
        .unwrap_or_default();
    // Chromium only learns a site's new `false` (from `N`) at its next navigation.
    match value.as_str() {
        "ask" => {}
        "false" => return true,
        _ => return false,
    }
    if !ASKING.with(|a| a.borrow_mut().insert(browser)) {
        return true;
    }
    let site = rt_core::url::origin(opener).unwrap_or_else(|| opener.to_string());
    let asks = vec![rt_core::permissions::Ask {
        icon: "other",
        name: "Popups",
    }];
    let kind = PromptKind::YesNo {
        default: false,
        remember: Remember::Always,
    };
    let target = target.to_string();
    prompts::ask_permission(
        Some(browser),
        site.clone(),
        asks,
        format!("Open a popup to {target}?"),
        kind,
        move |answer| {
            ASKING.with(|a| a.borrow_mut().remove(&browser));
            let (open, saved) = match answer {
                PromptAnswer::Yes { remember } => (true, remember.then_some(true)),
                PromptAnswer::No { remember: true } => (false, Some(false)),
                _ => (false, None),
            };
            if let Some(allow) = saved {
                save_for_site(&site, allow);
            }
            if open {
                let position = shell::with(|s| s.new_tab_position(true)).unwrap_or(Position::Next);
                crate::tabs::open(&target, position, true);
            }
        },
    );
    true
}

/// `A`/`N` keep the answer as a per-site setting in `autoconfig.toml`.
fn save_for_site(site: &str, allow: bool) {
    let op = rt_core::config::ConfigOp::SetFor {
        pattern: site.trim_end_matches('/').to_string(),
        name: SETTING.to_string(),
        value: rt_core::settings::Value::Str(allow.to_string()),
    };
    match shell::with(|s| s.engine.apply_config(&op)) {
        Some(Ok(_)) => shell::apply(vec![rt_core::Effect::ConfigChanged(op)]),
        Some(Err(e)) => shell::show_message(Level::Error, e),
        None => {}
    }
}
