//! The web pages' languages. Each request is answered in one language: the
//! one chosen in the page's language menu (the `lang` cookie), else the
//! first of the browser's languages (`Accept-Language`) that the pages
//! speak, else English. Messages live in `locales/<language>/*.ftl`
//! (Project Fluent), built into the binary; a message missing from a
//! language falls back to English.
//!
//! The language is held for the request (a task-local), so templates look
//! messages up with `crate::t("key")` and no page carries it. Work that
//! outlives the request (a live feed) takes it along with [`carry`].

use std::{borrow::Cow, collections::HashMap, future::Future};

use axum::{
    extract::Request,
    http::{HeaderMap, HeaderValue, header},
    middleware::Next,
    response::Response,
};
use fluent_templates::{LanguageIdentifier, Loader, fluent_bundle::FluentValue, static_loader};

static_loader! {
    static LOCALES = {
        locales: "./locales",
        fallback_language: "en",
        // Unicode isolation marks around values only in right-to-left
        // languages, where a value ("Kitchen iPad") runs the other way and
        // would otherwise reorder the words around it; elsewhere they'd
        // only be invisible extras in attributes and copied text.
        customise: |bundle| {
            let rtl = bundle
                .locales
                .first()
                .is_some_and(|language| RIGHT_TO_LEFT.contains(&language.language.as_str()));
            bundle.set_use_isolating(rtl)
        },
    };
}

/// The languages the pages speak: tag, and its name in itself.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("ar", "العربية"),
    ("es", "Español"),
    ("fr", "Français"),
    ("ja", "日本語"),
    ("ru", "Русский"),
    ("zh-CN", "简体中文"),
];

/// The languages (of [`LANGUAGES`]) written right to left.
pub const RIGHT_TO_LEFT: &[&str] = &["ar"];

/// The current page's writing direction, for `<html dir>`.
pub fn direction() -> &'static str {
    let language = current().split('-').next().unwrap_or_default();
    if RIGHT_TO_LEFT.contains(&language) {
        "rtl"
    } else {
        "ltr"
    }
}

/// The cookie the language menu sets; absent, the browser's language.
pub const COOKIE: &str = "lang";

tokio::task_local! {
    /// The request's language, and whether the language menu chose it.
    static LANGUAGE: (&'static str, bool);
}

/// The current request's language tag.
pub fn current() -> &'static str {
    LANGUAGE.try_with(|(tag, _)| *tag).unwrap_or("en")
}

/// Whether the language menu chose `tag` (false while it follows the
/// browser).
pub fn is_chosen(tag: &str) -> bool {
    LANGUAGE
        .try_with(|(current, chosen)| *chosen && *current == tag)
        .unwrap_or(false)
}

fn identifier(tag: &str) -> LanguageIdentifier {
    tag.parse().unwrap_or_default()
}

/// The message `key` in the current language.
pub fn t(key: &str) -> String {
    lookup(key, None)
}

/// The message `key` with one argument.
pub fn t1(key: &str, name: &str, value: impl Into<FluentValue<'static>>) -> String {
    let mut args = HashMap::new();
    args.insert(Cow::Owned(name.to_owned()), value.into());
    lookup(key, Some(&args))
}

/// The message `key` with two arguments.
pub fn t2(
    key: &str,
    first: &str,
    first_value: impl Into<FluentValue<'static>>,
    second: &str,
    second_value: impl Into<FluentValue<'static>>,
) -> String {
    let mut args = HashMap::new();
    args.insert(Cow::Owned(first.to_owned()), first_value.into());
    args.insert(Cow::Owned(second.to_owned()), second_value.into());
    lookup(key, Some(&args))
}

fn lookup(key: &str, args: Option<&HashMap<Cow<'static, str>, FluentValue<'static>>>) -> String {
    let language = identifier(current());
    let found = match args {
        Some(args) => LOCALES.try_lookup_with_args(&language, key, args),
        None => LOCALES.try_lookup(&language, key),
    };
    // A key with no message anywhere shows as itself, which the tests catch.
    found.unwrap_or_else(|| key.to_owned())
}

/// The page scripts' messages (those named `js-…`), as JSON for a
/// `<script type="application/json">`, without the `js-` prefix.
pub fn script_messages() -> String {
    // A script fills in its own values: each `{ $name }` stays as
    // `{$name}` for it (Fluent treats a missing value as an error).
    let mut placeholders = HashMap::new();
    for (_, source) in SOURCES {
        for part in source.split('$').skip(1) {
            let name: String = part
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if !name.is_empty() {
                let shown = FluentValue::from(format!("{{${name}}}"));
                placeholders.insert(Cow::Owned(name), shown);
            }
        }
    }
    let mut messages = serde_json::Map::new();
    for key in message_keys("en")
        .into_iter()
        .filter(|key| key.starts_with("js-"))
    {
        let text = lookup(&key, Some(&placeholders));
        messages.insert(key["js-".len()..].to_owned(), text.into());
    }
    // Safe inside <script>: no "</" can end it early.
    serde_json::Value::Object(messages)
        .to_string()
        .replace("</", "<\\/")
}

/// Every message key a language's files define.
pub fn message_keys(tag: &str) -> Vec<String> {
    SOURCES
        .iter()
        .filter(|(language, _)| *language == tag)
        .flat_map(|(_, source)| {
            source.lines().filter_map(|line| {
                let key = line.split_once('=')?.0.trim_end();
                let simple = !key.is_empty()
                    && !line.starts_with([' ', '\t', '#', '.', '-', '*', '['])
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
                simple.then(|| key.to_owned())
            })
        })
        .collect()
}

/// The message files' sources, for [`message_keys`] and the tests.
pub const SOURCES: &[(&str, &str)] = &[
    ("en", include_str!("../../locales/en/main.ftl")),
    ("ar", include_str!("../../locales/ar/main.ftl")),
    ("es", include_str!("../../locales/es/main.ftl")),
    ("fr", include_str!("../../locales/fr/main.ftl")),
    ("ja", include_str!("../../locales/ja/main.ftl")),
    ("ru", include_str!("../../locales/ru/main.ftl")),
    ("zh-CN", include_str!("../../locales/zh-CN/main.ftl")),
];

/// The language for a request: the menu's choice, else the browser's.
pub fn choose(headers: &HeaderMap) -> &'static str {
    chosen(headers).0
}

/// The language for a request, and whether the menu chose it.
fn chosen(headers: &HeaderMap) -> (&'static str, bool) {
    let chosen = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .and_then(|(_, value)| matching(value));
    if let Some(tag) = chosen {
        return (tag, true);
    }
    let mut wanted: Vec<(f32, &str)> = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(',')
        .filter_map(|part| {
            let mut pieces = part.trim().split(';');
            let tag = pieces.next()?.trim();
            let weight = pieces
                .find_map(|piece| piece.trim().strip_prefix("q="))
                .and_then(|q| q.parse().ok())
                .unwrap_or(1.0);
            (!tag.is_empty() && weight > 0.0).then_some((weight, tag))
        })
        .collect();
    // Highest weight first; equal weights keep the browser's order.
    wanted.sort_by(|a, b| b.0.total_cmp(&a.0));
    let tag = wanted
        .into_iter()
        .find_map(|(_, tag)| matching(tag))
        .unwrap_or("en");
    (tag, false)
}

/// The pages' language for a requested tag: the same tag, else the same
/// language (`zh`, `zh-Hans`, `zh-SG` → `zh-CN`; `en-GB` → `en`).
fn matching(tag: &str) -> Option<&'static str> {
    let tag = tag.trim();
    if let Some((found, _)) = LANGUAGES
        .iter()
        .find(|(language, _)| language.eq_ignore_ascii_case(tag))
    {
        return Some(found);
    }
    let base = tag.split(['-', '_']).next()?.to_ascii_lowercase();
    LANGUAGES
        .iter()
        .find(|(language, _)| language.split('-').next() == Some(base.as_str()))
        .map(|(found, _)| *found)
}

/// Answers the request in its language, and says which (pages differ by
/// the cookie and the browser's languages).
pub async fn scope(request: Request, next: Next) -> Response {
    let language = chosen(request.headers());
    let tag = language.0;
    let mut response = LANGUAGE.scope(language, next.run(request)).await;
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(tag) {
        headers.insert(header::CONTENT_LANGUAGE, value);
    }
    headers.append(
        header::VARY,
        HeaderValue::from_static("Accept-Language, Cookie"),
    );
    response
}

/// `future`, in the current request's language: for work that outlives
/// the request, such as a live feed.
pub fn carry<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let language = LANGUAGE
        .try_with(|language| *language)
        .unwrap_or(("en", false));
    LANGUAGE.scope(language, future)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(cookie: Option<&str>, accept: Option<&str>) -> &'static str {
        let mut headers = HeaderMap::new();
        if let Some(cookie) = cookie {
            headers.insert(header::COOKIE, HeaderValue::from_str(cookie).unwrap());
        }
        if let Some(accept) = accept {
            headers.insert(
                header::ACCEPT_LANGUAGE,
                HeaderValue::from_str(accept).unwrap(),
            );
        }
        choose(&headers)
    }

    /// Pages follow the browser's languages in its order of preference,
    /// matching a regional or script variant to the language the pages
    /// speak; the language menu's choice comes first; anything else is
    /// English.
    #[test]
    fn the_language_is_the_menus_else_the_browsers() {
        assert_eq!(with(None, None), "en");
        assert_eq!(with(None, Some("zh-CN,zh;q=0.9,en;q=0.8")), "zh-CN");
        assert_eq!(with(None, Some("zh-Hans")), "zh-CN");
        assert_eq!(with(None, Some("de-DE,zh;q=0.5,en;q=0.4")), "zh-CN");
        assert_eq!(with(None, Some("en-GB,zh;q=0.9")), "en");
        assert_eq!(with(None, Some("zh;q=0.2,en;q=0.9")), "en");
        assert_eq!(with(None, Some("de, it")), "en");
        assert_eq!(with(Some("lang=en"), Some("zh-CN")), "en");
        assert_eq!(with(Some("x=1; lang=zh-CN"), Some("en")), "zh-CN");
        assert_eq!(
            with(Some("lang=xx"), Some("zh")),
            "zh-CN",
            "an unknown choice is ignored"
        );
        assert_eq!(with(None, Some("es-419,es;q=0.9")), "es");
        assert_eq!(with(None, Some("fr-CA")), "fr");
        assert_eq!(with(None, Some("ja-JP,ja;q=0.9,en;q=0.8")), "ja");
        assert_eq!(with(None, Some("ru-RU,ru;q=0.9")), "ru");
        assert_eq!(with(None, Some("de-DE,fr;q=0.5")), "fr");
        assert_eq!(with(None, Some("ar-EG,ar;q=0.9")), "ar");
    }

    /// Arabic pages run right to left, the rest left to right; Arabic
    /// sets each inserted value apart so a Latin name keeps the words
    /// around it in order, while other languages carry no invisible marks.
    #[test]
    fn arabic_runs_right_to_left() {
        let name = "Kitchen iPad";
        let in_arabic = LANGUAGE.sync_scope(("ar", true), || {
            (direction(), t1("remove-named-question", "name", name))
        });
        assert_eq!(in_arabic.0, "rtl");
        assert!(
            in_arabic.1.contains(&format!("\u{2068}{name}\u{2069}")),
            "{}",
            in_arabic.1
        );
        let in_french = LANGUAGE.sync_scope(("fr", true), || {
            (direction(), t1("remove-named-question", "name", name))
        });
        assert_eq!(in_french.0, "ltr");
        assert!(in_french.1.contains(name) && !in_french.1.contains('\u{2068}'));
    }

    /// Every message the pages, the server and the page scripts look up by
    /// name exists in English, so none shows as its bare key.
    #[test]
    fn every_message_looked_up_exists() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let english = message_keys("en");
        let mut files = Vec::new();
        for folder in ["src", "templates", "static"] {
            let mut stack = vec![root.join(folder)];
            while let Some(dir) = stack.pop() {
                for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        if !path.ends_with("vendor") {
                            stack.push(path);
                        }
                    } else if matches!(
                        path.extension().and_then(|e| e.to_str()),
                        Some("rs" | "html" | "js")
                    ) {
                        files.push(path);
                    }
                }
            }
        }
        let mut missing = Vec::new();
        let mut found = 0;
        for path in files.into_iter().filter(|path| !path.ends_with("i18n.rs")) {
            let text = std::fs::read_to_string(&path).unwrap();
            let script = path.extension().is_some_and(|e| e == "js");
            let calls: &[&str] = if script {
                &[" say(\"", "(say(\"", "window.say(\""]
            } else {
                &["crate::t(\"", "crate::t1(\"", "crate::t2(\""]
            };
            for call in calls {
                for part in text.split(call).skip(1) {
                    let Some(key) = part.split('"').next() else {
                        continue;
                    };
                    // A key built in code ("theme-" + choice) is not checked.
                    if key.is_empty()
                        || key.ends_with('-')
                        || !key
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                    {
                        continue;
                    }
                    let key = if script {
                        format!("js-{key}")
                    } else {
                        key.to_owned()
                    };
                    found += 1;
                    if !english.contains(&key) {
                        missing.push(format!("{}: {key}", path.display()));
                    }
                }
            }
        }
        assert!(found > 300, "only {found} lookups found");
        assert!(missing.is_empty(), "no English message for {missing:#?}");
    }

    /// The values a language's message names (`{ $count }`), sorted.
    fn variables(tag: &str, key: &str) -> Vec<String> {
        let source = SOURCES
            .iter()
            .find(|(language, _)| *language == tag)
            .unwrap()
            .1;
        let lines: Vec<&str> = source.lines().collect();
        // The message: its line and the indented lines under it.
        let at = lines
            .iter()
            .position(|line| line.starts_with(&format!("{key} =")))
            .unwrap();
        let body: String = std::iter::once(lines[at])
            .chain(
                lines[at + 1..]
                    .iter()
                    .copied()
                    .take_while(|line| line.starts_with(' ')),
            )
            .collect();
        let mut names: Vec<String> = body
            .split('$')
            .skip(1)
            .map(|part| {
                part.chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .collect()
            })
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// Every message formats in every language with the values the code
    /// gives it (English's), as numbers so plural forms are chosen too: a
    /// misspelled value or a slip in a message file would otherwise show
    /// the bare key, or English, on the page.
    #[test]
    fn every_message_formats_in_every_language() {
        let mut broken = Vec::new();
        for (tag, _) in SOURCES {
            let language = identifier(tag);
            for key in message_keys(tag) {
                let names = variables("en", &key);
                for number in [0, 1, 2, 3, 5, 11, 21, 22] {
                    let args: HashMap<_, _> = names
                        .iter()
                        .map(|name| (Cow::Owned(name.clone()), FluentValue::from(number)))
                        .collect();
                    // In this language alone: no falling back to English.
                    if LOCALES
                        .lookup_single_language(&language, &key, Some(&args))
                        .is_err()
                    {
                        broken.push(format!("{tag} {key}"));
                        break;
                    }
                }
            }
        }
        assert!(broken.is_empty(), "these don't format: {broken:#?}");
    }

    /// Every language has every message English has, so no page shows a
    /// mix of languages.
    #[test]
    fn every_language_has_every_message() {
        let english = message_keys("en");
        assert!(!english.is_empty());
        for (tag, _) in LANGUAGES.iter().filter(|(tag, _)| *tag != "en") {
            let theirs = message_keys(tag);
            let missing: Vec<_> = english.iter().filter(|key| !theirs.contains(key)).collect();
            assert!(missing.is_empty(), "{tag} lacks {missing:?}");
            let extra: Vec<_> = theirs.iter().filter(|key| !english.contains(key)).collect();
            assert!(
                extra.is_empty(),
                "{tag} has messages English lacks: {extra:?}"
            );
        }
    }
}
