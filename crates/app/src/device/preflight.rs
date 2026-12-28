//! Поради перед відправкою на друк (IDEAS, «Preflight перед відправкою»): зайнятий
//! принтер, інше сопло чи тип столу, інший філамент. Лише поради — нічого не блокує,
//! кнопка «Друкувати» лишається доступною. Дані беруться лише з того, що застосунок уже
//! знає (останній знімок стану принтера, метадані нарізки, вибір користувача): жодних
//! нових команд чи запитів до принтера. Даних нема або є сумнів — поради нема.

use cloud::PrinterStatus;

use super::{bed_type_label, job, print_paths};

/// Одна порада: про що вона й готовий текст для показу.
pub struct Advice {
    pub kind: Kind,
    /// Повна порада: сама в діалозі.
    pub text: String,
    /// Те саме рядком спільного блоку, коли порад про файл кілька. `None` — не про файл.
    pub row: Option<Row>,
}

/// Рядок блоку: лише факт. Що робити, блок каже один раз ([`FIX`]).
pub struct Row {
    pub label: &'static str,
    pub fact: String,
    /// Що ще зробити саме з цим, крім спільного.
    pub also: Option<&'static str>,
}

/// Заголовок спільного блоку порад про файл.
pub const TITLE: &str = "Налаштування нарізки не збігаються зі станом принтера";
/// Спільна порада блоку.
pub const FIX: &str = "Виберіть у програмі те, що встановлено на принтері, і наріжте модель заново.";

/// Поради про файл, зібрані в один блок. Одна порада — не блок: її видно окремим рядком.
pub fn block(advices: &[Advice]) -> Vec<&Row> {
    let rows: Vec<_> = advices.iter().filter_map(|a| a.row.as_ref()).collect();
    if rows.len() > 1 { rows } else { Vec::new() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Принтер зайнятий або повідомляє про помилку.
    Busy,
    /// Сопло нарізки не те, що у вибраному профілі принтера.
    Nozzle,
    /// Тип столу або його температура не пасують.
    Bed,
    /// Філамент нарізки не той, що завантажено в принтер.
    Filament,
}

/// Усе, що вже відомо застосунку на момент відправлення. `None` і порожні значення —
/// «невідомо», відповідної поради не буде.
pub struct Inputs<'a> {
    /// Останній знімок стану вибраного принтера; `None` — стану ще не отримано.
    pub status: Option<&'a PrinterStatus>,
    /// Код моделі, для якої нарізано файл (`printer_model_id` у slice_info), напр. `N2S`.
    pub sliced_model: Option<&'a str>,
    /// Код моделі вибраного принтера.
    pub printer_model: &'a str,
    /// Діаметр сопла нарізки (`nozzle_diameters` у slice_info), напр. `0.4`.
    pub sliced_nozzle: Option<&'a str>,
    /// Діаметр сопла вибраного профілю принтера, як `create_printer::nozzle_variant`.
    pub selected_nozzle: Option<&'a str>,
    /// Тип столу нарізки (код: `textured_plate`…).
    pub sliced_bed: &'a str,
    /// Тип столу, вибраний на «Підготовці» (той самий код).
    pub selected_bed: &'a str,
    /// Максимальна температура столу нарізки (°C), розв’язана за її типом.
    pub bed_temp: Option<f64>,
    /// Типи філаменту нарізки (`PLA`, `PETG`…).
    pub filament_types: &'a [String],
}

/// Поради перед відправкою. Порядок: принтер → файл → їхній зв'язок.
pub fn preflight(i: &Inputs) -> Vec<Advice> {
    let mut out = Vec::new();
    if let Some(text) = busy_text(i.status) {
        out.push(Advice { kind: Kind::Busy, text, row: None });
    }
    out.extend(nozzle_advice(i));
    out.extend(bed_advices(i));
    out.extend(filament_advice(i));
    out
}

/// Зайнятий принтер. Прошивка Bambu не ставить завдання з локального надсилання в
/// чергу: файл завантажиться, але новий друк не почнеться, доки триває поточний
/// (черга — лише хмарна функція), тому кажемо чесно й лише про локальний маршрут.
fn busy_text(status: Option<&PrinterStatus>) -> Option<String> {
    let s = status?;
    let state = s.gcode_state.as_deref()?;
    if s.print_error.is_some_and(|e| e != 0) || matches!(state, "FAILED") {
        return Some(crate::i18n::tr(
            "Принтер повідомляє про помилку. Зніміть її на екрані принтера, а тоді надсилайте друк.",
        ));
    }
    if !job::is_active(Some(state)) {
        return None;
    }
    let lead = if state == "PAUSE" {
        crate::i18n::tr("Друк на принтері призупинено.").to_owned()
    } else {
        // «зараз друкує …»: назва завдання і решта часу, коли прошивка їх повідомила.
        let name = s.subtask_name.as_deref().filter(|n| !n.is_empty());
        let left = s
            .mc_remaining_time
            .filter(|m| *m >= 0.5)
            .map(|m| super::duration_text(m.round() as u64));
        match (name, left) {
            (Some(n), Some(t)) => crate::tr_format!("Принтер зараз друкує «{n}», залишилося {t}."),
            (Some(n), None) => crate::tr_format!("Принтер зараз друкує «{n}»."),
            (None, Some(t)) => crate::tr_format!("Принтер зараз друкує, залишилося {t}."),
            (None, None) => crate::i18n::tr("Принтер зараз друкує.").to_owned(),
        }
    };
    Some(format!(
        "{lead} {}",
        crate::i18n::tr(
            "Нове завдання можна надіслати після завершення цього друку.",
        )
    ))
}

/// Сопло нарізки проти вибраного профілю принтера. Інша модель принтера вже має своє
/// попередження в діалозі (і блокує прямі маршрути) — тоді сопло не дублюємо.
fn nozzle_advice(i: &Inputs) -> Option<Advice> {
    if i
        .sliced_model
        .is_some_and(|m| print_paths::model_mismatch(m, i.printer_model))
    {
        return None;
    }
    let (sliced, selected) = (nozzle_mm(i.sliced_nozzle?), nozzle_mm(i.selected_nozzle?));
    if (sliced - selected).abs() <= 0.02 {
        return None;
    }
    let (sliced, selected) = (crate::i18n::decimal(&sliced.to_string()), crate::i18n::decimal(&selected.to_string()));
    Some(Advice {
        kind: Kind::Nozzle,
        text: crate::tr_format!(
            "Модель нарізано для сопла {sliced} мм, а в програмі вибрано сопло {selected} мм. Виберіть сопло, установлене на принтері, і наріжте модель заново."
        ),
        row: Some(Row {
            label: "Сопло",
            fact: crate::tr_format!("у файлі {sliced} мм, у програмі вибрано {selected} мм"),
            also: None,
        }),
    })
}

/// Тип столу нарізки проти вибраного на «Підготовці» і температура столу проти
/// пластини. Про фізичну пластину на принтері прошивка не повідомляє, тож порівнюємо
/// з вибором користувача.
fn bed_advices(i: &Inputs) -> impl Iterator<Item = Advice> {
    let type_note = (!i.sliced_bed.is_empty() && !i.selected_bed.is_empty() && !same_bed(i.sliced_bed, i.selected_bed)).then(|| {
        let (sliced, selected) = (bed_type_label(i.sliced_bed), bed_type_label(i.selected_bed));
        Advice {
            kind: Kind::Bed,
            text: crate::tr_format!(
                "Модель нарізано для столу {sliced}, а в програмі вибрано {selected}. Виберіть стіл, установлений на принтері, і наріжте модель заново."
            ),
            row: Some(Row {
                label: "Стіл",
                fact: crate::tr_format!("у файлі {sliced}, у програмі вибрано {selected}"),
                also: None,
            }),
        }
    });
    // Cool Plate — низькотемпературна (PLA, ~35–40 °C): 60 °C і вище — точно не для неї.
    let temp_note = (i.sliced_bed == "cool_plate" || i.sliced_bed == "textured_cool_plate")
        .then(|| i.bed_temp.filter(|t| *t >= 60.))
        .flatten()
        .map(|temp| {
            let plate = bed_type_label(i.sliced_bed);
            Advice {
                kind: Kind::Bed,
                text: crate::tr_format!(
                    "Стіл нагріється до {temp:.0} °C, а для {plate} ця температура зависока. Перевірте, який стіл установлено на принтері, і наріжте модель заново."
                ),
                row: Some(Row {
                    label: "Нагрів столу",
                    fact: crate::tr_format!("у файлі до {temp:.0} °C — забагато для {plate}"),
                    also: None,
                }),
            }
        });
    type_note.into_iter().chain(temp_note)
}

/// Філамент нарізки проти того, що завантажено в принтер. Завдання завжди надсилається
/// без AMS-мапінгу — з зовнішньої котушки, тому вирішальна зовнішня котушка; про неї
/// й порада. Відома лише AMS — м’якша порада перевірити.
fn filament_advice(i: &Inputs) -> Option<Advice> {
    if i.filament_types.is_empty() {
        return None;
    }
    let types = || {
        i.filament_types
            .iter()
            .map(|t| material_label(t))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let external = i
        .status?
        .vt_tray
        .as_ref()
        .and_then(|t| t.tray_type.as_deref());
    match material(external) {
        Some(loaded) => {
            let known = i.filament_types.iter().any(|t| material_matches(t, &loaded));
            (!known).then(|| {
                let (types, loaded) = (types(), material_label(&loaded));
                Advice {
                    kind: Kind::Filament,
                    text: crate::tr_format!(
                        "Модель нарізано для {types}, а на зовнішній котушці принтера — {loaded}. Установіть котушку {types} або наріжте модель для {loaded}."
                    ),
                    row: Some(Row {
                        label: "Філамент",
                        fact: crate::tr_format!("у файлі {types}, на зовнішній котушці — {loaded}"),
                        also: Some("Друк виконується із зовнішньої котушки, тому можна замінити й саму котушку."),
                    }),
                }
            })
        }
        None => {
            // Зовнішня котушка невідома; відомі лише слоти AMS.
            let ams: Vec<String> = i
                .status?
                .ams
                .as_ref()?
                .units
                .iter()
                .flat_map(|u| u.trays.iter())
                .filter_map(|t| material(t.tray_type.as_deref()))
                .map(|t| material_label(&t))
                .collect();
            let known = i.filament_types.iter().any(|t| {
                ams.iter().any(|l| material_matches(t, l))
            });
            (!ams.is_empty() && !known).then(|| {
                let (types, loaded) = (types(), ams.join(", "));
                Advice {
                    kind: Kind::Filament,
                    text: crate::tr_format!(
                        "Модель нарізано для {types}, а в AMS завантажено {loaded}. Друк виконується із зовнішньої котушки, а не з AMS. Перевірте, який філамент на ній установлено."
                    ),
                    row: Some(Row {
                        label: "Філамент",
                        fact: crate::tr_format!("у файлі {types}, в AMS — {loaded}"),
                        also: Some("Друк виконується із зовнішньої котушки, а не з AMS. Перевірте, який філамент на ній установлено."),
                    }),
                }
            })
        }
    }
}

/// Тип філаменту як назва: «PLA-HF» лишається собою, «pla» пишеться як «PLA».
fn material_label(t: &str) -> String {
    t.trim().to_ascii_uppercase()
}

/// Слот із справжнім матеріалом: без порожніх, «unknown» і службових значень.
fn material(tray_type: Option<&str>) -> Option<String> {
    let t = tray_type?.trim().to_ascii_uppercase();
    (!t.is_empty() && t != "UNKNOWN" && t != "-").then_some(t)
}

/// Той самий матеріал: «PLA» і «PLA-HF» — обидва PLA, «PC» і «PCTG» — різні.
fn material_matches(sliced: &str, loaded: &str) -> bool {
    let (a, b) = (sliced.trim().to_ascii_uppercase(), loaded.trim().to_ascii_uppercase());
    a == b || a.starts_with(&format!("{b}-")) || b.starts_with(&format!("{a}-"))
}

/// Коди столу рівні: без різниці в регістрі.
fn same_bed(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b.trim())
}

/// Діаметр сопла в міліметрах: перше число рядка («0.4», «0.4;0.6» → 0.4).
fn nozzle_mm(value: &str) -> f64 {
    value
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find_map(|p| p.parse().ok())
        .unwrap_or(0.)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Типи філаменту нарізки для [`Inputs::filament_types`] — у змінній, бо поле позичає.
    fn types(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    fn inputs<'a>() -> Inputs<'a> {
        Inputs {
            status: None,
            sliced_model: Some("N2S"),
            printer_model: "N2S",
            sliced_nozzle: None,
            selected_nozzle: None,
            sliced_bed: "textured_plate",
            selected_bed: "textured_plate",
            bed_temp: None,
            filament_types: &[],
        }
    }

    fn kinds(advices: &[Advice]) -> Vec<&'static str> {
        advices
            .iter()
            .map(|a| match a.kind {
                Kind::Busy => "busy",
                Kind::Nozzle => "nozzle",
                Kind::Bed => "bed",
                Kind::Filament => "filament",
            })
            .collect()
    }

    fn status(state: &str) -> PrinterStatus {
        PrinterStatus {
            gcode_state: Some(state.into()),
            ..Default::default()
        }
    }

    #[test]
    fn no_data_means_no_advice() {
        // Нічого не відомо: ані стану, ані метаданих — порад нема.
        assert!(preflight(&inputs()).is_empty());
        // Стан вільний (IDLE) і все сходиться — теж порад нема.
        let idle = PrinterStatus {
            gcode_state: Some("IDLE".into()),
            vt_tray: Some(cloud::Tray {
                tray_type: Some("PLA".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let sliced_types = types(&["PLA"]);
        let mut i = inputs();
        i.status = Some(&idle);
        i.sliced_nozzle = Some("0.4");
        i.selected_nozzle = Some("0.4");
        i.filament_types = &sliced_types;
        assert!(preflight(&i).is_empty());
    }

    #[test]
    fn running_printer_advises_about_no_queue() {
        let s = PrinterStatus {
            gcode_state: Some("RUNNING".into()),
            subtask_name: Some("DoorD".into()),
            mc_remaining_time: Some(83.),
            ..Default::default()
        };
        let mut i = inputs();
        i.status = Some(&s);
        let out = preflight(&i);
        assert_eq!(kinds(&out), ["busy"]);
        let text = &out[0].text;
        assert!(text.contains("DoorD"), "{text}");
        assert!(text.contains("1 год 23 хв"), "{text}");
        // Без назви і часу — порада та сама, лише без подробиць.
        let bare = PrinterStatus { gcode_state: Some("RUNNING".into()), ..Default::default() };
        i.status = Some(&bare);
        let text = preflight(&i).remove(0).text;
        assert!(text.contains("друкує"), "{text}");
        assert!(!text.contains("«"), "{text}");
    }

    #[test]
    fn paused_preparing_and_slicing_are_busy_idle_and_finish_are_not() {
        for state in ["PAUSE", "PREPARE", "SLICING"] {
            let s = status(state);
            let mut i = inputs();
            i.status = Some(&s);
            let out = preflight(&i);
            assert_eq!(kinds(&out), ["busy"], "{state}");
        }
        for state in ["IDLE", "FINISH", "INIT"] {
            let s = status(state);
            let mut i = inputs();
            i.status = Some(&s);
            assert!(preflight(&i).is_empty(), "{state}");
        }
        // Стану нема зовсім — мовчить (сумнів → мовчати).
        assert!(preflight(&inputs()).is_empty());
    }

    #[test]
    fn failed_printer_or_print_error_advises_to_check() {
        let failed = status("FAILED");
        let mut i = inputs();
        i.status = Some(&failed);
        let out = preflight(&i);
        assert_eq!(kinds(&out), ["busy"]);
        assert!(out[0].text.contains("помилку"), "{}", out[0].text);
        // Помилка з кодом у будь-якому стані — та сама порада.
        let errored = PrinterStatus {
            gcode_state: Some("RUNNING".into()),
            print_error: Some(137),
            ..Default::default()
        };
        i.status = Some(&errored);
        let out = preflight(&i);
        assert_eq!(kinds(&out), ["busy"]);
        assert!(out[0].text.contains("помилку"), "{}", out[0].text);
        // print_error == 0 — не помилка.
        let running = PrinterStatus {
            gcode_state: Some("RUNNING".into()),
            print_error: Some(0),
            ..Default::default()
        };
        i.status = Some(&running);
        let out = preflight(&i);
        assert_eq!(kinds(&out), ["busy"]);
        assert!(!out[0].text.contains("помилку"), "{}", out[0].text);
    }

    #[test]
    fn nozzle_mismatch_needs_both_sides_known() {
        let mut i = inputs();
        i.sliced_nozzle = Some("0.4");
        assert!(preflight(&i).is_empty(), "вибране сопло невідоме");
        i.selected_nozzle = Some("0.4");
        assert!(preflight(&i).is_empty(), "однакові сопла");
        i.selected_nozzle = Some("0.40");
        assert!(preflight(&i).is_empty(), "0.4 і 0.40 — одне сопло");
        i.selected_nozzle = Some("0.6");
        let out = preflight(&i);
        assert_eq!(kinds(&out), ["nozzle"]);
        assert!(out[0].text.contains("0,4"), "{}", out[0].text);
        assert!(out[0].text.contains("0,6"), "{}", out[0].text);
        // Багато сопел у рядку — береться перше.
        i.sliced_nozzle = Some("0.4;0.6");
        assert_eq!(kinds(&preflight(&i)), ["nozzle"]);
    }

    /// Усі поєднання порад: одна лишається рядком, від двох — блок з усіма фактами, де «наріжте
    /// заново» сказано один раз, а зайнятий принтер стоїть окремо.
    #[test]
    fn several_file_advices_make_one_block_without_losing_facts() {
        let petg = types(&["PETG"]);
        for bits in 0..64u32 {
            let on = |bit: u32| bits & (1 << bit) != 0;
            let (busy, nozzle, bed, hot, spool, ams) = (on(0), on(1), on(2), on(3), on(4), on(5));
            if spool && ams {
                continue;
            }
            let pla = || Some(cloud::Tray { tray_type: Some("PLA".into()), ..Default::default() });
            let s = PrinterStatus {
                gcode_state: Some(if busy { "RUNNING" } else { "IDLE" }.into()),
                vt_tray: spool.then(pla).flatten(),
                ams: ams.then(|| cloud::AmsStatus {
                    units: vec![cloud::AmsUnit { trays: pla().into_iter().collect(), ..Default::default() }],
                    ..Default::default()
                }),
                ..Default::default()
            };
            let mut i = inputs();
            i.status = Some(&s);
            i.filament_types = &petg;
            i.sliced_nozzle = Some("0.6");
            i.selected_nozzle = Some(if nozzle { "0.4" } else { "0.6" });
            i.sliced_bed = "cool_plate";
            i.selected_bed = if bed { "textured_plate" } else { "cool_plate" };
            i.bed_temp = Some(if hot { 65. } else { 35. });
            let out = preflight(&i);
            let count = [nozzle, bed, hot, spool || ams].into_iter().filter(|x| *x).count();
            assert_eq!(out.len(), count + usize::from(busy), "{bits:b}");
            assert_eq!(out.iter().filter(|a| a.row.is_none()).count(), usize::from(busy), "{bits:b}");
            let rows = block(&out);
            assert_eq!(rows.len(), if count > 1 { count } else { 0 }, "{bits:b}");
            if rows.is_empty() {
                continue;
            }
            let text = rows
                .iter()
                .map(|r| format!("{}: {} {}", r.label, r.fact, r.also.unwrap_or_default()))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(!text.contains("наріжте"), "{text}");
            for (shown, facts) in [
                (nozzle, vec!["у файлі 0,6 мм", "у програмі вибрано 0,4 мм"]),
                (bed, vec!["у файлі Cool Plate", "у програмі вибрано Textured PEI Plate"]),
                (hot, vec!["до 65 °C", "забагато для Cool Plate"]),
                (spool, vec!["у файлі PETG", "на зовнішній котушці — PLA", "замінити й саму котушку"]),
                (ams, vec!["у файлі PETG", "в AMS — PLA", "не з AMS", "Перевірте, який філамент"]),
            ] {
                for fact in facts {
                    assert!(!shown || text.contains(fact), "{fact}: {text}");
                }
            }
        }
        assert!(FIX.contains("встановлено на принтері") && FIX.contains("наріжте модель заново"));
    }

    #[test]
    fn nozzle_advice_yields_to_the_model_mismatch_note() {
        // Інша модель принтера — діалог уже показує своє попередження і блокує
        // прямі маршрути; порада про сопло лише дублювала б його.
        let mut i = inputs();
        i.printer_model = "N7";
        i.sliced_nozzle = Some("0.4");
        i.selected_nozzle = Some("0.6");
        assert!(preflight(&i).is_empty());
    }

    #[test]
    fn bed_type_mismatch_advises_to_reslice() {
        let mut i = inputs();
        i.selected_bed = "cool_plate";
        let out = preflight(&i);
        assert_eq!(kinds(&out), ["bed"]);
        assert!(out[0].text.contains("Textured PEI Plate"), "{}", out[0].text);
        assert!(out[0].text.contains("Cool Plate"), "{}", out[0].text);
        // Регістр коду не має значення.
        i.sliced_bed = "TEXTURED_PLATE";
        assert_eq!(kinds(&preflight(&i)), ["bed"]);
        i.sliced_bed = "";
        assert!(preflight(&i).is_empty(), "тип нарізки невідомий");
    }

    #[test]
    fn hot_slicing_on_a_cool_plate_advises_about_the_plate() {
        let mut i = inputs();
        // Типи столу сходяться — ізольована лише порада про температуру.
        i.sliced_bed = "cool_plate";
        i.selected_bed = "cool_plate";
        assert!(preflight(&i).is_empty(), "температури нема — мовчить");
        i.bed_temp = Some(45.);
        assert!(preflight(&i).is_empty(), "45 °C — ще прийнятно для поради");
        i.bed_temp = Some(65.);
        let out = preflight(&i);
        assert_eq!(kinds(&out), ["bed"]);
        assert!(out[0].text.contains("65 °C"), "{}", out[0].text);
        assert!(out[0].text.contains("Cool Plate"), "{}", out[0].text);
        // Інші пластини — без поради про температуру: меж для них не знаємо.
        i.sliced_bed = "textured_plate";
        i.selected_bed = "textured_plate";
        assert!(preflight(&i).is_empty());
        i.sliced_bed = "textured_cool_plate";
        i.selected_bed = "textured_cool_plate";
        assert_eq!(kinds(&preflight(&i)), ["bed"]);
    }

    #[test]
    fn external_spool_of_another_material_advises_to_swap() {
        let spool = |t: &str| PrinterStatus {
            gcode_state: Some("IDLE".into()),
            vt_tray: Some(cloud::Tray {
                tray_type: Some(t.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let petg = spool("PETG");
        let mut i = inputs();
        i.status = Some(&petg);
        let sliced_types = types(&["PLA"]);
        i.filament_types = &sliced_types;
        let out = preflight(&i);
        assert_eq!(kinds(&out), ["filament"]);
        assert!(out[0].text.contains("PLA"), "{}", out[0].text);
        assert!(out[0].text.contains("PETG"), "{}", out[0].text);
        // Той самий матеріал — без поради; PLA-HF і «pla» — той самий PLA.
        for sliced in ["PETG", "PLA-HF", "pla"] {
            let sliced_types = types(&[sliced]);
            let i = Inputs { filament_types: &sliced_types, ..inputs() };
            assert!(preflight(&i).is_empty(), "{sliced}");
        }
        // PC і PCTG — різні матеріали.
        let pctg = spool("PCTG");
        let sliced_types = types(&["PC"]);
        let i = Inputs {
            status: Some(&pctg),
            filament_types: &sliced_types,
            ..inputs()
        };
        assert_eq!(kinds(&preflight(&i)), ["filament"]);
        // Котушка без матеріалу («unknown», порожньо, «-») — відомого нема, мовчить.
        for t in ["unknown", "", "-"] {
            let unknown = spool(t);
            let sliced_types = types(&["PLA"]);
            let i = Inputs {
                status: Some(&unknown),
                filament_types: &sliced_types,
                ..inputs()
            };
            assert!(preflight(&i).is_empty(), "{t}");
        }
    }

    #[test]
    fn ams_slots_of_other_materials_advise_to_check() {
        let ams = PrinterStatus {
            gcode_state: Some("IDLE".into()),
            ams: Some(cloud::AmsStatus {
                units: vec![cloud::AmsUnit {
                    trays: vec![
                        cloud::Tray { tray_type: Some("PETG".into()), ..Default::default() },
                        cloud::Tray { tray_type: Some("unknown".into()), ..Default::default() },
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut i = inputs();
        i.status = Some(&ams);
        let sliced_types = types(&["PLA"]);
        i.filament_types = &sliced_types;
        let out = preflight(&i);
        assert_eq!(kinds(&out), ["filament"]);
        assert!(out[0].text.contains("AMS"), "{}", out[0].text);
        assert!(out[0].text.contains("PETG"), "{}", out[0].text);
        // Слот із тим самим матеріалом — без поради.
        let sliced_types = types(&["PETG"]);
        i.filament_types = &sliced_types;
        assert!(preflight(&i).is_empty());
        // Зовнішня котушка відома — вирішальна вона, а не AMS.
        let mut with_spool = ams.clone();
        with_spool.vt_tray = Some(cloud::Tray {
            tray_type: Some("PLA".into()),
            ..Default::default()
        });
        i.status = Some(&with_spool);
        let sliced_types = types(&["PLA"]);
        i.filament_types = &sliced_types;
        assert!(preflight(&i).is_empty());
    }

    #[test]
    fn several_advises_come_together() {
        // Зайнятий принтер, інше сопло, інший стіл, інший філамент — усе разом.
        let s = PrinterStatus {
            gcode_state: Some("RUNNING".into()),
            subtask_name: Some("DoorD".into()),
            vt_tray: Some(cloud::Tray {
                tray_type: Some("PETG".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let sliced_types = types(&["PLA"]);
        let mut i = inputs();
        i.status = Some(&s);
        i.sliced_nozzle = Some("0.4");
        i.selected_nozzle = Some("0.6");
        // Cool Plate у нарізці проти вибраного Textured PEI, до того ж 70 °C — обидві
        // поради про стіл: і тип, і температура.
        i.sliced_bed = "cool_plate";
        i.selected_bed = "textured_plate";
        i.bed_temp = Some(70.);
        i.filament_types = &sliced_types;
        let advice = preflight(&i);
        assert_eq!(kinds(&advice), ["busy", "nozzle", "bed", "bed", "filament"]);
        assert!(advice.iter().all(|a| !a.text.contains("не заблоковано")));
    }
}
