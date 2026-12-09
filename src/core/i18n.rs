use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::System::SystemServices::LANG_CHINESE;

use crate::core::app_state::AppState;
use crate::core::message::{Error, Message, MessageArgument, message, message_with};

mod generated {
    include!(concat!(env!("OUT_DIR"), "/texts.rs"));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    ZhCn,
    EnUs,
}

#[derive(Debug)]
pub struct State {
    pub language: Language,
}

impl Default for State {
    fn default() -> Self {
        Self {
            language: Language::EnUs,
        }
    }
}

pub fn lookup(language: Language, key: &str) -> &str {
    match generated::TEXTS.binary_search_by_key(&key, |entry| entry.key) {
        Ok(idx) => match language {
            Language::ZhCn => generated::TEXTS[idx].zh_cn,
            Language::EnUs => generated::TEXTS[idx].en_us,
        },
        Err(_) => key,
    }
}

pub fn has_key(key: &str) -> bool {
    generated::TEXTS
        .binary_search_by_key(&key, |entry| entry.key)
        .is_ok()
}

pub fn system_language() -> Language {
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    let primary = (lang_id & 0x03FF) as u32;
    if primary == LANG_CHINESE {
        Language::ZhCn
    } else {
        Language::EnUs
    }
}

pub fn locale(language: Language) -> &'static str {
    match language {
        Language::ZhCn => "zh-CN",
        Language::EnUs => "en-US",
    }
}

pub fn current(state: &AppState) -> Language {
    state.i18n.borrow().language
}

pub fn set_language(state: &AppState, language: Language) {
    state.i18n.borrow_mut().language = language;
}

pub fn text_message(language: Language, msg: &Message) -> String {
    let pattern = lookup(language, &msg.key);
    let bytes = pattern.as_bytes();
    let mut result = String::with_capacity(pattern.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'{'
            && let Some(rel_end) = bytes[i + 1..].iter().position(|&b| b == b'}')
        {
            let end = i + 1 + rel_end;
            let inner = &pattern[i + 1..end];
            if !inner.is_empty()
                && inner.bytes().all(|b| b.is_ascii_digit())
                && let Ok(index) = inner.parse::<usize>()
                && let Some(argument) = msg.args.get(index)
            {
                let piece = if argument.is_key {
                    lookup(language, &argument.value)
                } else {
                    argument.value.as_str()
                };
                result.push_str(piece);
                i = end + 1;
                continue;
            }
        }
        let ch = pattern[i..].chars().next().unwrap();
        result.push(ch);
        i += ch.len_utf8();
    }

    result
}

pub fn text_user_error(language: Language, err: &Error) -> String {
    text_message(language, &err.message)
}

pub fn text_error(language: Language, err: &Error) -> String {
    let mut result = text_message(language, &err.message);
    if !err.detail.is_empty() {
        result.push('\n');
        result.push_str(&err.detail);
    }
    for related in &err.related {
        let detail = text_error(language, related);
        if !detail.is_empty() {
            if !result.is_empty() {
                result.push('\n');
            }
            result.push_str(&detail);
        }
    }
    result
}

pub fn tr(state: &AppState, key: &str) -> String {
    text_message(current(state), &message(key))
}

pub fn tr_with(state: &AppState, key: &str, args: Vec<MessageArgument>) -> String {
    text_message(current(state), &message_with(key, args))
}

pub fn tr_user_error(state: &AppState, err: &Error) -> String {
    text_user_error(current(state), err)
}

pub fn tr_error(state: &AppState, err: &Error) -> String {
    text_error(current(state), err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::message::{arg, text_key};

    #[test]
    fn placeholder_substitution_works() {
        let msg = message_with("scan.overlay_progress", vec![arg(3), arg(28)]);
        assert_eq!(text_message(Language::ZhCn, &msg), "3 / 28 类");
        assert_eq!(text_message(Language::EnUs, &msg), "3/28 categories");
    }

    #[test]
    fn nested_text_key_argument_resolves() {
        let msg = message_with("error.page.not_found", vec![text_key("mode.sketches")]);
        assert_eq!(
            text_message(Language::ZhCn, &msg),
            "未识别到「设计图」页面，请在游戏中打开该页面后重试。"
        );
        assert_eq!(
            text_message(Language::EnUs, &msg),
            "\"Sketches\" screen not detected. Open it in the game and try again."
        );
    }

    #[test]
    fn all_referenced_literal_locale_keys_exist() {
        fn visit(dir: &std::path::Path) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    visit(&path);
                } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
                    let source = std::fs::read_to_string(&path).unwrap();
                    let prefixes = [
                        "error(\"",
                        "error_with(\"",
                        "message(\"",
                        "message_with(\"",
                        "text_key(\"",
                        "tr(state, \"",
                        "tr_with(state, \"",
                    ];
                    for prefix in prefixes {
                        let mut rest = source.as_str();
                        while let Some(pos) = rest.find(prefix) {
                            rest = &rest[pos + prefix.len()..];
                            if let Some(end) = rest.find('"') {
                                let candidate = &rest[..end];
                                if candidate.contains('.')
                                    && candidate.bytes().all(|b| {
                                        b.is_ascii_lowercase()
                                            || b.is_ascii_digit()
                                            || b == b'_'
                                            || b == b'.'
                                    })
                                {
                                    assert!(
                                        has_key(candidate),
                                        "{}: missing locale key {candidate}",
                                        path.display()
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        visit(&std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src"));
    }
}
