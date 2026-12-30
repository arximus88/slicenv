//! Чи є в готовому G-code кожна подія шару з проєкту: пауза, зміна філаменту, власний G-code.
//! Рушій нічого не каже, коли шару з такою висотою немає: переносить подію на сусідній шар або
//! (Bambu Studio 02.07, висота понад моделлю) пропускає її.
use gcode::{FoundEvent, LayerEventScan};
use project::{LayerEventKind, PlateLayerEvent, SAME_Z};
use std::{fmt, path::Path};

/// Висота в українському реченні: «3,20».
struct Comma(f64);

impl fmt::Display for Comma {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format!("{:.*}", f.precision().unwrap_or(2), self.0).replace('.', ","))
    }
}

/// Попередження про події пластини, яких у G-code немає або які стоять на іншому шарі. `mixed` —
/// моделі пластини самі друкуються кількома філаментами: зміну на шарі рушії тоді пропускають, а
/// їхні власні переходи виглядають у G-code так само.
pub(crate) fn warnings(events: &[PlateLayerEvent], mixed: bool, gcode: &Path) -> Vec<String> {
    if events.is_empty() {
        return Vec::new();
    }
    match std::fs::File::open(gcode).and_then(|f| LayerEventScan::read(std::io::BufReader::with_capacity(1 << 20, f))) {
        Ok(scan) => {
            let (skipped, events): (Vec<_>, Vec<_>) =
                events.iter().cloned().partition(|e| mixed && e.kind == LayerEventKind::ToolChange);
            let skipped = skipped.iter().map(|e| {
                let z = Comma(e.top_z);
                format!("Зміну філаменту на висоті {z:.2} мм рушій пропустив: моделі на пластині вже друкуються кількома філаментами.")
            });
            skipped.chain(check(&events, &scan)).collect()
        }
        Err(e) => {
            eprintln!("[slice] події шарів: {}: {e}", gcode.display());
            vec!["Не вдалося перевірити, чи є в G-code паузи й зміни філаменту. Перегляньте їх у файлі перед друком.".into()]
        }
    }
}

fn check(events: &[PlateLayerEvent], scan: &LayerEventScan) -> Vec<String> {
    events.iter().filter_map(|event| check_one(event, scan)).collect()
}

fn check_one(event: &PlateLayerEvent, scan: &LayerEventScan) -> Option<String> {
    let wanted = match event.kind {
        LayerEventKind::Pause => FoundEvent::Pause,
        LayerEventKind::ToolChange => FoundEvent::Filament(event.extruder),
        LayerEventKind::ColorChange | LayerEventKind::Custom | LayerEventKind::Template => FoundEvent::Custom,
        LayerEventKind::Other => return None,
    };
    let same = scan.found.iter().filter(|f| f.event == wanted);
    let exact = same.clone().find(|f| (f.z - event.top_z).abs() < SAME_Z);
    let place = exact.or_else(|| same.clone().find(|f| scan.is_neighbour(event.top_z, f.z)));
    let z = Comma(event.top_z);
    let Some(place) = place else {
        return Some(match event.kind {
            // По об’єктах рушії подій не додають, хоч шар і є.
            LayerEventKind::Pause if scan.layers.iter().any(|l| (l - event.top_z).abs() < SAME_Z) => {
                format!("Паузи на висоті {z:.2} мм немає в G-code: рушій її пропустив, і друк не зупиниться.")
            }
            LayerEventKind::Pause => format!("Паузи на висоті {z:.2} мм немає в G-code: друк не зупиниться. Приберіть її та додайте на наявному шарі."),
            LayerEventKind::ToolChange | LayerEventKind::ColorChange => {
                format!("Зміни філаменту на висоті {z:.2} мм немає в G-code: друк продовжиться попереднім філаментом.")
            }
            _ => format!("Власного G-code для висоти {z:.2} мм у нарізці немає."),
        });
    };
    match event.kind {
        LayerEventKind::Pause if !place.command => {
            return Some(format!("У профілі принтера немає команди паузи: на висоті {z:.2} мм друк не зупиниться."));
        }
        LayerEventKind::ColorChange if !place.command => {
            return Some(format!("Зміни філаменту на висоті {z:.2} мм немає в G-code: друк продовжиться попереднім філаментом."));
        }
        _ => {}
    }
    if exact.is_some() {
        return None;
    }
    let at = Comma(place.z);
    Some(match event.kind {
        LayerEventKind::Pause => format!("Шару з висотою {z:.2} мм у цій нарізці немає. Рушій поставив паузу на шарі з висотою {at:.2} мм."),
        LayerEventKind::ToolChange | LayerEventKind::ColorChange => {
            format!("Шару з висотою {z:.2} мм у цій нарізці немає. Рушій змінить філамент на шарі з висотою {at:.2} мм.")
        }
        _ => format!("Шару з висотою {z:.2} мм у цій нарізці немає. Рушій додав власний G-code на шарі з висотою {at:.2} мм."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(top_z: f64, kind: LayerEventKind, extruder: u32) -> PlateLayerEvent {
        PlateLayerEvent { top_z, kind, extruder, color: String::new(), gcode: String::new() }
    }

    fn scan(events: &str) -> LayerEventScan {
        let text = events.replace("L ", "; CHANGE_LAYER\n; Z_HEIGHT: ").replace(" | ", "\n");
        LayerEventScan::read(text.as_bytes()).unwrap()
    }

    #[test]
    fn a_pause_never_disappears_silently() {
        use LayerEventKind::Pause;
        let gcode = scan("L 0.2 | L 0.4 | ; PAUSE_PRINTING | M400 U1 | L 0.6 | G1 X1");
        assert!(check(&[event(0.4, Pause, 1), event(0.4004, Pause, 1)], &gcode).is_empty());
        let moved = check(&[event(0.45, Pause, 1)], &gcode);
        assert!(moved[0].contains("0,45 мм") && moved[0].contains("паузу на шарі з висотою 0,40 мм"), "{moved:?}");
        // Чужа пауза не видається за цю.
        let gone = check(&[event(0.4, Pause, 1), event(9.0, Pause, 1), event(0.2, Pause, 1)], &gcode);
        assert_eq!(gone.len(), 2);
        assert!(gone.iter().all(|t| t.contains("друк не зупиниться")), "{gone:?}");
        // Позначка без команди друк не зупинить.
        let empty = check(&[event(0.4, Pause, 1)], &scan("L 0.2 | L 0.4 | ; PAUSE_PRINTING |  | G1 X1"));
        assert!(empty[0].starts_with("У профілі принтера немає команди паузи"), "{empty:?}");
        // Найвищий шар забирає паузу, що була вище за нього.
        assert!(gone[0].contains("наявному шарі") && gone[1].contains("рушій її пропустив"), "{gone:?}");
        assert!(check(&[event(9.0, Pause, 1)], &scan("L 0.2 | L 0.4 | ;PAUSE_PRINT | PAUSE"))[0].contains("0,40 мм"));
    }

    #[test]
    fn filament_changes_and_custom_gcode_are_checked_too() {
        use LayerEventKind::{ColorChange, Custom, Other, ToolChange};
        let gcode = scan("L 0.2 | L 0.4 | T1 | ; CUSTOM_GCODE |  | L 0.6");
        assert!(check(&[event(0.4, ToolChange, 2), event(0.4, Custom, 1), event(0.4, Other, 1)], &gcode).is_empty());
        assert!(check(&[event(0.4, ToolChange, 3)], &gcode)[0].contains("попереднім філаментом"));
        // Bambu Studio й OrcaSlicer у командному режимі замість зміни кольору лишають порожню позначку.
        assert!(check(&[event(0.4, ColorChange, 1)], &gcode)[0].contains("попереднім філаментом"));
        assert!(check(&[event(5.0, ToolChange, 2)], &gcode)[0].contains("немає в G-code"));
    }
}
