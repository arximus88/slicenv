//! Каталог англійських текстів і шаблони з `{полями}`: ключ — український текст із коду.
//!
//! Користуються інтерфейс (`i18n` застосунку) і MCP, який відповідає моделі англійською.
use std::collections::HashMap;

/// `crates/app/locales/en.json`: один примірник у бінарнику.
pub static ENGLISH: &str = include_str!("../../app/locales/en.json");

// Extract already-formatted placeholders so Rust keeps formatting precision and
// implicit captures. Only declared UI templates use this path; user values are
// never passed through dictionary matching. Unsupported templates stay intact.
#[derive(Debug)]
enum Token {
    Text(String),
    /// Назва й чи просить шаблон десяткові знаки (`{:.2}`).
    Field(String, bool),
}
fn tokens(template: &str) -> Option<Vec<Token>> {
    let mut chars = template.chars().peekable();
    let mut text = String::new();
    let mut out = Vec::new();
    let mut index = 0;
    while let Some(c) = chars.next() {
        if c == '{' {
            if chars.peek() == Some(&'{') {
                chars.next();
                text.push('{');
                continue;
            }
            if !text.is_empty() {
                out.push(Token::Text(std::mem::take(&mut text)));
            }
            let mut field = String::new();
            loop {
                match chars.next() {
                    Some('}') => break,
                    Some('{') | None => return None,
                    Some(c) => field.push(c),
                }
            }
            let name = field.split(':').next()?;
            let key = if name.is_empty() {
                let key = index.to_string();
                index += 1;
                key
            } else {
                name.into()
            };
            let decimals = field.split_once(":.").is_some_and(|(_, spec)| spec.starts_with(|c: char| ('1'..='9').contains(&c)));
            out.push(Token::Field(key, decimals));
        } else if c == '}' {
            if chars.next() != Some('}') {
                return None;
            }
            text.push('}');
        } else {
            text.push(c);
        }
    }
    if !text.is_empty() {
        out.push(Token::Text(text));
    }
    Some(out)
}
/// Назви полів шаблону без повторів, за абеткою; `None` — шаблон не читається.
pub fn fields(template: &str) -> Option<Vec<String>> {
    let mut fields: Vec<_> = tokens(template)?
        .into_iter()
        .filter_map(|t| match t { Token::Field(name, _) => Some(name), Token::Text(_) => None })
        .collect();
    fields.sort();
    fields.dedup();
    Some(fields)
}
/// Переклад уже відформатованого тексту: значення полів дістаються з `rendered`. `show` отримує кожне
/// значення й ознаку десяткових знаків (`{:.2}`) і повертає, як його показати.
pub fn format_with(source: &str, translated: &str, rendered: &str, show: impl Fn(&str, bool) -> String) -> Option<String> {
    let source = tokens(source)?;
    let target = tokens(translated)?;
    let mut values = HashMap::new();
    let mut rest = rendered;
    for (i, token) in source.iter().enumerate() {
        match token {
            Token::Text(text) => rest = rest.strip_prefix(text)?,
            Token::Field(key, decimals) => {
                let end = match source.get(i + 1) {
                    // Хвіст шаблону («.» після назви рушія «OrcaSlicer 2.5.0») — з кінця: значення
                    // саме може містити цей текст, і перший збіг обрізав би його.
                    Some(Token::Text(next)) if i + 2 == source.len() => rest.strip_suffix(next.as_str())?.len(),
                    Some(Token::Text(next)) => rest.find(next)?,
                    Some(Token::Field(..)) => return None,
                    None => rest.len(),
                };
                let value = show(&rest[..end], *decimals);
                if values.insert(key, value.clone()).is_some_and(|old| old != value) {
                    return None;
                }
                rest = &rest[end..];
            }
        }
    }
    if !rest.is_empty() {
        return None;
    }
    let mut result = String::new();
    for token in target {
        match token {
            Token::Text(text) => result.push_str(&text),
            Token::Field(key, _) => result.push_str(values.get(&key)?),
        }
    }
    Some(result)
}
/// Найдовший шаблон словника, під який підходить текст. Шаблони майже без сталого тексту
/// (`{}`, `{a}: {b}`) не розглядаються — вони підійшли б до будь-чого.
pub fn match_template(
    strings: &HashMap<String, String>,
    rendered: &str,
    show: impl Fn(&str, bool) -> String,
) -> Option<String> {
    longest(strings, rendered, |source| source.chars().count() >= 24, show)
}
/// Те саме серед шаблонів, які приймає `fits`.
pub fn longest(
    strings: &HashMap<String, String>,
    rendered: &str,
    fits: impl Fn(&str) -> bool,
    show: impl Fn(&str, bool) -> String,
) -> Option<String> {
    strings
        .iter()
        .filter(|(source, _)| source.contains('{') && fits(source))
        .filter_map(|(source, translated)| Some((source, format_with(source, translated, rendered, &show)?)))
        .max_by_key(|(source, _)| (source.len(), *source))
        .map(|(_, text)| text)
}
