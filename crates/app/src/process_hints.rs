//! Просте пояснення біля назви процесу в списку: «Strength» — міцніше, «Draft» — швидше й грубіше.
//!
//! Назви рушія не перекладаються й не розбираються. Пояснення — з чисел самих профілів, порівняно
//! з типовим процесом принтера (`default_print_profile`). Якщо числа нічого певного не кажуть,
//! пояснення немає.
use gpui::SharedString;
use serde_json::{Map, Value};
use slicer::{Kind, PresetStore};

fn number(config: &Map<String, Value>, key: &str) -> Option<f64> {
    let value = config.get(key)?;
    let value = value.as_array().map_or(Some(value), |list| list.first())?;
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().trim_end_matches('%').parse().ok(),
        _ => None,
    }
}

/// Чим `process` відрізняється від типового `base` для людини, що не знає назв.
fn hint(process: &Map<String, Value>, base: &Map<String, Value>) -> Option<&'static str> {
    let ratio = |key| Some(number(process, key)? / number(base, key)?).filter(|r| r.is_finite());
    let layer = ratio("layer_height")?;
    if layer > 1.02 {
        return Some("швидше, грубіше");
    }
    if layer < 0.98 {
        return Some("гладкіше, довше");
    }
    let walls = ratio("wall_loops")?;
    let infill = ratio("sparse_infill_density")?;
    if walls >= 1. && infill >= 1. && (walls > 1. || infill > 1.2) {
        return Some("міцніше, довше");
    }
    if walls == 1. && infill == 1. && ratio("outer_wall_speed")? < 0.8 {
        return Some("чистіша поверхня, довше");
    }
    None
}

/// Пояснення до `names` — у тому ж порядку; типовий процес так і підписано.
pub(crate) fn notes(store: &PresetStore, machine: &str, names: &[SharedString]) -> Vec<Option<SharedString>> {
    let default = store.defaults_for_machine(machine).map(|d| d.process);
    let base = default.as_ref().and_then(|name| store.flatten(Kind::Process, name).ok());
    let (Some(default), Some(base)) = (default, base) else {
        return vec![None; names.len()];
    };
    names
        .iter()
        .map(|name| {
            if name.as_ref() == default {
                return Some(crate::i18n::tr("типовий").into());
            }
            let process = store.flatten(Kind::Process, name).ok()?;
            hint(&process, &base).map(|text| crate::i18n::tr(text).into())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config(layer: &str, walls: &str, infill: &str, speed: &str) -> Map<String, Value> {
        json!({"layer_height": layer, "wall_loops": walls, "sparse_infill_density": infill, "outer_wall_speed": [speed]})
            .as_object()
            .unwrap()
            .clone()
    }

    #[test]
    fn hints_come_from_numbers() {
        let base = config("0.2", "2", "15%", "200");
        let hint = |c: Map<String, Value>| hint(&c, &base);
        assert_eq!(hint(config("0.2", "6", "25%", "200")), Some("міцніше, довше"));
        assert_eq!(hint(config("0.28", "2", "15%", "200")), Some("швидше, грубіше"));
        assert_eq!(hint(config("0.12", "2", "15%", "200")), Some("гладкіше, довше"));
        assert_eq!(hint(config("0.2", "2", "15%", "60")), Some("чистіша поверхня, довше"));
    }

    #[test]
    fn unclear_difference_stays_unexplained() {
        let base = config("0.2", "2", "15%", "200");
        assert_eq!(hint(&config("0.2", "2", "15%", "200"), &base), None);
        // Більше стінок, але рідше заповнення: міцніше чи ні — з чисел не сказати.
        assert_eq!(hint(&config("0.2", "3", "5%", "200"), &base), None);
        assert_eq!(hint(&json!({"layer_height": "0.2"}).as_object().unwrap().clone(), &base), None);
    }
}
