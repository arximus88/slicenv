//! Блок «Принтер» на «Підготовці», як в OrcaSlicer: три компактні контроли замість одного
//! довгого списку профілів — модель (з фото), сопло (діаметр) і стіл (з мініатюрою).
//!
//! Усередині вибір лишається профілем принтера (`Selection.machine`): модель + сопло — лише
//! інший спосіб його показати. Профілі, що на «модель + сопло» не розкладаються (власні
//! профілі людини, без `printer_model`, з однаковим варіантом у кількох), стоять у списку
//! моделей окремими пунктами, а контрол сопла для них неактивний.

use std::{collections::HashSet, sync::Arc};

use gpui::{Context, SharedString};
use slicer::{PrinterCatalog, PrinterModel};

use crate::{
    ui::IconName,
    widgets::{DropdownEvent, Thumb},
    workspace::Workspace,
};

/// Пункт списку моделей.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineEntry {
    /// Модель з її соплами: індекс у `PrinterCatalog::models`.
    Model(usize),
    /// Окремий профіль; `model` — модель, якщо відома (для фото).
    Profile { name: String, model: Option<usize> },
}

/// Пункти списку моделей з видимих профілів (`visible_machines`): моделі в порядку каталогу
/// (Bambu Lab першим), одразу за моделлю — її профілі, що не стали соплами, наприкінці —
/// профілі без моделі. Модель видно, якщо видно хоч одне її сопло. Каталогу ще немає — усі
/// профілі окремими пунктами, як раніше.
pub fn machine_entries(visible: &[String], catalog: Option<&PrinterCatalog>) -> Vec<MachineEntry> {
    let Some(catalog) = catalog else {
        return visible
            .iter()
            .map(|name| MachineEntry::Profile { name: name.clone(), model: None })
            .collect();
    };
    let shown: HashSet<&str> = visible.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    for (index, model) in catalog.models.iter().enumerate() {
        if model.nozzles.iter().any(|n| shown.contains(n.machine.as_str())) {
            out.push(MachineEntry::Model(index));
        }
        for name in &model.machines {
            if shown.contains(name.as_str()) && !model.nozzles.iter().any(|n| &n.machine == name) {
                out.push(MachineEntry::Profile { name: name.clone(), model: Some(index) });
            }
        }
    }
    out.extend(
        visible
            .iter()
            .filter(|name| catalog.model_of(name).is_none())
            .map(|name| MachineEntry::Profile { name: name.clone(), model: None }),
    );
    out
}

/// Пункт, яким показано профіль `machine`.
pub fn entry_of(entries: &[MachineEntry], catalog: Option<&PrinterCatalog>, machine: &str) -> Option<usize> {
    entries.iter().position(|e| match e {
        MachineEntry::Model(i) => catalog
            .and_then(|c| c.models.get(*i))
            .is_some_and(|m| m.nozzles.iter().any(|n| n.machine == machine)),
        MachineEntry::Profile { name, .. } => name == machine,
    })
}

/// Варіант сопла профілю, якщо профіль — сопло своєї моделі.
pub fn variant_of<'a>(catalog: &'a PrinterCatalog, machine: &str) -> Option<&'a str> {
    catalog
        .model_of(machine)?
        .nozzles
        .iter()
        .find(|n| n.machine == machine)
        .map(|n| n.variant.as_str())
}

/// Профіль моделі для сопла `keep` (діаметр попередньої моделі): той самий діаметр, якщо він
/// у моделі є, інакше 0.4, інакше перший.
pub fn nozzle_choice<'a>(model: &'a PrinterModel, keep: Option<&str>) -> Option<&'a str> {
    let by = |v: &str| model.nozzles.iter().find(|n| n.variant == v);
    keep.and_then(by)
        .or_else(|| by("0.4"))
        .or_else(|| model.nozzles.first())
        .map(|n| n.machine.as_str())
}

/// Напис діаметра в компактному списку сопел: «Ø 0,4», «Ø 0.8HF».
pub fn nozzle_label(variant: &str) -> String {
    format!("Ø {}", crate::i18n::decimal(variant))
}

fn cover_thumb(model: Option<&PrinterModel>) -> Thumb {
    match model.and_then(|m| m.cover.clone()) {
        Some(path) => Thumb::Image(path),
        None => Thumb::Icon(IconName::Printer),
    }
}

impl Workspace {
    /// Модель поточного профілю принтера, якщо каталог готовий.
    fn current_model(&self) -> Option<(Arc<PrinterCatalog>, usize)> {
        let (_, catalog) = self.printer_catalog.as_ref()?;
        let index = catalog
            .models
            .iter()
            .position(|m| m.machines.contains(&self.selection.machine))?;
        Some((catalog.clone(), index))
    }

    /// Типи столу для поточного принтера й тип, на який замінити вибраний, якщо модель
    /// його не підтримує (`not_support_bed_type`).
    pub(crate) fn bed_types(&self) -> (Vec<String>, Option<String>) {
        let Some(store) = &self.presets else {
            return (slicer::BED_TYPES.iter().map(|s| s.to_string()).collect(), None);
        };
        let unsupported = self
            .current_model()
            .map(|(c, i)| c.models[i].unsupported_beds.clone())
            .unwrap_or_default();
        let types = store.bed_types_for(&unsupported);
        let replace = unsupported
            .contains(&slicer::bed_type_key(&self.selection.bed_type))
            .then(|| types.first().cloned())
            .flatten();
        (types, replace)
    }

    /// Списки моделі, сопла й столу за поточним вибором (сам вибір не чіпається).
    pub(crate) fn sync_printer_controls(&mut self, cx: &mut Context<Self>) {
        let visible: Vec<String> = self.machine_names(cx).into_iter().map(|s| s.to_string()).collect();
        let catalog = self.printer_catalog.as_ref().map(|(_, c)| c.clone());
        let catalog = catalog.as_deref();
        let entries = machine_entries(&visible, catalog);
        let machine = self.selection.machine.clone();
        let model = |i: usize| catalog.and_then(|c| c.models.get(i));
        let (labels, thumbs): (Vec<SharedString>, Vec<Option<Thumb>>) = entries
            .iter()
            .map(|e| match e {
                MachineEntry::Model(i) => {
                    let m = model(*i);
                    (m.map_or_else(String::new, |m| m.model.clone()).into(), Some(cover_thumb(m)))
                }
                MachineEntry::Profile { name, model: m } => {
                    (name.clone().into(), Some(cover_thumb(m.and_then(model))))
                }
            })
            .unzip();
        // Власні профілі людини («Створити принтер», «Зберегти як…») — легка позначка в рядку.
        let own: SharedString = crate::i18n::tr("власний").into();
        let notes: Vec<Option<SharedString>> = entries
            .iter()
            .map(|e| match e {
                MachineEntry::Profile { name, .. } => self
                    .presets
                    .as_ref()
                    .and_then(|s| s.get(slicer::Kind::Machine, name))
                    .filter(|p| !p.is_system())
                    .map(|_| own.clone()),
                MachineEntry::Model(_) => None,
            })
            .collect();
        let selected = entry_of(&entries, catalog, &machine);
        if !labels.is_empty() {
            self.machine_select.update(cx, |state, cx| {
                state.set_items(labels, cx);
                state.set_thumbs(thumbs, cx);
                state.set_notes(notes, cx);
                state.set_selected_index(selected, cx);
            });
        }

        // Сопла моделі поточного профілю; окремий профіль — один неактивний пункт.
        let nozzles: Vec<(String, String)> = match selected.and_then(|i| entries.get(i)) {
            Some(MachineEntry::Model(i)) => model(*i)
                .map(|m| m.nozzles.iter().map(|n| (n.variant.clone(), n.machine.clone())).collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let current = nozzles.iter().position(|(_, m)| *m == machine);
        let labels: Vec<SharedString> = if nozzles.is_empty() {
            // Власний чи окремий профіль: вибору немає, але діаметр видно з самого профілю
            // (той самий `nozzle_diameter` отримує рушій під час нарізки).
            let variant = self
                .presets
                .as_ref()
                .and_then(|s| s.flatten(slicer::Kind::Machine, &machine).ok())
                .and_then(|config| crate::create_printer::nozzle_variant(&config));
            vec![variant.map_or_else(|| "—".to_string(), |v| nozzle_label(&v)).into()]
        } else {
            nozzles.iter().map(|(v, _)| nozzle_label(v).into()).collect()
        };
        let single = nozzles.len() <= 1;
        self.nozzle_machines = nozzles.into_iter().map(|(_, m)| m).collect();
        self.machine_entries = entries;
        self.nozzle_select.update(cx, |state, cx| {
            state.set_items(labels, cx);
            state.set_selected_index(Some(current.unwrap_or(0)), cx);
            state.set_disabled(single, cx);
        });

        // Стіл: типи, які підтримує модель, з мініатюрами з рушія або власними позначками.
        let (mut beds, _) = self.bed_types();
        if !beds.contains(&self.selection.bed_type) {
            beds.push(self.selection.bed_type.clone());
        }
        let thumbs = beds
            .iter()
            .map(|t| {
                let image = self.presets.as_ref().and_then(|s| s.bed_image(t));
                Some(image.map_or_else(|| Thumb::Bed(t.clone()), Thumb::Image))
            })
            .collect();
        let index = beds.iter().position(|t| *t == self.selection.bed_type);
        let beds: Vec<SharedString> = beds.into_iter().map(SharedString::from).collect();
        self.bed_select.update(cx, |state, cx| {
            state.set_items(beds, cx);
            state.set_thumbs(thumbs, cx);
            state.set_selected_index(index, cx);
        });
    }

    /// Профіль за вибраним пунктом списку моделей: для моделі — сопло того самого діаметра,
    /// що й зараз (інакше 0.4, інакше перше).
    pub(crate) fn machine_for_entry(&self, index: usize) -> Option<String> {
        let catalog = self.printer_catalog.as_ref().map(|(_, c)| c.as_ref());
        match self.machine_entries.get(index)? {
            MachineEntry::Profile { name, .. } => Some(name.clone()),
            MachineEntry::Model(i) => {
                let catalog = catalog?;
                let keep = variant_of(catalog, &self.selection.machine);
                nozzle_choice(catalog.models.get(*i)?, keep).map(str::to_owned)
            }
        }
    }

    /// Вибрано пункт у списку моделей або сопел: далі — як вибір профілю принтера.
    pub(crate) fn on_machine_control(
        &mut self,
        machine: Option<String>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        match machine {
            Some(machine) if machine != self.selection.machine => {
                self.on_preset_picked(slicer::Kind::Machine, &DropdownEvent::Confirm(machine.into()), window, cx)
            }
            // Та сама модель чи сопло: повернути напис і вибір, як були.
            _ => self.sync_printer_controls(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::my_printers::{PrinterKey, visible_machines};
    use slicer::Nozzle;

    fn model(vendor: &str, name: &str, nozzles: &[(&str, &str)], extra: &[&str]) -> PrinterModel {
        let nozzles: Vec<Nozzle> =
            nozzles.iter().map(|(v, m)| Nozzle { variant: v.to_string(), machine: m.to_string() }).collect();
        let mut machines: Vec<String> = nozzles.iter().map(|n| n.machine.clone()).collect();
        machines.extend(extra.iter().map(|s| s.to_string()));
        PrinterModel { vendor: vendor.into(), model: name.into(), machines, nozzles, ..Default::default() }
    }

    fn catalog() -> PrinterCatalog {
        PrinterCatalog::from_models(vec![
            model(
                "BBL",
                "Bambu Lab A1",
                &[("0.2", "A1 0.2"), ("0.4", "A1 0.4"), ("0.6", "A1 0.6"), ("0.8", "A1 0.8")],
                &["A1 0.4 - my copy"],
            ),
            model("BBL", "Bambu Lab P1S", &[("0.4", "P1S 0.4"), ("0.6", "P1S 0.6")], &[]),
            model("Creality", "Creality Ender-3 V2", &[("0.4", "Ender 0.4")], &[]),
            // Raise3D: три профілі 0.4 — жоден не сопло.
            model("Raise3D", "Raise3D Pro3", &[], &["Pro3 Left", "Pro3 Right"]),
        ])
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn all() -> Vec<String> {
        let mut out: Vec<String> = catalog().models.iter().flat_map(|m| m.machines.clone()).collect();
        out.push("Loose custom".into());
        out
    }

    #[test]
    fn profiles_fold_into_models_and_back() {
        let c = catalog();
        let entries = machine_entries(&all(), Some(&c));
        assert_eq!(
            entries,
            [
                MachineEntry::Model(0),
                MachineEntry::Profile { name: "A1 0.4 - my copy".into(), model: Some(0) },
                MachineEntry::Model(1),
                MachineEntry::Model(2),
                MachineEntry::Profile { name: "Pro3 Left".into(), model: Some(3) },
                MachineEntry::Profile { name: "Pro3 Right".into(), model: Some(3) },
                MachineEntry::Profile { name: "Loose custom".into(), model: None },
            ]
        );
        // Назад: кожен профіль знаходить свій пункт, а сопло — свій діаметр.
        assert_eq!(entry_of(&entries, Some(&c), "A1 0.6"), Some(0));
        assert_eq!(entry_of(&entries, Some(&c), "P1S 0.4"), Some(2));
        assert_eq!(entry_of(&entries, Some(&c), "A1 0.4 - my copy"), Some(1));
        assert_eq!(entry_of(&entries, Some(&c), "Loose custom"), Some(6));
        assert_eq!(variant_of(&c, "A1 0.6"), Some("0.6"));
        assert_eq!(variant_of(&c, "A1 0.4 - my copy"), None);
        assert_eq!(variant_of(&c, "Loose custom"), None);
    }

    #[test]
    fn without_catalog_every_profile_is_its_own_entry() {
        let entries = machine_entries(&names(&["A1 0.4", "X"]), None);
        assert_eq!(entries.len(), 2);
        assert_eq!(entry_of(&entries, None, "X"), Some(1));
    }

    #[test]
    fn model_change_keeps_diameter_else_standard_else_first() {
        let c = catalog();
        let p1s = &c.models[1];
        assert_eq!(nozzle_choice(p1s, Some("0.6")), Some("P1S 0.6"));
        // 0.2 у P1S немає — стандартне 0.4.
        assert_eq!(nozzle_choice(p1s, Some("0.2")), Some("P1S 0.4"));
        assert_eq!(nozzle_choice(p1s, None), Some("P1S 0.4"));
        let odd = model("X", "X", &[("0.25", "X 0.25"), ("0.6", "X 0.6")], &[]);
        assert_eq!(nozzle_choice(&odd, Some("0.8")), Some("X 0.25"));
        assert_eq!(nozzle_choice(&c.models[3], Some("0.4")), None);
        assert_eq!(nozzle_label("0.8HF"), "Ø 0.8HF");
    }

    #[test]
    fn my_printers_filter_works_on_models() {
        let c = catalog();
        let chosen = [PrinterKey { vendor: "BBL".into(), model: "Bambu Lab P1S".into() }];
        // Поточний профіль — сопло A1, якого серед «Моїх принтерів» немає: модель A1 видно,
        // але лише вона, без копії людини й без інших моделей.
        let visible = visible_machines(all(), Some(&c), &chosen, &["A1 0.2"]);
        let entries = machine_entries(&visible, Some(&c));
        assert_eq!(
            entries,
            [
                MachineEntry::Model(0),
                MachineEntry::Model(1),
                MachineEntry::Profile { name: "Loose custom".into(), model: None },
            ]
        );
        // Порожній перелік — усі моделі.
        let everything = machine_entries(&visible_machines(all(), Some(&c), &[], &[]), Some(&c));
        assert_eq!(everything.len(), 7);
    }
}
