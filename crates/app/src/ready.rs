//! «Готово до друку»: одна смуга під сценою «Підготовки» й «Перегляду».
//!
//! Ліворуч — що вийде («20 хв · 3.7 г · PLA Basic») або єдина перешкода одним реченням, праворуч —
//! одна головна кнопка з наступним кроком: додати модель → нарізати → друкувати. Під час нарізки
//! смуга показує поступ і «Стоп».
//!
//! Власних перевірок тут немає: перешкоди беруться з `plate_checks`, `guard_rails`, стану нарізки
//! й `print_blocker`. Що з кількох перешкод сказати першим, вирішує [`step`] — чиста функція з
//! тестами. Порядок: спершу те, без чого решта не має сенсу (рушій, модель), далі те, через що
//! друк вийде не таким (розмір, край столу, перетин), потім налаштування й стан нарізки.
//!
//! «Друкувати» лише відкриває діалог друку: сам друк починає людина в ньому.
use std::sync::Arc;

use gpui::{AnyElement, Context, FontWeight, SharedString, Stateful, Window, div, prelude::*, px};
use crate::ui::Raised as _;
use crate::ui::Tooltip;
use mcp::plate_fit::NoWork;
use project::Instability;
use settings::guard::{Issue, Severity};

use crate::{
    jobs::JobKind,
    plate_checks::Problem,
    plate_strip::PlateStatus,
    theme::zed,
    ui::{self, IconName},
    workspace::{Page, SliceState, Workspace},
};

/// Рушій нарізки з погляду наступного кроку.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EngineIs {
    Ready,
    /// Завантажуються профілі.
    Loading,
    Installing,
    Missing,
}

/// Нарізка показаної пластини.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SliceIs {
    None,
    Stale,
    Failed,
    Fresh,
}

/// Друк готового файлу.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrintIs {
    Ready,
    /// Файл уже надсилається або ще переписується.
    Busy,
    /// Вибраний принтер не готовий прийняти файл (`Workspace::print_blocker`).
    Refused,
}

/// Усе, від чого залежить, що каже смуга.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Inputs {
    /// На екрані готовий G-code з файлу, а не пластина проєкту.
    pub foreign: bool,
    /// Це пластина готового `.gcode.3mf`, яку можна надіслати на друк.
    pub file: bool,
    pub slicing: bool,
    pub engine: EngineIs,
    pub no_work: Option<NoWork>,
    pub problem: Option<Problem>,
    /// Є значення, з яким рушій не наріже.
    pub bad_setting: bool,
    /// Власний рушій цієї пластини не наріже.
    pub unsupported: bool,
    pub slice: SliceIs,
    pub print: PrintIs,
}

/// Що каже смуга: стан і єдина головна дія до нього.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Step {
    Foreign,
    Slicing,
    InstallEngine,
    AddModel,
    EnableObjects,
    Installing,
    Fix(Problem),
    Refused,
    Sending,
    Print,
    Loading,
    FixSetting,
    /// Пластину має нарізати інший рушій.
    OtherEngine,
    Failed,
    Reslice,
    Slice,
}

impl Step {
    /// Назва для знімка стану (`ui_state`).
    pub(crate) fn name(self) -> &'static str {
        match self {
            Step::Foreign => "foreign",
            Step::Slicing => "slicing",
            Step::InstallEngine => "install-engine",
            Step::AddModel => "add-model",
            Step::EnableObjects => "enable-objects",
            Step::Installing => "installing",
            Step::Fix(Problem::TooBig { .. }) => "too-big",
            Step::Fix(Problem::Outside { .. }) => "outside",
            Step::Fix(Problem::Overlap { .. }) => "overlap",
            Step::Fix(Problem::Unstable { why: Instability::Tips, .. }) => "tips",
            Step::Fix(Problem::Unstable { why: Instability::Narrow, .. }) => "narrow",
            Step::Refused => "refused",
            Step::Sending => "sending",
            Step::Print => "print",
            Step::Loading => "loading",
            Step::FixSetting => "setting",
            Step::OtherEngine => "other-engine",
            Step::Failed => "failed",
            Step::Reslice => "stale",
            Step::Slice => "slice",
        }
    }
}

/// Найважливіше зараз. Перше правило, що підходить, перемагає.
pub(crate) fn step(i: &Inputs) -> Step {
    // Нарізка йде: змінювати щось — однаково зупинити її.
    if i.slicing {
        return Step::Slicing;
    }
    if i.foreign {
        // Рушій, модель і налаштування проєкту готового файлу не стосуються.
        return match i.print {
            _ if !i.file => Step::Foreign,
            PrintIs::Busy => Step::Sending,
            PrintIs::Refused => Step::Refused,
            PrintIs::Ready => Step::Print,
        };
    }
    // Без рушія немає ні профілів, ні нарізки; встановлюється він довго, тож краще почати одразу.
    if i.engine == EngineIs::Missing {
        return Step::InstallEngine;
    }
    match i.no_work {
        // Модель можна додати й поки рушій встановлюється.
        Some(NoWork::Empty) => return Step::AddModel,
        Some(NoWork::AllDisabled) => return Step::EnableObjects,
        None => {}
    }
    // Те, чого не буде в друку або що надрукується одне в одному, — і після вдалої нарізки:
    // інакше смуга кликала б друкувати зіпсоване.
    // Нестійкість — порада до нарізки; після неї вона є серед зауважень, а друкувати можна.
    let advice = matches!(i.problem, Some(Problem::Unstable { .. })) && i.slice == SliceIs::Fresh;
    if let Some(problem) = i.problem.filter(|_| !advice) {
        return Step::Fix(problem);
    }
    if i.engine == EngineIs::Installing {
        return Step::Installing;
    }
    if i.slice == SliceIs::Fresh {
        return match i.print {
            PrintIs::Busy => Step::Sending,
            PrintIs::Refused => Step::Refused,
            PrintIs::Ready => Step::Print,
        };
    }
    if i.engine == EngineIs::Loading {
        return Step::Loading;
    }
    // Рушій відмовить через це саме значення: причина важливіша за наслідок.
    if i.bad_setting {
        return Step::FixSetting;
    }
    if i.unsupported {
        return Step::OtherEngine;
    }
    match i.slice {
        SliceIs::Failed => Step::Failed,
        SliceIs::Stale => Step::Reslice,
        _ => Step::Slice,
    }
}

/// На друк однією ниткою піде більше, ніж є на звичайній котушці.
fn over_spool(grams: f64, tools: usize) -> bool {
    grams > 1000.0 && tools <= 1
}

type Action = Arc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

fn act(f: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static) -> Action {
    Arc::new(f)
}

/// Кнопка смуги.
struct Button {
    icon: IconName,
    label: String,
    /// Коротший підпис для вузької смуги.
    short: Option<String>,
    tip: String,
    keys: Option<&'static str>,
    /// `None` — неактивна.
    action: Option<Action>,
    /// Наступний крок: залита акцентом.
    primary: bool,
    /// Запускає друк, а не готує до нього.
    go: bool,
}

impl Button {
    fn new(icon: IconName, label: impl Into<String>, action: Action) -> Self {
        let label = label.into();
        Self { icon, tip: label.clone(), label, short: None, keys: None, action: Some(action), primary: true, go: false }
    }

    fn tip(mut self, tip: impl Into<String>) -> Self {
        self.tip = tip.into();
        self
    }

    fn short(mut self, short: impl Into<String>) -> Self {
        self.short = Some(short.into());
        self
    }

    fn keys(mut self, keys: &'static str) -> Self {
        self.keys = Some(keys);
        self
    }

    fn enabled(mut self, on: bool) -> Self {
        if !on {
            self.action = None;
        }
        self
    }

    /// Друк — зелена кнопка, підготовка до нього — синя.
    fn go(mut self) -> Self {
        self.go = true;
        self
    }

    fn quiet(mut self) -> Self {
        self.primary = false;
        self
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    /// Факти: основним кольором.
    Facts,
    /// Очікування чи довідка.
    Quiet,
    Warning,
    Error,
}

struct View {
    tone: Tone,
    text: String,
    /// Довше пояснення в підказці.
    detail: Option<String>,
    button: Button,
    /// Прибрати перешкоду, яку людина вважає навмисною.
    dismiss: Option<Action>,
}

/// Поступ нарізки: відсоток, якщо рушій його вже назвав.
struct Progress {
    percent: Option<u8>,
    seconds: u64,
}

/// «Bambu PLA Basic @BBL A1» → «PLA Basic».
fn filament_name(profile: &str) -> &str {
    let name = slicer::filament_key(profile);
    name.strip_prefix("Bambu ").unwrap_or(name)
}

impl Workspace {
    /// Смуга стоїть під сценою проєкту.
    pub(crate) fn shows_ready_strip(&self) -> bool {
        matches!(self.page, Page::Prepare | Page::Preview)
    }

    fn ready_inputs(&self) -> Inputs {
        let engine = if self.engine_loading {
            EngineIs::Loading
        } else if self.engine_missing() {
            if self.packages.installing() { EngineIs::Installing } else { EngineIs::Missing }
        } else if self.presets.is_none() {
            EngineIs::Loading
        } else {
            EngineIs::Ready
        };
        let no_work = match self.active_plate_number() {
            _ if self.path.is_none() => Some(NoWork::Empty),
            Some(plate) => self.plate_no_work(plate),
            None => None,
        };
        let slice = match (&self.slice_state, self.plate_to_slice().map(|n| self.plate_status(n))) {
            (SliceState::Done(_), _) => SliceIs::Fresh,
            (SliceState::Failed(..), _) => SliceIs::Failed,
            (_, Some(PlateStatus::Stale)) => SliceIs::Stale,
            _ => SliceIs::None,
        };
        let file = self.shown_file().is_some();
        let print = if self.can_send_print() {
            PrintIs::Ready
        } else if self.cloud.sending || (!file && (self.slice_recolouring() || self.engine_loading)) {
            PrintIs::Busy
        } else {
            PrintIs::Refused
        };
        Inputs {
            foreign: self.page == Page::Preview && self.preview.as_ref().is_some_and(|p| p.foreign),
            file,
            // Агент ріже іншу пластину — показана живе своїм життям, про агента каже рядок задач.
            slicing: self.slicing() && !self.agent_slicing_other_plate(),
            engine,
            no_work,
            problem: self.plate_problem(),
            bad_setting: self.guard_issues().iter().any(|i| i.severity == Severity::Error),
            unsupported: self.own_limits().iter().any(|l| l.stops),
            slice,
            print,
        }
    }

    pub(crate) fn ready_step(&self) -> Step {
        step(&self.ready_inputs())
    }

    /// Текст смуги й підпис кнопки — для знімка стану (`ui_state`).
    pub(crate) fn ready_words(&self) -> (String, String, bool) {
        let view = self.ready_view(self.ready_step());
        (view.text, view.button.label, view.button.action.is_some())
    }

    fn slice_progress(&self) -> Option<Progress> {
        let job = self.jobs.get(JobKind::Slice)?;
        Some(Progress {
            percent: job.progress.as_ref().and_then(|p| p()).filter(|p| *p > 0),
            seconds: job.started.elapsed().as_secs(),
        })
    }

    /// «Нарізаю пластину 2 · 1 з 3 · Генерую G-code: шар 80».
    fn slicing_text(&self) -> String {
        let Some(job) = self.jobs.get(JobKind::Slice) else { return crate::i18n::tr("Нарізка…") };
        let label = job.label.clone().unwrap_or_else(|| crate::i18n::tr("Нарізка…").into());
        let mut text = label.trim_end_matches('…').to_owned();
        if let Some((n, total)) = self.batch_position() {
            text.push_str(" · ");
            text.push_str(&crate::tr_format!("{n} з {total}", n = n, total = total));
        }
        if let Some(stage) = job.stage.as_ref().and_then(|s| s()) {
            text.push_str(" · ");
            text.push_str(&stage);
        }
        text
    }

    /// Час, вага й пластик нарізаної пластини.
    fn sliced_facts(&self) -> String {
        if let Some(facts) = self.file_facts() {
            return facts;
        }
        let SliceState::Done(out) = &self.slice_state else { return String::new() };
        let tools = self.plate_to_slice().and_then(|n| self.plate_tools(n)).unwrap_or_default();
        // Кілька філаментів — кілька котушок: сума грамів ще нічого не каже.
        let grams = match over_spool(out.filament_grams, tools.len()) {
            true => crate::tr_format!("{grams:.0} г — більше за котушку 1 кг", grams = out.filament_grams),
            false => crate::tr_format!("{grams:.1} г", grams = out.filament_grams),
        };
        let filament = match tools.as_slice() {
            [] | [0] => filament_name(&self.selection.filament).to_owned(),
            [one] => crate::tr_format!("Філамент {}", one + 1),
            many => {
                let n = many.len();
                match crate::migration::plural(n, "one", "few", "many") {
                    "few" => crate::tr_format!("{n} філаменти", n = n),
                    _ => crate::tr_format!("{n} філаментів", n = n),
                }
            }
        };
        crate::tr_format!(
            "{time} · {grams} · {filament}",
            time = crate::preview::short_time(out.print_time.as_secs_f32()),
            grams = grams,
            filament = filament
        )
    }

    /// Чим буде нарізано: пластик і висота шару.
    fn planned_facts(&self) -> String {
        let filament = filament_name(&self.selection.filament);
        let layer = self
            .process_editor
            .as_ref()
            .map(|_| crate::project_values::shown_value(self, "layer_height", self.editor_value("layer_height")))
            .filter(|v| !v.is_empty());
        match layer {
            Some(layer) => crate::tr_format!("{filament} · шар {layer} мм", filament = filament, layer = crate::i18n::decimal(&layer)),
            None => filament.to_owned(),
        }
    }

    fn editor_value(&self, key: &str) -> Option<&serde_json::Value> {
        self.process_editor.as_ref()?.preset.value(key)
    }

    /// Коротка назва вибраного принтера для «Друкувати на A1».
    fn print_target(&self) -> Option<String> {
        let dev = self.cloud.selected.as_ref()?;
        let printer = self.cloud.printers.iter().find(|p| &p.dev_id == dev)?;
        let name = self.cloud.short_name(printer);
        (!name.is_empty() && name.chars().count() <= 20).then_some(name)
    }

    fn first_setting_error(&self) -> Option<Issue> {
        self.guard_issues().iter().find(|i| i.severity == Severity::Error).cloned()
    }

    fn ready_view(&self, step: Step) -> View {
        let tr = crate::i18n::tr;
        let slice = |label: &str| {
            // Агент ріже іншу пластину: людина важливіша (`SliceNow`).
            let can = self.can_slice() || (self.agent_slicing_other_plate() && self.slice_blocker().is_none());
            Button::new(IconName::Scissors, tr(label), act(|ws, window, cx| ws.start_slice(window, cx)))
                .tip(crate::tr_format!("Нарізати показану пластину: {} (Ctrl+R)", self.engine_label))
                .keys("Ctrl+R")
                .enabled(can)
        };
        let view = |tone, text: String, button| View { tone, text, detail: None, button, dismiss: None };
        match step {
            Step::Slicing => view(
                Tone::Facts,
                self.slicing_text(),
                Button::new(
                    IconName::CircleStop,
                    tr("Стоп"),
                    act(|ws, _, cx| {
                        ws.abort_slice();
                        cx.notify();
                    }),
                )
                .tip(tr("Зупинити нарізку (Esc)"))
                .quiet(),
            ),
            Step::Foreign => {
                let text = self.preview.as_ref().map_or_else(String::new, |p| p.short_facts());
                let button = if self.path.is_some() {
                    Button::new(
                        IconName::Box,
                        tr("До проєкту"),
                        act(|ws, _, cx| {
                            ws.enter_page(Page::Prepare, cx);
                            cx.notify();
                        }),
                    )
                    .tip(tr("Повернутися до моделі (Ctrl+2)"))
                } else {
                    Button::new(IconName::FolderOpen, tr("Відкрити модель…"), act(|ws, window, cx| ws.prompt_open(window, cx)))
                        .tip(tr("Відкрити 3MF, STL чи G-code (Ctrl+O)"))
                };
                view(Tone::Facts, crate::tr_format!("Готовий G-code · {facts}", facts = text), button.quiet())
            }
            Step::InstallEngine => view(
                Tone::Warning,
                tr("Рушій нарізки не встановлено"),
                Button::new(IconName::Download, tr("Встановити"), act(|ws, window, cx| ws.open_engine_setup(window, cx)))
                    .tip(tr("Рушія нарізки немає — встановити OrcaSlicer або Bambu Studio")),
            ),
            Step::Installing => view(
                Tone::Quiet,
                crate::tr_format!("Встановлення рушія · {}", self.packages.progress_label()),
                Button::new(IconName::Download, tr("Показати"), act(|ws, window, cx| ws.open_packages(window, cx))).quiet(),
            ),
            Step::AddModel => view(
                Tone::Quiet,
                if self.plates.iter().filter(|p| p.number > 0).count() > 1 {
                    crate::tr_format!("Пластина {} порожня", self.active_plate_number().unwrap_or(1))
                } else {
                    tr("Стіл порожній")
                },
                Button::new(
                    IconName::Plus,
                    tr("Додати модель"),
                    act(|ws, window, cx| match ws.active_plate_number().filter(|_| ws.project.is_some()) {
                        Some(plate) => ws.prompt_add_models(plate, None, window, cx),
                        None => ws.prompt_open(window, cx),
                    }),
                )
                .tip(tr("Додати модель на цю пластину")),
            ),
            Step::EnableObjects => view(
                Tone::Warning,
                tr("Друк вимкнено для всіх об’єктів пластини"),
                Button::new(IconName::Eye, tr("Увімкнути"), act(|ws, window, cx| ws.enable_plate_objects(window, cx)))
                    .tip(tr("Увімкнути друк для всіх об’єктів пластини")),
            ),
            Step::Fix(problem) => {
                let (text, detail) = self.problem_text(problem);
                let button = match problem {
                    Problem::TooBig { key, percent } => {
                        let percent = crate::i18n::decimal(&mcp::plate_fit::percent_text(percent));
                        Button::new(
                            IconName::Scaling,
                            crate::tr_format!("Зменшити до {percent} %", percent = percent),
                            act(move |ws, window, cx| ws.shrink_to_bed(key, window, cx)),
                        )
                        .short(crate::i18n::percent(percent))
                    }
                    Problem::Unstable { key, why: Instability::Narrow, .. } if self.takes_process_brim(key) => {
                        Button::new(IconName::SquareDashed, tr("Додати кайму"), act(|ws, window, cx| ws.add_auto_brim(window, cx)))
                            .tip(tr("Увімкнути автоматичну кайму: її ширину вибере рушій"))
                    }
                    Problem::Unstable { key, .. } => Button::new(
                        IconName::ArrowDownToLine,
                        tr("Покласти на грань"),
                        act(move |ws, window, cx| ws.lay_unstable(key, window, cx)),
                    )
                    .tip(tr("Вибрати деталь і вказати грань, якою вона ляже на стіл")),
                    Problem::Outside { .. } | Problem::Overlap { .. } => {
                        Button::new(IconName::LayoutGrid, tr("Розкласти"), act(|ws, window, cx| ws.arrange_plate(window, cx)))
                            .tip(tr("Розставити об’єкти пластини на вільні місця"))
                    }
                };
                View {
                    tone: Tone::Warning,
                    text,
                    detail: Some(detail),
                    button,
                    dismiss: Some(act(|ws, _, cx| ws.hide_problems(cx))),
                }
            }
            Step::FixSetting => {
                let issue = self.first_setting_error();
                let text = issue.as_ref().map(|i| crate::guard_rails::reason(self, i)).unwrap_or_default();
                // Решта речень смуги — без крапки в кінці.
                let text = text.trim_end_matches('.').to_owned();
                let button = match issue {
                    Some(issue) if !issue.fix.is_empty() => {
                        let tip = crate::guard_rails::fix_text(self, &issue.fix);
                        Button::new(
                            IconName::Wrench,
                            tr("Виправити"),
                            act(move |ws, window, cx| ws.apply_guard_fix(&issue.fix, window, cx)),
                        )
                        .tip(tip)
                    }
                    Some(issue) => Button::new(
                        IconName::ArrowRight,
                        tr("Показати"),
                        act(move |ws, window, cx| ws.reveal_setting(issue.kind, &issue.key, window, cx)),
                    )
                    .tip(tr("Відкрити параметр, який треба змінити")),
                    None => slice("Нарізати"),
                };
                view(Tone::Error, text, button)
            }
            Step::OtherEngine => view(
                Tone::Error,
                self.own_stop().unwrap_or_default().trim_end_matches('.').to_owned(),
                Button::new(IconName::ArrowRight, tr("Вибрати рушій"), act(|ws, window, cx| ws.open_engines(window, cx)))
                    .tip(tr("Відкрити список рушіїв нарізки")),
            ),
            Step::Failed => {
                let SliceState::Failed(err, failure) = &self.slice_state else {
                    return view(Tone::Error, String::new(), slice("Нарізати знову"));
                };
                let why = match failure {
                    Some(f) => tr(f.title),
                    None => err.lines().next().unwrap_or_default().to_owned(),
                };
                let button = if self.page == Page::Preview {
                    // Причина й поради — у картці на сторінці; коли є краща дія, вона теж там.
                    let retry = slice("Нарізати знову");
                    if self.slice_exhausted || failure.as_ref().is_some_and(|f| crate::preview::has_own_fix(f)) {
                        retry.quiet()
                    } else {
                        retry
                    }
                } else {
                    Button::new(
                        IconName::ArrowRight,
                        tr("Подробиці"),
                        act(|ws, _, cx| {
                            ws.enter_page(Page::Preview, cx);
                            cx.notify();
                        }),
                    )
                    .tip(tr("Чому не нарізано і що зробити"))
                };
                view(Tone::Error, crate::tr_format!("Не нарізано: {}", why), button)
            }
            Step::Reslice => view(Tone::Warning, tr("Є зміни після нарізки"), slice("Нарізати знову").short(tr("Нарізати"))),
            Step::Loading => view(Tone::Quiet, tr("Завантажую профілі рушія…"), slice("Нарізати").enabled(false)),
            Step::Slice => {
                let several = self.plates.iter().filter(|p| p.number > 0).count() > 1;
                let mut button = slice("Нарізати");
                if let Some(n) = self.plate_to_slice().filter(|_| several) {
                    button.label = crate::tr_format!("Нарізати пластину {n}", n = n);
                    button = button.short(tr("Нарізати"));
                }
                view(Tone::Quiet, self.planned_facts(), button)
            }
            Step::Sending => {
                let why = self.print_blocker().unwrap_or_default().to_string();
                let label = if self.cloud.sending { "Надсилаю…" } else { "Друкувати" };
                view(
                    Tone::Facts,
                    self.sliced_facts(),
                    Button::new(IconName::Send, tr(label), act(|_, _, _| {})).tip(why).enabled(false),
                )
            }
            Step::Refused => view(
                Tone::Warning,
                self.print_blocker().unwrap_or_default().to_string(),
                Button::new(
                    IconName::Printer,
                    tr("До принтера"),
                    act(|ws, _, cx| {
                        ws.enter_page(Page::Device, cx);
                        cx.notify();
                    }),
                )
                .tip(tr("Відкрити сторінку «Пристрій»")),
            ),
            Step::Print => {
                let label = match self.print_target() {
                    Some(name) => crate::tr_format!("Друкувати на {name}", name = name),
                    None => tr("Друкувати…"),
                };
                view(
                    Tone::Facts,
                    self.sliced_facts(),
                    Button::new(IconName::Send, label, act(|ws, window, cx| ws.open_print_dialog(window, cx)))
                        .short(tr("Друкувати"))
                        .tip(tr("Вікно друку: перевірте все й підтвердьте там (Ctrl+P)"))
                        .keys("Ctrl+P")
                        .go(),
                )
            }
        }
    }

    /// Вмикає друк для всіх об’єктів показаної пластини.
    fn enable_plate_objects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plate) = self.active_plate_number() else { return };
        self.mutate("Доступно для друку", window, cx, move |p| {
            let keys: Vec<project::InstanceRef> = p
                .objects
                .iter()
                .flat_map(|o| o.instances.iter().enumerate().map(move |(instance, i)| (o.id, instance, i.plate)))
                .filter(|(_, _, on)| *on == Some(plate))
                .map(|(object, instance, _)| project::InstanceRef { object, instance })
                .collect();
            for key in &keys {
                p.set_printable(*key, true)?;
            }
            Ok(Some(keys))
        });
    }

    /// Фонова робота, про яку варто знати: усе, крім нарізки, яку вже показує смуга.
    fn activity(&self, strip: bool) -> Option<String> {
        if self.packages.installing() && !(strip && self.ready_step() == Step::Installing) {
            return Some(crate::tr_format!("Встановлення рушія · {}", self.packages.progress_label()));
        }
        // Під час жесту віднімання рахується раз у раз: напис блимав би щокадру.
        let gesture = self.moving.is_some() || self.gizmo_drag.is_some();
        let shown: Vec<String> = self
            .jobs
            .status()
            .filter(|s| !(strip && s.kind == JobKind::Slice && !self.agent_slicing_other_plate()))
            .filter(|s| !(gesture && s.kind == JobKind::BooleanPreview))
            .filter_map(|s| s.text())
            .collect();
        (!shown.is_empty()).then(|| shown.join(" · "))
    }

    /// Спінер і текст фонової роботи; під час встановлення рушія клік відкриває його вікно.
    fn activity_line(&self, id: &'static str, strip: bool, cx: &mut Context<Self>) -> Option<Stateful<gpui::Div>> {
        let text = self.activity(strip)?;
        let installing = self.packages.installing();
        Some(
            div()
                .id(id)
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(6.))
                .text_xs()
                .text_color(zed().text_muted)
                .child(ui::spinner("activity-spin"))
                .child(div().min_w_0().truncate().child(text))
                .when(installing, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.text_color(zed().text))
                        .on_click(cx.listener(|this, _, window, cx| this.open_packages(window, cx)))
                }),
        )
    }

    /// «Головна» й «Пристрій» смуги не мають: фонова робота — тиха позначка в куті, лише поки вона є.
    pub(crate) fn activity_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.shows_ready_strip() {
            return None;
        }
        let z = zed();
        let line = self.activity_line("activity", false, cx)?;
        Some(
            ui::scene_control("activity-pill")
                .absolute()
                .left(px(12.))
                .bottom(px(12.))
                .max_w(px(420.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(6.))
                .border_1()
                .border_color(z.border)
                .raised(ui::Layer::Bar)
                .child(line)
                .into_any_element(),
        )
    }

    /// Ctrl+P: діалог друку, коли є що друкувати; інакше — нічого, причину каже смуга.
    pub(crate) fn print_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shows_ready_strip() && self.ready_step() == Step::Print {
            self.open_print_dialog(window, cx);
        }
    }
}

/// `SLICENV_DEBUG`: скільки геометрії на сцені й час кадру.
fn debug_line(ws: &Workspace) -> Option<gpui::Div> {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| paths::env("SLICENV_DEBUG").is_some()) {
        return None;
    }
    let geometry = match &ws.preview {
        Some(p) if ws.page == Page::Preview => {
            crate::tr_format!("{} сегментів", crate::group_digits(p.toolpath.segments.len()))
        }
        _ => crate::tr_format!("{} трикутників", crate::group_digits(ws.plate_triangle_count(ws.active_plate))),
    };
    let frame = crate::tr_format!("{:.1} мс", ws.renderer.last_frame_time.as_secs_f64() * 1000.0);
    Some(
        div()
            .flex_none()
            .font_family(crate::theme::MONO_FONT)
            .text_xs()
            .text_color(zed().text_muted)
            .child(format!("{geometry} · {frame}")),
    )
}

/// Нижче цієї ширини центру кнопка бере короткий підпис, а додаткові дії ховаються.
const COMPACT: f32 = 560.;
/// Нижче цієї — кнопка лишається самою іконкою, а сцена — без куба навігації.
pub(crate) const TINY: f32 = 260.;

fn button_element(id: impl Into<gpui::ElementId>, button: Button, width: f32, cx: &mut Context<Workspace>) -> Stateful<gpui::Div> {
    let z = zed();
    let gnome = crate::theme::gnome();
    let Button { icon, label, short, tip, keys, action, primary, go } = button;
    let (fill, on_fill) = if go { (z.go_fill, z.on_go_fill) } else { (z.accent_fill, z.on_accent_fill) };
    let label: Option<SharedString> = if width < TINY {
        None
    } else if width < COMPACT {
        Some(short.unwrap_or(label).into())
    } else {
        Some(label.into())
    };
    let tip: SharedString = tip.into();
    let on = action.is_some();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(if label.is_some() { 14. } else { 8. }))
        .map(|d| if gnome { d.rounded_full() } else { d.rounded(px(5.)) })
        .border_1()
        .text_sm()
        .map(|d| match (primary, on) {
            (true, true) => d
                .cursor_pointer()
                .font_weight(FontWeight::SEMIBOLD)
                .border_color(gpui::transparent_black())
                .bg(fill)
                .shadow(crate::theme::fill_shadow())
                .text_color(on_fill)
                .hover(|s| s.bg(fill.opacity(0.88)))
                .active(|s| s.bg(fill.opacity(0.76))),
            (false, true) => d
                .cursor_pointer()
                .bg(z.element)
                .control()
                .border_color(z.border)
                .text_color(z.text)
                .hover(|s| s.bg(z.element_hover))
                .active(|s| s.bg(z.element_selected)),
            (_, false) => d.border_color(z.border_variant).text_color(z.text_muted),
        })
        .child(ui::icon(icon))
        .children(label)
        .when_some(keys.filter(|_| on && width >= COMPACT + 40.), |d, keys| {
            d.child(div().font_family(crate::theme::MONO_FONT).text_xs().opacity(0.8).child(keys))
        })
        .role(gpui::Role::Button)
        .aria_label(tip.clone())
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .when_some(action, |d, action| d.on_click(cx.listener(move |this, _, window, cx| action(this, window, cx))))
}

/// Смуга під сценою. Малюється власним видом: спінер і поступ не перебудовують решту вікна.
pub(crate) fn strip(ws: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let z = zed();
    let step = ws.ready_step();
    let view = ws.ready_view(step);
    let width = ws.project_bar.window.get();
    let progress = (step == Step::Slicing).then(|| ws.slice_progress()).flatten();
    // Поверх готового файлу зауваження й дії проєкту були б не про нього.
    let file = ws.shown_file().is_some();
    let several = !file && ws.can_slice_others();

    let mark = match (step, view.tone) {
        (Step::Slicing | Step::Loading, _) => Some(ui::spinner("ready-spin")),
        (Step::Print | Step::Sending, _) => {
            Some(ui::icon(IconName::CircleCheck).text_color(z.success).into_any_element())
        }
        (_, Tone::Warning) => Some(ui::icon(IconName::TriangleAlert).text_color(z.warning).into_any_element()),
        (_, Tone::Error) => Some(ui::icon(IconName::CircleX).text_color(z.error).into_any_element()),
        _ => None,
    };
    // У тісному центрі лишається головне — час; повний рядок дає підказка.
    let facts = matches!(step, Step::Print | Step::Sending);
    let shown = match view.text.split_once(" · ") {
        Some((time, _)) if facts && width < TINY => time.to_owned(),
        _ => view.text.clone(),
    };
    let detail: Option<SharedString> =
        view.detail.or_else(|| (width < COMPACT).then(|| view.text.clone())).map(Into::into);
    let text = div()
        .id("ready-text")
        .min_w_0()
        .text_sm()
        .whitespace_normal()
        .line_clamp(2)
        .text_color(if view.tone == Tone::Quiet { z.text_muted } else { z.text })
        .when(facts, |d| d.font_weight(FontWeight::MEDIUM))
        .child(shown)
        .when_some(detail, |d, detail| {
            d.tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
        });
    // Єдине зауваження вже сказано реченням: лічильник поруч повторив би його.
    let said = usize::from(matches!(step, Step::FixSetting | Step::OtherEngine));
    let counter = (step != Step::Slicing && !file && width >= TINY)
        .then(|| crate::guard_rails::chips(ws, said, cx))
        .flatten();

    // Стан, підказка й кнопка — одне ціле праворуч: очі не ходять через усе вікно. Ліворуч лише
    // фонова робота, яка кнопки не стосується. Відсоток скраю: коли росте напис, він не рухається.
    let left = div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .when(width >= COMPACT, |d| d.children(ws.activity_line("ready-activity", true, cx)));
    let state = div()
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(8.))
        .children(counter)
        .children(mark.map(|m| div().flex_none().child(m)))
        .child(text)
        .children(progress.as_ref().map(|p| {
            div()
                .flex_none()
                .font_family(crate::theme::MONO_FONT)
                .text_xs()
                .text_color(z.text_muted)
                .child(match p.percent {
                    Some(percent) => crate::tr_format!("{} % · {} с", percent, p.seconds),
                    None => crate::tr_format!("{} с", p.seconds),
                })
        }));

    let dismiss = view.dismiss.map(|action| {
        if width >= COMPACT {
            ui::ghost_button("ready-dismiss", None, "Лишити так")
                .h(px(30.))
                .text_color(z.text_muted)
                .tooltip(|window, cx| {
                    Tooltip::new(crate::i18n::tr("Так і задумано — не нагадувати")).build(window, cx)
                })
        } else {
            ui::icon_button("ready-dismiss", IconName::X, "Так і задумано — не нагадувати")
        }
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
    });
    // Решта пластин — тихою дією поруч: головна кнопка про ту, що на екрані.
    let all = (several && width >= COMPACT && matches!(step, Step::Slice | Step::Reslice | Step::Print)).then(|| {
        ui::ghost_button("ready-slice-all", None, "Нарізати всі")
            .h(px(30.))
            .text_color(z.text_muted)
            .tooltip(|window, cx| {
                Tooltip::new(crate::i18n::tr("Нарізати всі пластини, які ще не нарізано")).build(window, cx)
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.slice_all(window, cx);
                cx.notify();
            }))
    });

    // Крок змінився під курсором — це вже інша кнопка: почате на «Стоп» клацання не відкриє
    // друк, а підказка попередньої дії не лишиться висіти.
    let id = SharedString::from(format!("ready-{}", step.name()));
    // «Стоп» і «Друкувати» не вужчі за натиснуту «Нарізати»: праворуч нічого не стрибає.
    let action = ws.project_bar.action.clone();
    let slice = matches!(step, Step::Slice | Step::Reslice);
    let button = button_element(id, view.button, width, cx)
        .relative()
        .when(matches!(step, Step::Slicing | Step::Print | Step::Sending) && width >= COMPACT, |d| d.min_w(px(action.get())))
        .when(slice, |d| {
            d.child(gpui::canvas(move |b, _, _| action.set(f32::from(b.size.width)), |_, _, _, _| {}).absolute().inset(px(-1.)))
        });
    let bar = div()
        .id("ready-strip")
        .relative()
        .flex()
        .flex_none()
        .w_full()
        .items_center()
        .gap(px(8.))
        .min_h(px(46.))
        .py(px(6.))
        .pl(px(8.))
        .pr(px(8.))
        .bg(z.panel)
        .border_t_1()
        .border_color(z.border_variant)
        .text_color(z.text)
        // Поступ — лінією на верхній межі смуги: висота рядка не міняється.
        .when_some(progress.as_ref(), |d, p| {
            d.child(div().absolute().top(px(-2.)).left_0().right_0().child(match p.percent {
                Some(percent) => crate::widgets::progress(f32::from(percent)).into_any_element(),
                None => crate::widgets::progress_indeterminate("ready-progress"),
            }))
        })
        .child(ws.dock_toggle(false, cx))
        .child(left)
        .children(debug_line(ws))
        .child(state)
        .children(dismiss)
        .children(all)
        .child(button)
        .child(ws.dock_toggle(true, cx));
    crate::theme::window_bottom(bar).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ready_file_is_printed_without_the_project_or_an_engine() {
        let file = Inputs {
            foreign: true,
            file: true,
            engine: EngineIs::Missing,
            no_work: Some(NoWork::Empty),
            bad_setting: true,
            unsupported: true,
            slice: SliceIs::None,
            ..ready()
        };
        assert_eq!(step(&file), Step::Print);
        assert_eq!(step(&Inputs { print: PrintIs::Busy, ..file }), Step::Sending);
        assert_eq!(step(&Inputs { print: PrintIs::Refused, ..file }), Step::Refused);
        // Чистий G-code на принтер Bambu не надсилається; нарізка, що триває, важливіша.
        assert_eq!(step(&Inputs { file: false, ..file }), Step::Foreign);
        assert_eq!(step(&Inputs { slicing: true, ..file }), Step::Slicing);
    }

    #[test]
    fn one_spool_is_not_enough_only_for_a_single_filament() {
        assert!(over_spool(1000.1, 1) && over_spool(1200., 0));
        assert!(!over_spool(1000., 1));
        assert!(!over_spool(1200., 2));
    }
    use project::InstanceRef;

    fn key(object: u32) -> InstanceRef {
        InstanceRef { object, instance: 0 }
    }

    /// Модель стоїть як слід, рушій є, нарізано, принтер готовий.
    fn ready() -> Inputs {
        Inputs {
            foreign: false,
            file: false,
            slicing: false,
            engine: EngineIs::Ready,
            no_work: None,
            problem: None,
            bad_setting: false,
            unsupported: false,
            slice: SliceIs::Fresh,
            print: PrintIs::Ready,
        }
    }

    #[test]
    fn the_button_names_the_next_step() {
        let empty = Inputs { no_work: Some(NoWork::Empty), slice: SliceIs::None, ..ready() };
        assert_eq!(step(&empty), Step::AddModel);
        assert_eq!(step(&Inputs { slice: SliceIs::None, ..ready() }), Step::Slice);
        assert_eq!(step(&Inputs { slicing: true, slice: SliceIs::None, ..ready() }), Step::Slicing);
        assert_eq!(step(&ready()), Step::Print);
        assert_eq!(step(&Inputs { slice: SliceIs::Stale, ..ready() }), Step::Reslice);
        assert_eq!(step(&Inputs { slice: SliceIs::Failed, ..ready() }), Step::Failed);
    }

    /// Порада про стійкість стоїть перед нарізкою, а готовий файл друкувати не заважає.
    #[test]
    fn unstable_parts_are_told_before_slicing_only() {
        let problem = Some(Problem::Unstable { key: key(1), why: Instability::Tips, more: 0 });
        for slice in [SliceIs::None, SliceIs::Stale] {
            assert_eq!(step(&Inputs { problem, slice, ..ready() }).name(), "tips");
        }
        assert_eq!(step(&Inputs { problem, ..ready() }), Step::Print);
        let overlap = Some(Problem::Overlap { a: key(1), b: key(2), more: 0 });
        assert_eq!(step(&Inputs { problem: overlap, ..ready() }).name(), "overlap");
    }

    /// Усі перешкоди разом: кожна наступна видна лише тоді, коли попередню прибрано.
    #[test]
    fn obstacles_are_told_one_at_a_time_in_order() {
        let big = Problem::TooBig { key: key(1), percent: 77.0 };
        let mut i = Inputs {
            file: false,
            foreign: true,
            slicing: true,
            engine: EngineIs::Missing,
            no_work: Some(NoWork::Empty),
            problem: Some(big),
            bad_setting: true,
            unsupported: true,
            slice: SliceIs::Failed,
            print: PrintIs::Refused,
        };
        assert_eq!(step(&i), Step::Slicing);
        i.slicing = false;
        assert_eq!(step(&i), Step::Foreign);
        i.foreign = false;
        assert_eq!(step(&i), Step::InstallEngine);
        i.engine = EngineIs::Installing;
        assert_eq!(step(&i), Step::AddModel, "поки рушій встановлюється, модель уже можна додати");
        i.no_work = Some(NoWork::AllDisabled);
        assert_eq!(step(&i), Step::EnableObjects);
        i.no_work = None;
        assert_eq!(step(&i), Step::Fix(big));
        i.problem = None;
        assert_eq!(step(&i), Step::Installing);
        i.engine = EngineIs::Loading;
        assert_eq!(step(&i), Step::Loading);
        i.engine = EngineIs::Ready;
        assert_eq!(step(&i), Step::FixSetting);
        i.bad_setting = false;
        assert_eq!(step(&i), Step::OtherEngine);
        i.unsupported = false;
        assert_eq!(step(&i), Step::Failed);
    }

    /// Кнопка друку з’являється лише для чинної нарізки, без перешкод і з готовим принтером.
    #[test]
    fn printing_is_offered_only_when_nothing_is_in_the_way() {
        let overlap = Problem::Overlap { a: key(1), b: key(2), more: 0 };
        for blocked in [
            Inputs { foreign: true, ..ready() },
            Inputs { slicing: true, ..ready() },
            Inputs { engine: EngineIs::Missing, ..ready() },
            Inputs { engine: EngineIs::Installing, ..ready() },
            Inputs { no_work: Some(NoWork::Empty), ..ready() },
            Inputs { no_work: Some(NoWork::AllDisabled), ..ready() },
            Inputs { problem: Some(overlap), ..ready() },
            Inputs { slice: SliceIs::None, ..ready() },
            Inputs { slice: SliceIs::Stale, ..ready() },
            Inputs { slice: SliceIs::Failed, ..ready() },
            Inputs { print: PrintIs::Busy, ..ready() },
            Inputs { print: PrintIs::Refused, ..ready() },
        ] {
            assert_ne!(step(&blocked), Step::Print, "{blocked:?}");
        }
        assert_eq!(step(&Inputs { print: PrintIs::Busy, ..ready() }), Step::Sending);
        assert_eq!(step(&Inputs { print: PrintIs::Refused, ..ready() }), Step::Refused);
    }

    /// Рушій прийняв значення попри зауваження — сперечатися з готовою нарізкою нема чого.
    #[test]
    fn a_finished_slice_outranks_a_setting_remark() {
        assert_eq!(step(&Inputs { bad_setting: true, ..ready() }), Step::Print);
        assert_eq!(step(&Inputs { bad_setting: true, slice: SliceIs::Stale, ..ready() }), Step::FixSetting);
    }

    #[test]
    fn filament_is_named_the_way_people_say_it() {
        assert_eq!(filament_name("Bambu PLA Basic @BBL A1"), "PLA Basic");
        assert_eq!(filament_name("Generic PETG @BBL A1 0.2 nozzle"), "Generic PETG");
        assert_eq!(filament_name("Мій PLA"), "Мій PLA");
    }
}
