//! Нарізка власним рушієм Slicenv у вікні: чого він не вміє для показаної пластини, каже смуга
//! під сценою й список зауважень ще до «Нарізати». Самі перевірки — `slicer::own_engine::review`.
use std::sync::Arc;

use gpui::{Context, Task};
use slicer::own_engine::{Limit, Program};

use crate::{plate_strip::SliceStamp, workspace::Workspace};

/// Відповідь перевірки й стан, для якого її отримано.
#[derive(Default)]
pub(crate) struct OwnReview {
    done: Option<(u32, SliceStamp, Arc<[Limit]>)>,
    task: Option<Task<()>>,
}

/// Рушій з менеджера за родиною пакета.
pub(crate) fn kind_of(family: &str) -> slicer::EngineKind {
    slicer::EngineKind::from_name(family).unwrap_or(slicer::EngineKind::Bambu)
}

/// Обмеження словами: речення й, якщо є, назви параметрів.
pub(crate) fn limit_text(schema: &settings::Schema, text: &str, keys: &[String]) -> String {
    let text = crate::i18n::tr_rendered(text);
    if keys.is_empty() {
        return text;
    }
    // Однакові назви (той самий підпис у двох параметрів) — один раз.
    let mut names: Vec<String> = Vec::new();
    for key in keys {
        let name = crate::engines::option_label(schema, key);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    crate::tr_format!("{text} Параметри: {names}.", text = text, names = names.join(", "))
}

impl Workspace {
    pub(crate) fn on_own_engine(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| e.kind == slicer::EngineKind::Slicenv)
    }

    /// Котрою програмою власного рушія нарізається; `None` — рушій інший.
    pub(crate) fn own_program(&self) -> Option<Program> {
        self.engine.as_ref().filter(|_| self.on_own_engine()).map(|e| Program::of(&e.path))
    }

    /// Обмеження показаної пластини; порожньо — рушій інший, перевірка ще триває або обмежень немає.
    pub(crate) fn own_limits(&self) -> Arc<[Limit]> {
        let known = self.own_review.done.as_ref().filter(|(plate, stamp, _)| {
            self.on_own_engine() && self.plate_to_slice() == Some(*plate) && self.slice_stamp(*plate) == *stamp
        });
        known.map(|(.., limits)| limits.clone()).unwrap_or_default()
    }

    /// Чому показану пластину цим рушієм нарізати не можна.
    pub(crate) fn own_stop(&self) -> Option<String> {
        let limits = self.own_limits();
        limits.iter().find(|l| l.stops).map(|l| limit_text(self.settings_schema, &l.text, &l.keys))
    }

    /// Перевіряє показану пластину у фоні, коли вона, налаштування чи рушій змінилися.
    pub(crate) fn ensure_own_review(&mut self, cx: &mut Context<Self>) {
        if !self.on_own_engine() || self.own_review.task.is_some() || self.slicing() || self.engine_loading || self.mid_gesture() {
            return;
        }
        let Some(plate) = self.plate_to_slice().filter(|n| self.project.is_some() && self.plate_no_work(*n).is_none()) else {
            return;
        };
        let stamp = self.slice_stamp(plate);
        if self.own_review.done.as_ref().is_some_and(|(n, known, _)| *n == plate && *known == stamp) {
            return;
        }
        let (Some(store), Some(engine)) = (self.presets.clone(), self.engine.clone()) else { return };
        let work = self.own_review_work(plate, store, engine, self.selection.clone());
        // Штамп бачить сітки за адресою: клон не дає змінити їх на місці.
        let pinned = self.project.clone();
        self.own_review.task = Some(cx.spawn(async move |this, cx| {
            let limits = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| {
                this.own_review.task = None;
                // Помилка перевірки нічого не дозволяє: нарізка перевіряє те саме ще раз.
                let limits = limits.unwrap_or_else(|e| {
                    eprintln!("[slice] перевірка для рушія Slicenv: {e:#}");
                    Vec::new()
                });
                this.own_review.done = Some((plate, stamp, limits.into()));
                drop(pinned);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Перевірка пластини рушієм `engine` з профілями `selection` — для фонового потоку.
    pub(crate) fn own_review_work(
        &self,
        plate: u32,
        store: Arc<slicer::PresetStore>,
        engine: slicer::Engine,
        selection: slicer::Selection,
    ) -> impl FnOnce() -> anyhow::Result<Vec<Limit>> + Send + 'static {
        let overrides = self.preset_overrides();
        let project = self.project.clone().map(|p| self.project_for_write(p));
        move || {
            let Some(project) = project else { return Ok(Vec::new()) };
            slicer::own_engine::review(&engine, &store, &selection, &overrides, &project, plate, &Default::default())
        }
    }
}
