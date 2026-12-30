//! Попередження останньої нарізки пластини людською мовою: коди рушія — текстом, підстановки
//! значень — злитим списком «параметр: було → стало». Показуються в спливному вікні зауважень
//! (`guard_rails::popover`, група «Після нарізки»).

use slicer::SliceWarning;

/// Коди, які Bambu Studio / OrcaSlicer пишуть у `slice_info.config` замість тексту (`<warning
/// msg="…">`); GUI рушія показує замість них речення. Тексти — за GUI Bambu Studio 2.x.
const ENGINE_CODES: &[(&str, &str)] = &[
    (
        "bed_temperature_too_high_than_filament",
        "Температура столу зависока для цього філаменту: у закритому принтері сопло може забитися. Відчиніть дверцята або зніміть верхнє скло.",
    ),
    (
        "not_support_traditional_timelapse",
        "Таймлапс може лишити сліди на стінках: у частині шарів немає заповнення, щоб їх сховати.",
    ),
    (
        "not_generate_timelapse",
        "Таймлапс не зніметься: у режимі вази цей принтер його не підтримує.",
    ),
    (
        "not_generate_timelapse_by_object",
        "Таймлапс не зніметься: порядок друку — «По об’єктах».",
    ),
    (
        "smooth_timelapse_without_prime_tower",
        "Плавний таймлапс без очисної вежі: на моделі можуть лишитися дефекти.",
    ),
    (
        "the_actual_nozzle_hrc_smaller_than_the_required_nozzle_hrc",
        "Філамент зношує м’яке сопло. Поставте загартоване сопло або виберіть інший філамент.",
    ),
    (
        "not_support_bed_type",
        "Філамент не розрахований на вибраний тип столу.",
    ),
];

/// Попередження про звичайний таймлапс рушій дає завжди, хоч його вмикають аж перед друком. Кому
/// він не потрібен, тому вони ні про що. Плавний таймлапс вибирають у параметрах процесу.
const TIMELAPSE_CODES: [&str; 3] =
    ["not_support_traditional_timelapse", "not_generate_timelapse", "not_generate_timelapse_by_object"];

/// Чи варто показувати попередження людині; `timelapse` — вона вмикала таймлапс.
pub(crate) fn matters(warning: &SliceWarning, timelapse: bool) -> bool {
    timelapse || !warning.engine_code().is_some_and(|code| TIMELAPSE_CODES.contains(&code))
}

/// «It seems object X has floating regions. Please re-orient…» — єдине речення рушія з назвою
/// об’єкта; причин три (`PrintObject.cpp`, `is_support_necessary`).
fn needs_support(text: &str) -> Option<String> {
    let rest = text.strip_prefix("It seems object ")?;
    let (name, tail) = rest.rsplit_once(" has ")?;
    let what = tail.split('.').next()?;
    let name = if name.trim().is_empty() { crate::i18n::tr("Модель") } else { format!("«{}»", name.trim()) };
    Some(match what {
        "floating regions" => crate::tr_format!(
            "{name}: частина моделі починається в повітрі. Увімкніть підтримки або поверніть модель."
        ),
        "floating cantilever" => crate::tr_format!(
            "{name}: довгий виступ нічим не підперто. Увімкніть підтримки або поверніть модель."
        ),
        "large overhangs" => crate::tr_format!(
            "{name}: великі нависання без опори можуть провиснути. Увімкніть підтримки або поверніть модель."
        ),
        _ => return None,
    })
}

/// Український текст для відомого коду рушія.
pub(crate) fn code_text(code: &str) -> Option<&'static str> {
    ENGINE_CODES.iter().find(|(c, _)| *c == code).map(|(_, text)| *text)
}

/// Повідомлення рушія для показу: відомий код — перекладеним реченням, невідомий — як є.
pub(crate) fn message_text(schema: &settings::Schema, warning: &SliceWarning) -> String {
    if let Some(text) = warning.engine_code().and_then(code_text) {
        return crate::i18n::tr(text);
    }
    match warning {
        // Власні тексти `slicer` і `mcp::plate_fit` мають переклад; англійські — як є.
        SliceWarning::Engine(text) => {
            needs_support(text.trim()).unwrap_or_else(|| crate::i18n::tr_rendered(text.trim()))
        }
        SliceWarning::Ignored { text, keys } => crate::own_engine::limit_text(schema, text, keys),
        other => other.to_string(),
    }
}

/// Повідомлення рушія (без підстановок).
pub(crate) fn messages(warnings: &[SliceWarning]) -> impl Iterator<Item = &SliceWarning> {
    warnings.iter().filter(|w| !w.is_substitution())
}

/// Підстановка одного параметра після злиття дублів.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub key: String,
    pub old: String,
    pub new: String,
}

/// Значення на кожен філамент (`40,nil,30,nil`) без `nil` і повторів: `40, 30`.
fn tokens(value: &str, into: &mut Vec<String>) {
    for token in value.split(',').map(str::trim) {
        if !token.is_empty() && token != "nil" && !into.iter().any(|t| t == token) {
            into.push(token.to_owned());
        }
    }
}

fn joined(tokens: &[String]) -> String {
    if tokens.is_empty() { "—".to_owned() } else { tokens.join(", ") }
}

/// Підстановки, злиті за ключем (той самий параметр з проєкту й з об’єктів чи філаментів),
/// у порядку першої появи.
pub(crate) fn changes(warnings: &[SliceWarning]) -> Vec<Change> {
    let mut merged: Vec<(String, Vec<String>, Vec<String>)> = Vec::new();
    for warning in warnings {
        let SliceWarning::Substitution { key, old, new } = warning else { continue };
        let index = match merged.iter().position(|(k, ..)| k == key) {
            Some(index) => index,
            None => {
                merged.push((key.clone(), Vec::new(), Vec::new()));
                merged.len() - 1
            }
        };
        let (_, olds, news) = &mut merged[index];
        tokens(old, olds);
        tokens(new, news);
    }
    merged
        .into_iter()
        .map(|(key, old, new)| Change { key, old: joined(&old), new: joined(&new) })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> &'static settings::Schema {
        static SCHEMA: std::sync::LazyLock<settings::Schema> = std::sync::LazyLock::new(|| settings::Schema::load_orca().unwrap());
        &SCHEMA
    }

    fn sub(key: &str, old: &str, new: &str) -> SliceWarning {
        SliceWarning::Substitution { key: key.into(), old: old.into(), new: new.into() }
    }

    #[test]
    fn substitutions_of_one_key_merge_without_nil() {
        let warnings = [
            SliceWarning::Engine("bed_temperature_too_high_than_filament".into()),
            sub("overhang_1_4_speed", "40,nil,30,nil", "0"),
            sub("overhang_1_4_speed", "nil,nil,30,nil", "0"),
            sub("raft_first_layer_expansion", "-1", "2"),
            sub("top_surface_speed", "nil,nil,nil", "100"),
        ];
        assert_eq!(
            changes(&warnings),
            [
                Change { key: "overhang_1_4_speed".into(), old: "40, 30".into(), new: "0".into() },
                Change { key: "raft_first_layer_expansion".into(), old: "-1".into(), new: "2".into() },
                Change { key: "top_surface_speed".into(), old: "—".into(), new: "100".into() },
            ]
        );
        assert_eq!(messages(&warnings).count(), 1);
    }

    #[test]
    fn known_codes_are_translated_and_unknown_kept() {
        let known = SliceWarning::Engine("bed_temperature_too_high_than_filament".into());
        let text = code_text("bed_temperature_too_high_than_filament").unwrap();
        assert!(text.starts_with("Температура столу зависока"));
        // Мова глобальна й інші тести можуть її змінити: порівняння з тим самим `tr`.
        assert_eq!(message_text(schema(), &known), crate::i18n::tr(text));
        let unknown = SliceWarning::Engine("some_new_engine_code".into());
        assert_eq!(message_text(schema(), &unknown), "some_new_engine_code");
        // Нависання — для новачка найкорисніше: з назвою об’єкта, навіть коли в ній є « has ».
        let engine = |name: &str, what: &str| {
            message_text(schema(), &SliceWarning::Engine(format!(
                "It seems object {name} has {what}. Please re-orient the object or enable support generation."
            )))
        };
        for what in ["floating regions", "floating cantilever", "large overhangs"] {
            let text = engine("кіт has лапи", what);
            assert!(text.starts_with("«кіт has лапи»: ") && !text.contains(what), "{text}");
        }
        assert!(!engine("", "floating regions").contains("«»"));
        assert!(engine("A", "a new reason").starts_with("It seems object A"));
        // Про таймлапс — лише тому, хто його вмикав; про порядок друку — лише коли він такий.
        let timelapse = SliceWarning::Engine("not_support_traditional_timelapse".into());
        assert!(!matters(&timelapse, false) && matters(&timelapse, true));
        assert!(matters(&known, false) && matters(&unknown, false));
        assert!(!code_text("not_support_traditional_timelapse").unwrap().contains("По об’єктах"));
        assert!(!code_text("not_generate_timelapse").unwrap().contains("По об’єктах"));
        // Кожен код — справжній код (інакше `engine_code` його не впізнає).
        for (code, _) in ENGINE_CODES {
            assert_eq!(SliceWarning::Engine((*code).into()).engine_code(), Some(*code));
        }
    }
}
