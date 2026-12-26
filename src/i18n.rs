//! Localize at the presentation boundary, keeping hardware values, IPC and JSON stable.
use std::borrow::Cow;
use std::sync::{
    LazyLock,
    atomic::{AtomicBool, Ordering},
};

mod messages;
pub(crate) use messages::translate;

fn language(locale: &str) -> Option<&'static str> {
    match locale.split(['-', '_', '.', '@']).next()? {
        lang if lang.eq_ignore_ascii_case("zh") => Some("zh"),
        lang if lang.eq_ignore_ascii_case("en") => Some("en"),
        _ => None,
    }
}

pub(crate) fn system_language() -> &'static str {
    std::env::var("OWLS_LANG")
        .ok()
        .as_deref()
        .and_then(language)
        .or_else(|| sys_locale::get_locale().as_deref().and_then(language))
        .unwrap_or("en")
}

// The native display confirmation helper runs outside the Slint event loop.
static CHINESE: LazyLock<AtomicBool> = LazyLock::new(|| AtomicBool::new(system_language() == "zh"));

#[cfg(feature = "desktop")]
pub(crate) fn select(language: &str) {
    CHINESE.store(language == "zh", Ordering::Relaxed);
}

pub(crate) fn is_zh() -> bool {
    CHINESE.load(Ordering::Relaxed)
}

pub(crate) fn text<'a>(english: &'a str, chinese: &'a str) -> &'a str {
    if is_zh() { chinese } else { english }
}

pub(crate) fn override_notice(change: &serde_json::Value) -> Option<String> {
    let minutes = change.get("override_minutes")?.as_u64()?;
    Some(if is_zh() {
        format!("应用后，自动化将暂停 {minutes} 分钟，可提前恢复。")
    } else {
        format!(
            "Applying these changes pauses automation for {minutes} minutes. You can resume it early."
        )
    })
}

pub(crate) fn message(source: &str) -> Cow<'_, str> {
    translate(source, is_zh())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_posix_and_windows_locales() {
        for name in ["zh", "zh_CN.UTF-8", "zh-Hans-CN", "ZH_cn", "zh@variant"] {
            assert_eq!(language(name), Some("zh"));
        }
        for name in ["en", "en_US.utf8", "en-GB"] {
            assert_eq!(language(name), Some("en"));
        }
        for name in ["C", "POSIX", "de_DE", "zheng", ""] {
            assert_eq!(language(name), None);
        }
    }
}
