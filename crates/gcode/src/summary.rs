//! Підсумок проєкту по всіх пластинах: філамент по слотах, час друку й ненарізані
//! пластини — одна таблиця для панелі «Перегляду», MCP `project_summary` і тексту
//! «Копіювати».
//!
//! Числа ті самі, що в «Загальній оцінці» однієї пластини ([`crate::report`]): час —
//! з результату нарізки рушія, філамент по слотах — [`ToolRow`] з розбору G-code.
//! Пластини без чинної нарізки у суми не входять і перелічені явно.

use crate::report::ToolRow;

/// Нарізана пластина у підсумку: час — з результату нарізки, філамент — з G-code.
#[derive(Clone, Debug, PartialEq)]
pub struct SlicedPlate {
    pub plate: u32,
    /// Час друку пластини, с.
    pub time_s: f32,
    /// Філамент по слотах; `None` — ще обчислюється, у суми філаменту не входить.
    pub tools: Option<Vec<ToolRow>>,
}

impl SlicedPlate {
    /// Вага філаменту пластини, г; `None` — ще обчислюється або невідома для слота.
    pub fn total_g(&self) -> Option<f64> {
        self.tools.as_ref()?.iter().map(|t| t.g).sum::<Option<f64>>().map(|v| v + 0.0)
    }

    /// Вартість філаменту пластини; `None` — ще обчислюється або невідома для слота.
    pub fn cost(&self) -> Option<f64> {
        self.tools.as_ref()?.iter().map(|t| t.cost).sum::<Option<f64>>().map(|v| v + 0.0)
    }
}

/// Зведення по всіх пластинах проєкту.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectSummary {
    /// Нарізані пластини за зростанням номера.
    pub plates: Vec<SlicedPlate>,
    /// Філамент по слотах: суми нарізаних пластин. Порожні, доки філамент якоїсь
    /// пластини ще обчислюється (`filament_pending`), щоб не показати часткову суму.
    pub tools: Vec<ToolRow>,
    /// Час друку всіх нарізаних, с.
    pub time_s: f32,
    /// Філамент якоїсь пластини ще обчислюється: суми по слотах недоступні.
    pub filament_pending: bool,
    /// Номери пластин без чинної нарізки (не входять у суми), за зростанням.
    pub unsliced: Vec<u32>,
}

impl ProjectSummary {
    /// Сумарна вага філаменту, г; `None` — невідома хоча б для одного слота.
    pub fn total_g(&self) -> Option<f64> {
        self.tools.iter().map(|t| t.g).sum::<Option<f64>>().map(|v| v + 0.0)
    }

    /// Сумарна вартість; `None` — невідома хоча б для одного слота.
    pub fn cost(&self) -> Option<f64> {
        self.tools.iter().map(|t| t.cost).sum::<Option<f64>>().map(|v| v + 0.0)
    }
}

/// Зводить нарізані пластини в підсумок проєкту. `unsliced` — пластини без чинної
/// нарізки (не нарізані, застарілі, у черзі): перелічені, але у суми не входять.
pub fn summarize(sliced: &[SlicedPlate], unsliced: &[u32]) -> ProjectSummary {
    let mut plates = sliced.to_vec();
    plates.sort_by_key(|p| p.plate);
    // Сума порожнього переліку в Rust — −0.0; `+ 0.0` прибирає мінус (так само в сумах вище).
    let time_s = plates.iter().map(|p| p.time_s).sum::<f32>() + 0.0;
    let filament_pending = plates.iter().any(|p| p.tools.is_none());
    // Часткова сума вводить в оману: доки філамент якоїсь пластини не обчислено,
    // слотів не показуємо зовсім.
    let mut tools: Vec<ToolRow> = Vec::new();
    if !filament_pending {
        for plate in &plates {
            for row in plate.tools.iter().flatten() {
                match tools.iter_mut().find(|t| t.tool == row.tool) {
                    Some(total) => {
                        total.m += row.m;
                        total.g = total.g.zip(row.g).map(|(a, b)| a + b);
                        total.cost = total.cost.zip(row.cost).map(|(a, b)| a + b);
                    }
                    None => tools.push(row.clone()),
                }
            }
        }
        tools.sort_by_key(|t| t.tool);
    }
    let mut unsliced = unsliced.to_vec();
    unsliced.sort_unstable();
    unsliced.dedup();
    ProjectSummary {
        plates,
        tools,
        time_s,
        filament_pending,
        unsliced,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(tool: u8, m: f64, g: Option<f64>, cost: Option<f64>) -> ToolRow {
        ToolRow { tool, m, g, cost }
    }

    fn plate(number: u32, time_s: f32, tools: Option<Vec<ToolRow>>) -> SlicedPlate {
        SlicedPlate { plate: number, time_s, tools }
    }

    #[test]
    fn sums_slots_across_plates_with_different_slot_counts() {
        // Bambu: одна пластина — один слот. Orca: друга — два слоти.
        let sliced = [
            plate(1, 3600.0, Some(vec![row(0, 12.5, Some(33.2), Some(3.32))])),
            plate(
                2,
                7200.0,
                Some(vec![row(0, 8.0, Some(21.0), Some(2.10)), row(1, 4.0, Some(10.5), Some(1.05))]),
            ),
        ];
        let summary = summarize(&sliced, &[3]);
        assert_eq!(summary.time_s, 10800.0);
        assert!(!summary.filament_pending);
        assert_eq!(summary.plates.len(), 2);
        assert_eq!(summary.tools.len(), 2);
        assert!((summary.tools[0].m - 20.5).abs() < 1e-9);
        assert!((summary.tools[0].g.unwrap() - 54.2).abs() < 1e-9);
        assert!((summary.tools[0].cost.unwrap() - 5.42).abs() < 1e-9);
        assert!((summary.tools[1].m - 4.0).abs() < 1e-9);
        assert_eq!(summary.unsliced, [3]);
        assert!((summary.total_g().unwrap() - 64.7).abs() < 1e-9);
        assert!((summary.cost().unwrap() - 6.47).abs() < 1e-9);
    }

    #[test]
    fn an_empty_project_has_no_negative_zeros() {
        let summary = summarize(&[], &[1]);
        assert!(summary.time_s.is_sign_positive());
        assert!(summary.cost().unwrap().is_sign_positive() && summary.total_g().unwrap().is_sign_positive());
        let empty = plate(1, 0.0, Some(Vec::new()));
        assert!(empty.cost().unwrap().is_sign_positive() && empty.total_g().unwrap().is_sign_positive());
    }

    #[test]
    fn unsliced_plates_are_listed_sorted_but_not_summed() {
        let summary = summarize(&[plate(2, 60.0, Some(vec![row(0, 1.0, None, None)]))], &[5, 3, 3]);
        assert_eq!(summary.unsliced, [3, 5]);
        assert_eq!(summary.time_s, 60.0);
        assert_eq!(summary.tools.len(), 1);
    }

    #[test]
    fn pending_plate_keeps_time_but_hides_filament_sums() {
        let summary = summarize(
            &[plate(1, 100.0, Some(vec![row(0, 5.0, Some(1.0), None)])), plate(2, 50.0, None)],
            &[],
        );
        assert!(summary.filament_pending);
        assert!(summary.tools.is_empty());
        // Час відомий з результату нарізки — сумується і з пластини без філаменту.
        assert_eq!(summary.time_s, 150.0);
        assert!(summary.unsliced.is_empty());
        assert_eq!(summary.plates[1].total_g(), None);
    }

    #[test]
    fn unknown_grams_or_cost_of_any_slot_make_totals_unknown() {
        // Orca без густини в конфігу: метри є, грамів нема; Bambu-шапка дає і вагу.
        let summary = summarize(
            &[
                plate(1, 10.0, Some(vec![row(0, 7.0, None, None)])),
                plate(2, 20.0, Some(vec![row(0, 3.0, Some(8.0), Some(0.8))])),
            ],
            &[],
        );
        assert_eq!(summary.tools.len(), 1);
        assert!((summary.tools[0].m - 10.0).abs() < 1e-9);
        assert_eq!(summary.tools[0].g, None);
        assert_eq!(summary.cost(), None);
    }

    #[test]
    fn empty_project_and_unsorted_plates() {
        let empty = summarize(&[], &[2, 1]);
        assert_eq!(empty, ProjectSummary { unsliced: vec![1, 2], ..Default::default() });
        let unsorted = summarize(&[plate(3, 1.0, Some(vec![])), plate(1, 2.0, Some(vec![]))], &[]);
        assert_eq!(
            unsorted.plates.iter().map(|p| p.plate).collect::<Vec<_>>(),
            [1, 3]
        );
        // Порожній список слотів — відомий результат (пластина без філаменту), не очікування.
        assert!(!unsorted.filament_pending);
        assert_eq!(unsorted.time_s, 3.0);
        assert_eq!(unsorted.plates[0].total_g(), Some(0.0));
    }
}
