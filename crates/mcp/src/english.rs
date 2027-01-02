//! Англійська для моделі. Тексти, які читає й людина у вікні (помилки `project` і `slicer`,
//! попередження нарізки, назви кроків undo), у коді лишаються українськими ключами каталогу. Тут вони
//! перекладаються тим самим `en.json`, коли йдуть у відповідь інструмента. Те, що читає лише модель,
//! написане в коді одразу англійською.
use std::{collections::HashMap, sync::OnceLock};

use settings::templates;
use slicer::SliceFailure;

fn catalog() -> &'static HashMap<String, String> {
    static CATALOG: OnceLock<HashMap<String, String>> = OnceLock::new();
    CATALOG.get_or_init(|| serde_json::from_str(templates::ENGLISH).expect("valid embedded English catalog"))
}

pub(crate) fn has_cyrillic(text: &str) -> bool {
    text.contains(is_cyrillic)
}

fn is_cyrillic(c: char) -> bool {
    matches!(c, '\u{400}'..='\u{52f}')
}

/// Англійський відповідник тексту Slicenv. Підставлені значення (назви моделей, профілів) і невідомий
/// текст лишаються як є.
pub fn text(source: &str) -> String {
    if !has_cyrillic(source) {
        return source.into();
    }
    known(source).unwrap_or_else(|| {
        // Уточнення в дужках дописане до готового тексту: «… не враховує частини налаштувань. (infill_combination)».
        let tail = source.ends_with(')').then(|| source.rfind(" (")).flatten();
        let split = tail.and_then(|at| Some((known(&source[..at])?, &source[at..])));
        split.map_or_else(|| source.into(), |(head, tail)| head + &known(tail).unwrap_or_else(|| tail.into()))
    })
}

/// Чи видно зі сталих літер шаблону, що текст — саме він: «немає {key}» підходить, «{} {} с» — ні.
fn telling(template: &str) -> bool {
    template.split('{').map(|part| part.rsplit('}').next().unwrap_or(part)).flat_map(str::chars).filter(|c| is_cyrillic(*c)).count() >= 3
}

fn known(source: &str) -> Option<String> {
    let strings = catalog();
    strings.get(source).cloned().or_else(|| templates::longest(strings, source, telling, |value, _| unnamed(value)))
}

/// Об’єкт без назви попередження звуть «Об’єкт 2» або «Об’єкт 2 #1» (`plate_fit`): це не дані людини.
fn unnamed(value: &str) -> String {
    const SOURCE: &str = "Об’єкт {}";
    let number = value.strip_prefix(SOURCE.trim_end_matches("{}"));
    let numbered = number.is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()) && n.chars().all(|c| c.is_ascii_digit() || " #".contains(c)));
    numbered
        .then(|| templates::format_with(SOURCE, catalog().get(SOURCE)?, value, |v, _| v.into()))
        .flatten()
        .unwrap_or_else(|| value.into())
}

/// Ланцюжок помилки: кожна ланка перекладається окремо, як `tr_error` у вікні.
pub fn error(err: &anyhow::Error) -> String {
    let links = err.chain().map(|link| match link.downcast_ref::<SliceFailure>() {
        Some(failed) => failure(failed),
        None => text(&link.to_string()),
    });
    links.collect::<Vec<_>>().join(": ")
}

/// Те саме, що `Display` помилки нарізки: він складений із кількох текстів каталогу.
pub fn failure(f: &SliceFailure) -> String {
    let reason = match (f.reason.as_str(), f.crashed) {
        ("", true) => ": crashed before reporting a reason".into(),
        ("", false) => String::new(),
        (reason, _) => format!(": {}", text(reason)),
    };
    let code = match (f.code, f.signal) {
        (Some(code), _) => format!(" (code {code})"),
        (None, Some(signal)) if cfg!(windows) => format!(" (0x{:08X})", signal as u32),
        (None, Some(signal)) => format!(" (signal {signal})"),
        (None, None) => String::new(),
    };
    let details: String = f.details.iter().map(|line| format!("\n{}", text(line))).collect();
    format!(
        "{} failed to slice{reason}{code}\n{}. {}{details}\nlog: {}",
        f.engine,
        text(f.title),
        text(&f.hint),
        f.log.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Каталог не має прогалин: будь-який його текст, і шаблон із підставленими значеннями теж, стає
    /// англійським.
    #[test]
    fn every_catalog_text_turns_english() {
        for source in catalog().keys().filter(|k| *k != "Українська" && telling(k)) {
            let (mut rendered, mut names, mut rest) = (String::new(), Vec::new(), source.replace("{{", "\u{1}").replace("}}", "\u{2}"));
            while let Some((before, after)) = rest.clone().split_once('{') {
                let (field, next) = after.split_once('}').unwrap();
                let name = field.split(':').next().unwrap().to_owned();
                let index = names.iter().position(|n| !name.is_empty() && *n == name).unwrap_or(names.len());
                names.push(name);
                rendered += &format!("{before}v{index}");
                rest = next.to_owned();
            }
            let rendered = (rendered + &rest).replace('\u{1}', "{").replace('\u{2}', "}");
            assert!(!has_cyrillic(&text(&rendered)), "{source}: {}", text(&rendered));
        }
    }

    #[test]
    fn names_stay_and_the_sentence_is_translated() {
        assert_eq!(text("немає пластини 7"), "no plate 7");
        assert_eq!(
            text("«Кришка» може не надрукуватися: стоїть за краєм столу. Натисніть «Розкласти»."),
            "“Кришка” may not be printed: it is off the bed. Click Arrange."
        );
        // Назва, що збіглася з підписом інтерфейсу, — дані людини.
        assert!(text("«Кайма» може не надрукуватися: стоїть за краєм столу. Натисніть «Розкласти».").contains("“Кайма”"));
        assert!(text("«Об’єкт 2 #1» може не надрукуватися: стоїть за краєм столу. Натисніть «Розкласти».").contains("“Object 2 #1”"));
        assert_eq!(
            text("Рушій Slicenv не враховує частини налаштувань. (wall_loops, infill)"),
            "The Slicenv engine ignores some settings. (wall_loops, infill)"
        );
        assert_eq!(text("Кришка від коробки"), "Кришка від коробки");
        let chain = anyhow::anyhow!("немає об’єкта 3").context("не вдалося прочитати XML моделі");
        assert_eq!(error(&chain), "could not read the model XML: no object 3");
    }

    #[test]
    fn a_failed_slice_reads_like_its_ukrainian_display() {
        let (kind, title, hint) = slicer::explain_failure(Some(-61), None);
        let mut failed = SliceFailure {
            engine: "OrcaSlicer".into(),
            reason: "bad bed".into(),
            code: Some(-61),
            signal: None,
            kind,
            title,
            hint: hint.into(),
            details: vec!["plate 1".into()],
            log: "/tmp/a.log".into(),
            crashed: false,
            safe_mode_exhausted: false,
        };
        let english = error(&anyhow::Error::new(failed.clone()).context("немає пластини 1"));
        assert!(english.starts_with("no plate 1: OrcaSlicer failed to slice: bad bed (code -61)\nFilament not suitable"), "{english}");
        for (code, signal) in (-110..0).map(|c| (Some(c), None)).chain([(None, Some(11)), (None, None)]) {
            let (kind, title, hint) = slicer::explain_failure(code, signal);
            failed = SliceFailure { code, signal, kind, title, hint: hint.into(), crashed: code.is_none(), reason: String::new(), ..failed };
            let english = failure(&failed);
            assert!(!has_cyrillic(&english), "{english}");
            assert_eq!(english.lines().count(), failed.to_string().lines().count());
        }
    }
}
