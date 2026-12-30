//! Паузи, зміни філаменту й власний G-code, які рушій справді вставив у G-code, — за висотою шару.
//! Читає файл рядками, без траєкторії: перевірка після нарізки не має коштувати як «Перегляд».
use std::io::BufRead;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoundEvent {
    Pause,
    /// Номер філаменту з 1.
    Filament(u32),
    Custom,
}

/// Подія на шарі з верхом `z`. `command` — після позначки є команда, а не порожнє місце.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FoundAt {
    pub z: f64,
    pub event: FoundEvent,
    pub command: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerEventScan {
    /// Висоти шарів за зростанням, без повторів.
    pub layers: Vec<f64>,
    pub found: Vec<FoundAt>,
}

/// Позначка паузи: Bambu Studio й OrcaSlicer для принтерів Bambu — перша, решта принтерів — друга.
pub(crate) fn is_pause(comment: &str) -> bool {
    matches!(comment, "PAUSE_PRINTING" | "PAUSE_PRINT")
}

impl LayerEventScan {
    pub fn read(mut input: impl BufRead) -> std::io::Result<Self> {
        let mut out = Self::default();
        let mut line = Vec::new();
        let mut z = None;
        // Позначка щойно була: наступний рядок скаже, чи є команда.
        let mut open = false;
        loop {
            line.clear();
            if input.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            let text = line.trim_ascii();
            if std::mem::take(&mut open)
                && !text.is_empty()
                && text[0] != b';'
                && let Some(last) = out.found.last_mut()
            {
                last.command = true;
            }
            match text.first() {
                Some(b';') => {
                    let Ok(comment) = std::str::from_utf8(&text[1..]) else { continue };
                    let comment = comment.trim();
                    if let Some(value) = comment.strip_prefix("Z_HEIGHT:").or_else(|| comment.strip_prefix("Z:")) {
                        z = value.trim().parse::<f64>().ok().or(z);
                        out.layers.extend(z);
                        continue;
                    }
                    let event = if is_pause(comment) {
                        FoundEvent::Pause
                    } else if comment == "CUSTOM_GCODE" {
                        FoundEvent::Custom
                    } else {
                        continue;
                    };
                    if let Some(z) = z {
                        out.found.push(FoundAt { z, event, command: false });
                        open = true;
                    }
                }
                Some(b'T') => {
                    let tool = text[1..].split(|c| !c.is_ascii_digit()).next().unwrap_or_default();
                    let tool = std::str::from_utf8(tool).ok().and_then(|t| t.parse::<u32>().ok());
                    // T255 і T1000 — службові в принтерів Bambu.
                    if let (Some(z), Some(tool)) = (z, tool.filter(|t| *t < 64)) {
                        out.found.push(FoundAt { z, event: FoundEvent::Filament(tool + 1), command: true });
                    }
                }
                _ => {}
            }
        }
        out.layers.sort_by(f64::total_cmp);
        out.layers.dedup();
        Ok(out)
    }

    /// Чи міг рушій перенести на шар `at` подію з висоти `z`, шару якої немає: лише на сусідній.
    pub fn is_neighbour(&self, z: f64, at: f64) -> bool {
        let above = self.layers.partition_point(|l| *l < z);
        let near = [above.checked_sub(1), Some(above)];
        near.into_iter().flatten().filter_map(|i| self.layers.get(i)).any(|l| *l == at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_found_at_their_layers() {
        let bambu = "T0\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\nG1 X1 E1\n; CHANGE_LAYER\n; Z_HEIGHT: 3\n; PAUSE_PRINTING\nM400 U1\n\
            T1\nT1000\n; CUSTOM_GCODE\n\nG1 X2\n; CHANGE_LAYER\n; Z_HEIGHT: 3.2\n; machine_pause_gcode = PAUSE_PRINTING\n";
        let scan = LayerEventScan::read(bambu.as_bytes()).unwrap();
        assert_eq!(scan.layers, [0.2, 3.0, 3.2]);
        let at = |event, command| FoundAt { z: 3.0, event, command };
        assert_eq!(scan.found, [at(FoundEvent::Pause, true), at(FoundEvent::Filament(2), true), at(FoundEvent::Custom, false)]);
        let klipper = ";LAYER_CHANGE\r\n;Z:0.4\r\n;PAUSE_PRINT\r\nPAUSE\r\n";
        let scan = LayerEventScan::read(klipper.as_bytes()).unwrap();
        assert_eq!(scan.found, [FoundAt { z: 0.4, event: FoundEvent::Pause, command: true }]);
    }

    #[test]
    fn a_missing_height_belongs_to_the_layers_around_it() {
        let scan = LayerEventScan { layers: vec![0.2, 0.4, 0.6], found: Vec::new() };
        assert!(scan.is_neighbour(0.45, 0.4) && scan.is_neighbour(0.45, 0.6) && !scan.is_neighbour(0.45, 0.2));
        assert!(scan.is_neighbour(9.0, 0.6) && !scan.is_neighbour(9.0, 0.4));
        assert!(scan.is_neighbour(0.1, 0.2));
    }
}
