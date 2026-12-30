//! Фіктивний друк для перевірки інтерфейсу: `SLICENV_FAKE_PRINTER=print` «друкує» найновіший запис
//! журналу (`cargo run -p prints --example seed`). Жодного зв’язку з принтером.
//!
//! `SLICENV_FAKE_PRINT` — через кому: `speed=60` (прискорення), `from=100` (почати з шару, як після
//! перезапуску), `pause=20` (пауза на шарі), `fail=50` (відмова на шарі), `layers=12` (принтер
//! називає іншу кількість шарів). Кнопки «Пауза», «Продовжити» й «Зупинити» працюють.
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

use cloud::Control;

use super::*;

const TICK: Duration = Duration::from_millis(200);
/// Підготовка й нагрів до першого шару, справжні секунди.
const PREPARE: f32 = 4.0;
const HEAT: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Script {
    speed: f32,
    from: usize,
    pause: Option<usize>,
    fail: Option<usize>,
    layers: Option<u32>,
}

impl Script {
    fn parse(text: &str) -> Self {
        let mut script = Self { speed: 1.0, from: 0, pause: None, fail: None, layers: None };
        for (key, value) in text.split(',').filter_map(|p| p.trim().split_once('=')) {
            let number = value.trim().parse::<usize>().ok();
            match key.trim() {
                "speed" => script.speed = value.trim().parse().unwrap_or(1.0f32).clamp(0.1, 1000.0),
                "from" => script.from = number.unwrap_or(0),
                "pause" => script.pause = number,
                "fail" => script.fail = number,
                "layers" => script.layers = number.map(|n| n as u32),
                _ => {}
            }
        }
        script
    }
}

fn script() -> Option<Script> {
    static SCRIPT: OnceLock<Option<Script>> = OnceLock::new();
    *SCRIPT.get_or_init(|| {
        paths::env("SLICENV_CLOUD_OFF")?;
        paths::env("SLICENV_FAKE_PRINTER").filter(|v| v == "print")?;
        Some(Script::parse(paths::env("SLICENV_FAKE_PRINT").as_deref().and_then(|v| v.to_str()).unwrap_or("")))
    })
}

/// У скільки разів фіктивний друк швидший за справжній; без нього — 1.
pub fn time_scale() -> f32 {
    script().map_or(1.0, |s| s.speed)
}

/// Перебіг фіктивного друку.
struct Print {
    script: Script,
    name: String,
    /// Час кожного шару, с.
    times: Vec<f32>,
    /// Номер шару з одиниці; 0 — ще не почався.
    layer: usize,
    /// Секунди від початку шару (для 0 — від початку підготовки).
    inside: f32,
    state: &'static str,
}

impl Print {
    /// Найновіший запис журналу, прочитаний так само, як модель.
    fn newest(script: Script) -> Option<Self> {
        let journal = prints::Journal::open(&paths::state_dir().join("prints"), prints::Limits::default());
        let record = journal.newest()?;
        let text = live::read_gcode(&record.copy_path()?, record.plate).ok()?;
        let toolpath = gcode::parse(&text).ok()?;
        let times = toolpath.layers.iter().map(|l| l.time_estimate.map_or(0.0, |t| t.as_secs_f32())).collect();
        Some(Self::new(script, record.name.clone(), times))
    }

    fn new(script: Script, name: String, times: Vec<f32>) -> Self {
        let layer = script.from.min(times.len());
        Self { script, name, times, layer, inside: 0.0, state: if layer == 0 { "PREPARE" } else { "RUNNING" } }
    }

    fn step(&mut self, secs: f32) {
        if self.layer == 0 && matches!(self.state, "PREPARE" | "RUNNING") {
            self.inside += secs;
            if self.inside >= PREPARE {
                self.state = "RUNNING";
            }
            if self.inside >= PREPARE + HEAT {
                self.enter(1);
            }
            return;
        }
        if self.state != "RUNNING" {
            return;
        }
        self.inside += secs * self.script.speed;
        while self.state == "RUNNING" && self.inside >= self.times[self.layer - 1] {
            let left = self.inside - self.times[self.layer - 1];
            if self.layer == self.times.len() {
                self.state = "FINISH";
                break;
            }
            self.enter(self.layer + 1);
            self.inside = left;
        }
    }

    fn enter(&mut self, layer: usize) {
        self.layer = layer;
        self.inside = 0.0;
        if self.script.fail == Some(layer) {
            self.state = "FAILED";
        } else if self.script.pause == Some(layer) {
            self.state = "PAUSE";
        }
    }

    fn control(&mut self, control: Control) {
        match control {
            Control::Pause if self.state == "RUNNING" => self.state = "PAUSE",
            Control::Resume if self.state == "PAUSE" => self.state = "RUNNING",
            Control::Stop if job::is_active(Some(self.state)) => self.state = "FAILED",
            _ => {}
        }
    }

    /// Під час підготовки справжній принтер ще звітує відсоток, шари й час попереднього друку.
    fn report(&self) -> PrinterStatus {
        let mut status = self.status();
        if status.is_preparing() {
            status.mc_percent = Some(100.0);
            status.mc_remaining_time = Some(0.0);
            (status.layer_num, status.total_layer_num) = (Some(38), Some(38));
            status.prepare_percent = Some(40.0);
        }
        status
    }

    fn status(&self) -> PrinterStatus {
        let total: f32 = self.times.iter().sum();
        let done = self.times[..self.layer.saturating_sub(1)].iter().fold(0.0, |sum, t| sum + t);
        PrinterStatus {
            gcode_state: Some(self.state.into()),
            mc_percent: Some(f64::from(if self.state == "FINISH" { 100.0 } else { (done / total.max(1.0) * 100.0).floor() })),
            // Прискорений чи початий із середини друк не збігся б із часом надсилання, а журнал його звіряє.
            mc_remaining_time: (self.script.speed == 1.0 && self.script.from == 0).then(|| f64::from((total - done) / 60.0).ceil()),
            layer_num: Some(self.layer as u32),
            total_layer_num: Some(self.script.layers.unwrap_or(self.times.len() as u32)),
            subtask_name: Some(self.name.clone()),
            hms: Vec::new(),
            // Паузу, яку поставила людина, справжній принтер теж записує в код помилки.
            print_error: Some(if self.state == "PAUSE" { 0x0300_8013 } else { 0 }),
            ..fake_status(false)
        }
    }
}

/// Запускає фіктивний друк у власному потоці й повертає його перший стан. `Err` — його не просили або
/// журнал порожній; команди повертаються.
pub fn start(
    dev: &DeviceId,
    commands: mpsc::Receiver<CloudCmd>,
    ui: &async_mpsc::UnboundedSender<CloudMsg>,
) -> Result<PrinterStatus, mpsc::Receiver<CloudCmd>> {
    let Some(script) = script() else { return Err(commands) };
    let Some(mut print) = Print::newest(script) else {
        eprintln!("[prints] SLICENV_FAKE_PRINTER=print: the journal has no copy to print");
        return Err(commands);
    };
    let first = print.status();
    let (dev, ui) = (dev.clone(), ui.clone());
    std::thread::spawn(move || {
        let mut last = (print.state, print.layer, Instant::now());
        let mut before = Instant::now();
        loop {
            match commands.recv_timeout(TICK) {
                Ok(CloudCmd::Control(_, control)) => print.control(control),
                Ok(CloudCmd::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                _ => {}
            }
            let now = Instant::now();
            print.step((now - before).as_secs_f32());
            before = now;
            // Як справжній принтер у мережі: щойно щось змінилося, а без змін — раз на кілька секунд.
            if (print.state, print.layer) != (last.0, last.1) || last.2.elapsed() > Duration::from_secs(3) {
                last = (print.state, print.layer, now);
                if ui.unbounded_send(CloudMsg::Status(dev.clone(), Box::new(print.report()))).is_err() {
                    break;
                }
            }
        }
    });
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_drives_the_print_from_start_to_finish() {
        let script = Script::parse("speed=10, pause=2");
        assert_eq!((script.speed, script.pause, script.fail), (10.0, Some(2), None));
        let mut p = Print::new(script, "Door".into(), vec![20.0, 10.0, 10.0]);
        assert_eq!((p.state, p.layer), ("PREPARE", 0));
        p.step(PREPARE);
        assert_eq!((p.state, p.layer), ("RUNNING", 0));
        p.step(HEAT);
        assert_eq!((p.state, p.layer), ("RUNNING", 1));
        p.step(2.0);
        assert_eq!((p.state, p.layer), ("PAUSE", 2));
        p.step(100.0);
        assert_eq!(p.layer, 2);
        p.control(Control::Resume);
        p.step(1.5);
        assert_eq!((p.state, p.layer, p.inside), ("RUNNING", 3, 5.0));
        p.step(1.0);
        assert_eq!((p.state, p.status().mc_percent), ("FINISH", Some(100.0)));
    }

    #[test]
    fn failure_stop_and_restart() {
        let mut p = Print::new(Script::parse("from=2,fail=3,layers=7"), "Door".into(), vec![1.0; 4]);
        assert_eq!((p.state, p.status().layer_num, p.status().total_layer_num), ("RUNNING", Some(2), Some(7)));
        p.step(1.0);
        assert_eq!((p.state, p.layer), ("FAILED", 3));
        let mut p = Print::new(Script::parse(""), "Door".into(), vec![1.0; 4]);
        p.control(Control::Stop);
        assert_eq!(p.state, "FAILED");
    }
}
