//! Попередження останньої нарізки пластини людською мовою: коди рушія — текстом, підстановки
//! значень — злитим списком «параметр: було → стало». Показуються в спливному вікні зауважень
//! (`guard_rails::popover`, група «Після нарізки»).

use slicer::SliceWarning;

/// Коди, які Bambu Studio / OrcaSlicer пишуть у `slice_info.config` замість тексту (`<warning
/// msg="…">`); GUI рушія показує замість них речення. Тексти — за GUI Bambu Studio 2.x.
const ENGINE_CODES: &[(&str, &str)] = &[
    (
        "bed_temperature_too_high_than_filament",
        "Температура столу висока для цього філаменту: у закритому принтері сопло може забитись. Відчини дверцята та/або зніми верхнє скло.",
    ),
    (
        "not_support_traditional_timelapse",
        "Таймлапс не знімається: порядок друку — «По об’єктах».",
    ),
    (
        "not_generate_timelapse",
        "У режимі вази принтери з кінематикою I3 не знімають таймлапс.",
    ),
    (
        "smooth_timelapse_without_prime_tower",
        "Плавний таймлапс без башти очищення: на моделі можуть лишитися дефекти.",
    ),
    (
        "the_actual_nozzle_hrc_smaller_than_the_required_nozzle_hrc",
        "Філамент потребує твердішого сопла, ніж стоїть у принтері: сопло зноситься або пошкодиться. Постав загартоване сопло або інший філамент.",
    ),
    (
        "not_support_bed_type",
        "Філамент не розрахований на вибрану пластину.",
    ),
];

/// Український текст для відомого коду рушія.
pub(crate) fn code_text(code: &str) -> Option<&'static str> {
    ENGINE_CODES.iter().find(|(c, _)| *c == code).map(|(_, text)| *text)
}

/// Повідомлення рушія для показу: відомий код — перекладеним реченням, невідомий — як є.
pub(crate) fn message_text(warning: &SliceWarning) -> String {
    if let Some(text) = warning.engine_code().and_then(code_text) {
        return crate::i18n::tr(text);
    }
    match warning {
        // Власні тексти `slicer` і `mcp::plate_fit` мають переклад; англійські — як є.
        SliceWarning::Engine(text) => crate::i18n::tr_rendered(text.trim()),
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
        assert!(text.starts_with("Температура столу висока"));
        // Мова глобальна й інші тести можуть її змінити: порівняння з тим самим `tr`.
        assert_eq!(message_text(&known), crate::i18n::tr(text));
        let unknown = SliceWarning::Engine("some_new_engine_code".into());
        assert_eq!(message_text(&unknown), "some_new_engine_code");
        let text = SliceWarning::Engine("It seems object A has a floating cantilever.".into());
        assert_eq!(message_text(&text), "It seems object A has a floating cantilever.");
        // Кожен код — справжній код (інакше `engine_code` його не впізнає).
        for (code, _) in ENGINE_CODES {
            assert_eq!(SliceWarning::Engine((*code).into()).engine_code(), Some(*code));
        }
    }
}
