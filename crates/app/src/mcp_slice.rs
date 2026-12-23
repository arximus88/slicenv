//! `slice_plate` у застосунку: коли виклик агента стає нарізкою вікна.
//!
//! Профілі виклику ті самі, що у вікні, — ріже спільний шлях [`crate::plate_slice`]. Інші — окрема
//! нарізка над знімком: агент отримує числа, а вікно лишається ненарізаним, бо друкувати такий
//! G-code як поточний проєкт небезпечно.

use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use anyhow::{Result, bail, ensure};
use gpui::Context;
use mcp::session::SliceArgs;
use serde_json::Value;

use crate::{
    jobs::{JobKind, JobTarget, Progress},
    mcp::Access,
    plate_slice::{OTHER_PROFILES, SliceBy, Waiter, window_note},
    workspace::Workspace,
};

/// Чекає на відповідь вікна або на відмову клієнта. Закритий канал — нарізку зупинено у вікні.
pub(crate) fn wait(rx: mpsc::Receiver<Result<Value>>, cancellation: &slicer::SliceCancellation) -> Result<Value> {
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) if cancellation.is_cancelled() => bail!("нарізку скасовано"),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!("нарізку зупинено в Slicenv: людина скасувала її або почала свою. Повтори slice_plate, якщо результат ще потрібен")
            }
        }
    }
}

/// Нарізка вікна, що вже йде.
#[derive(Clone, Copy)]
struct Running {
    plate: u32,
    /// Її входи — поточний стан вікна.
    current: bool,
}

#[derive(Debug, PartialEq)]
enum Plan {
    /// Віддати чинну нарізку вікна.
    Reuse,
    /// Дочекатися нарізки, що йде.
    Join,
    /// Рушій зайнятий нарізкою цієї пластини для людини чи іншого агента.
    Busy(u32),
    /// Нарізати як вікно.
    Window,
    /// Нарізати лише для агента.
    Apart,
}

fn plan(plate: u32, same_profiles: bool, sliced: bool, running: Option<Running>) -> Plan {
    match running {
        _ if same_profiles && sliced => Plan::Reuse,
        Some(run) if same_profiles && run.current && run.plate == plate => Plan::Join,
        Some(run) => Plan::Busy(run.plate),
        None if same_profiles => Plan::Window,
        None => Plan::Apart,
    }
}

/// Чи є на пластині що різати: рушій про порожню каже лише «файл не прочитано».
pub(crate) fn check_plate(project: &project::Project, plate: u32) -> Result<()> {
    ensure!(project.plates.iter().any(|p| p.index == plate), "немає пластини {plate}");
    let placed = project.objects.iter().flat_map(|o| &o.instances).any(|i| i.plate == Some(plate));
    ensure!(placed, "пластина {plate} порожня: спершу add_model");
    Ok(())
}

pub(crate) fn same_profiles(args: &SliceArgs, selection: &slicer::Selection) -> bool {
    [
        (&args.machine, &selection.machine),
        (&args.process, &selection.process),
        (&args.filament, &selection.filament),
    ]
    .into_iter()
    .all(|(asked, selected)| asked.as_ref().is_none_or(|a| a == selected))
}

impl Workspace {
    /// `cancellation` — від MCP-сервера: `notifications/cancelled` клієнта припиняє очікування, а
    /// сервер читає з нього прогрес для `notifications/progress`.
    pub(crate) fn mcp_slice(
        &mut self,
        args: SliceArgs,
        cancellation: slicer::SliceCancellation,
        access: Access,
        reply: mpsc::Sender<Result<Value>>,
        cx: &mut Context<Self>,
    ) {
        let plate = args.plate;
        if let Err(err) = self.mcp_slice_check(plate) {
            let _ = reply.send(Err(err));
            return;
        }
        // Без рушія чи профілів у вікні ріже лише сесія агента (або пояснює, чого бракує).
        let same = same_profiles(&args, &self.selection) && self.window_can_slice();
        let running = self
            .live_slice_run()
            .map(|r| Running { plate: r.plate, current: r.stamp == self.slice_stamp(r.plate) });
        let waiter = Waiter { token: cancellation, reply };
        match plan(plate, same, self.fresh_plate_slice(plate).is_some(), running) {
            Plan::Reuse => self.reuse_plate_slice(plate, waiter, cx),
            Plan::Join => self.join_slice_run(waiter, cx),
            Plan::Busy(other) => {
                let text = format!("у Slicenv уже йде нарізка пластини {other}: дочекайся її та повтори slice_plate");
                let _ = waiter.reply.send(Err(anyhow::anyhow!(text)));
            }
            Plan::Window => {
                self.abort_abandoned_slice();
                self.run_plate_slice(plate, SliceBy::Agent { remote: access.remote }, vec![waiter], cx);
            }
            Plan::Apart => {
                self.abort_abandoned_slice();
                self.slice_apart(args, waiter, access, cx);
            }
        }
    }

    /// Нарізка, від якої всі агенти вже відмовились, але рушій ще не зупинено.
    fn abort_abandoned_slice(&mut self) {
        if self.slicing() {
            self.abort_slice();
        }
    }

    fn mcp_slice_check(&self, plate: u32) -> Result<()> {
        ensure!(!self.engine_loading, "профілі ще завантажуються: повтори за кілька секунд");
        if let Some(project) = &self.project {
            check_plate(project, plate)?;
        }
        Ok(())
    }

    /// Чи є у вікна все для нарізки (крім вільного рушія).
    fn window_can_slice(&self) -> bool {
        self.project.is_some()
            && self.path.is_some()
            && self.engine.is_some()
            && self.presets.is_some()
            && ![&self.selection.machine, &self.selection.process, &self.selection.filament]
                .iter()
                .any(|name| name.is_empty())
    }

    /// Нарізка лише для агента: вікно про результат не дізнається.
    fn slice_apart(&mut self, args: SliceArgs, waiter: Waiter, access: Access, cx: &mut Context<Self>) {
        let Waiter { token, reply } = waiter;
        let mut session = match self.mcp_snapshot(access) {
            Ok(session) => session,
            Err(err) => {
                let _ = reply.send(Err(err));
                return;
            }
        };
        let cancellation = token.clone();
        let job = self.spawn_job(
            JobKind::McpSlice,
            JobTarget::any(),
            move || {
                let mut value = session.prepare_slice(args)?.run_cancellable(&cancellation)?;
                value["window"] = window_note(Some(OTHER_PROFILES));
                Ok(value)
            },
            move |_, result, _, _| {
                let _ = reply.send(result);
            },
            cx,
        );
        if let Some(job) = job {
            let progress = token.clone();
            let progress: Progress = Arc::new(move || progress.progress());
            self.jobs.set_progress(job, progress);
            self.jobs.set_stage(job, crate::preview::slice_stage(token.clone(), self.engine_identity.clone()));
            self.jobs.on_cancel(job, move || token.cancel());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_windows_own_profiles_make_a_window_slice() {
        let selection = slicer::Selection {
            machine: "A1".into(),
            process: "0.20".into(),
            filament: "PLA".into(),
            bed_type: "Textured PEI Plate".into(),
        };
        let args = |machine: Option<&str>, process: Option<&str>, filament: Option<&str>| SliceArgs {
            plate: 1,
            machine: machine.map(Into::into),
            process: process.map(Into::into),
            filament: filament.map(Into::into),
        };
        assert!(same_profiles(&args(None, None, None), &selection));
        assert!(same_profiles(&args(Some("A1"), Some("0.20"), Some("PLA")), &selection));
        assert!(!same_profiles(&args(Some("P2S"), None, None), &selection));
        assert!(!same_profiles(&args(None, Some("0.12"), None), &selection));
        assert!(!same_profiles(&args(None, None, Some("PETG")), &selection));
    }

    #[test]
    fn a_running_or_fresh_slice_is_shared_and_never_replaced() {
        let run = |plate, current| Some(Running { plate, current });
        assert_eq!(plan(1, true, false, None), Plan::Window);
        assert_eq!(plan(1, false, false, None), Plan::Apart);
        assert_eq!(plan(1, true, true, None), Plan::Reuse);
        // Чужі профілі: чинна нарізка вікна — не відповідь.
        assert_eq!(plan(1, false, true, None), Plan::Apart);
        assert_eq!(plan(1, true, true, run(2, true)), Plan::Reuse);
        assert_eq!(plan(1, true, false, run(1, true)), Plan::Join);
        assert_eq!(plan(1, true, false, run(1, false)), Plan::Busy(1));
        assert_eq!(plan(1, true, false, run(2, true)), Plan::Busy(2));
        assert_eq!(plan(1, false, false, run(1, true)), Plan::Busy(1));
    }

    #[test]
    fn an_empty_or_missing_plate_is_refused_before_the_engine() {
        let mut project = project::Project::default();
        project.add_plate("").unwrap();
        assert!(check_plate(&project, 1).unwrap_err().to_string().contains("порожня"));
        assert!(check_plate(&project, 2).unwrap_err().to_string().contains("немає"));
    }

    #[test]
    fn waiting_ends_with_the_answer_the_cancel_or_the_window() {
        let token = slicer::SliceCancellation::default();
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(Value::from(1))).unwrap();
        assert_eq!(wait(rx, &token).unwrap(), 1);
        let (tx, rx) = mpsc::channel();
        drop(tx);
        assert!(wait(rx, &token).unwrap_err().to_string().contains("зупинено в Slicenv"));
        let (tx, rx) = mpsc::channel();
        token.cancel();
        assert_eq!(wait(rx, &token).unwrap_err().to_string(), "нарізку скасовано");
        drop(tx);
    }
}
