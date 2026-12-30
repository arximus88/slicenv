//! Журнал надісланих файлів (`prints`) у застосунку: робочі потоки записують вдалі надсилання,
//! окремий потік звіряє з журналом стан принтера. Помилка журналу друку не заважає.
use std::{
    path::Path,
    sync::{LazyLock, Mutex, MutexGuard, mpsc},
    time::SystemTime,
};

use cloud::{DeviceId, PrinterStatus};
use futures::channel::mpsc as async_mpsc;
use prints::{Current, Draft, Journal, Limits, NewJob, Route, Seen, State};

use super::CloudMsg;

static JOURNAL: LazyLock<Mutex<Journal>> =
    LazyLock::new(|| Mutex::new(Journal::open(&paths::state_dir().join("prints"), Limits::default())));

fn journal() -> MutexGuard<'static, Journal> {
    JOURNAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Копія файлу до надсилання; викликати в робочому потоці.
pub(super) fn draft(
    dev: &DeviceId,
    route: Route,
    name: &str,
    project: &str,
    plate: u32,
    source: &Path,
) -> Option<Draft> {
    let (root, limits) = {
        let journal = journal();
        (journal.root().to_owned(), *journal.limits())
    };
    let job = NewJob { printer: dev.as_str(), route, name, project, plate, source };
    prints::prepare(&root, &job, &limits).inspect_err(log).ok()
}

pub(super) fn draft_request(route: Route, req: &cloud::PrintRequest) -> Option<Draft> {
    let plate = req.plate_index.max(1) as u32;
    let project = if req.project_title.is_empty() { &req.project_name } else { &req.project_title };
    draft(&req.dev_id, route, &req.task_name, project, plate, &req.gcode_3mf)
}

/// Принтер чи хмара прийняли завдання. `md5` — порахований під час надсилання, якщо відомий.
pub(super) fn sent(draft: Option<Draft>, md5: Option<&str>) {
    let Some(draft) = draft else { return };
    let now = now();
    match draft.finish(md5, now) {
        Ok(()) => journal().refresh(now),
        Err(e) => log(&e),
    }
}

pub(super) fn rejected(printer: &str) {
    journal().reject(printer, now());
}

/// Без шляхів і назв: вони можуть містити особисте.
fn log(error: &std::io::Error) {
    eprintln!("[prints] the sent job was not recorded: {error}");
}

pub(super) fn seen<'a>(dev: &'a DeviceId, status: &'a PrinterStatus, klipper: bool) -> Seen<'a> {
    let state = status.gcode_state.as_deref();
    let known = |id: &'a Option<String>| id.as_deref().filter(|v| !v.is_empty());
    let ids = [known(&status.subtask_id), known(&status.task_id)];
    Seen {
        printer: dev.as_str(),
        state: match state {
            _ if super::job::is_active(state) => State::Active,
            Some("IDLE" | "FINISH" | "FAILED") => State::Over,
            _ => State::Unknown,
        },
        // Для Klipper назва — шлях файлу: у двох теках можуть лежати однойменні файли.
        name: if klipper { &status.gcode_file } else { &status.subtask_name }.as_deref().unwrap_or_default(),
        gcode_file: status.gcode_file.as_deref(),
        layers: status.total_layer_num,
        remaining_secs: status
            .mc_remaining_time
            .filter(|m| m.is_finite() && *m >= 0.0)
            .map(|m| (m * 60.0) as u64),
        task: ids.iter().flatten().copied().find(|id| *id != "0").or(ids[0]).or(ids[1]),
    }
}

/// Знімок стану для звіряння; третє поле — принтер Klipper.
pub(super) type Snapshot = (DeviceId, Box<PrinterStatus>, bool);

/// Потік звіряння: читає диск, тож не в потоці інтерфейсу. Відповідає лише на зміни й
/// завершується, коли зникає `Sender`.
pub(super) fn watch() -> (mpsc::Sender<Snapshot>, async_mpsc::UnboundedReceiver<CloudMsg>) {
    let (tx, rx) = mpsc::channel::<Snapshot>();
    let (ui_tx, ui_rx) = async_mpsc::unbounded();
    let spawned = std::thread::Builder::new().name("prints".into()).spawn(move || {
        let mut last: Option<(DeviceId, Option<Current>)> = None;
        for (dev, status, klipper) in rx {
            let current = journal().observe(&seen(&dev, &status, klipper), now());
            let next = (dev, current);
            if last.as_ref() == Some(&next) {
                continue;
            }
            let (dev, current) = next.clone();
            if ui_tx.unbounded_send(CloudMsg::Current(dev, current.map(Box::new))).is_err() {
                break;
            }
            last = Some(next);
        }
    });
    if let Err(e) = spawned {
        log(&e);
    }
    (tx, ui_rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printer_status_becomes_a_journal_snapshot() {
        let dev = DeviceId::new("SYNTHETIC0000001");
        let status = PrinterStatus {
            gcode_state: Some("PAUSE".into()),
            subtask_name: Some("Door_plate_2".into()),
            gcode_file: Some("sub/Door_plate2.gcode".into()),
            total_layer_num: Some(80),
            mc_remaining_time: Some(83.0),
            subtask_id: Some("0".into()),
            task_id: Some("77".into()),
            ..Default::default()
        };
        let bambu = seen(&dev, &status, false);
        assert_eq!((bambu.state, bambu.name, bambu.layers), (State::Active, "Door_plate_2", Some(80)));
        assert_eq!((bambu.remaining_secs, bambu.task), (Some(4980), Some("77")));
        assert_eq!(seen(&dev, &status, true).name, "sub/Door_plate2.gcode");
        let with = |state: &str| PrinterStatus { gcode_state: Some(state.into()), subtask_id: Some("0".into()), ..Default::default() };
        assert_eq!(seen(&dev, &with("FINISH"), false).state, State::Over);
        assert_eq!(seen(&dev, &with("FINISH"), false).task, Some("0"));
        assert_eq!(seen(&dev, &with("OFFLINE"), false).state, State::Unknown);
        assert_eq!(seen(&dev, &PrinterStatus::default(), false).state, State::Unknown);
        assert_eq!(seen(&dev, &PrinterStatus::default(), false).task, None);
    }
}
