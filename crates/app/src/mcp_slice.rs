//! `slice_plate` у застосунку: коли виклик агента стає нарізкою вікна.
//!
//! Рушій і профілі виклику ті самі, що у вікні, — ріже спільний шлях [`crate::plate_slice`]. Інші — окрема
//! нарізка над знімком: агент отримує числа, а вікно лишається ненарізаним, бо друкувати такий
//! G-code як поточний проєкт небезпечно.

use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use anyhow::{Result, bail, ensure};
use gpui::Context;
pub(crate) use mcp::plate_fit::check_plate;
use mcp::session::SliceArgs;
use serde_json::Value;

use crate::{
    jobs::{JobKind, JobTarget, Progress},
    mcp::Access,
    plate_slice::{SliceBy, Waiter, apart_reason, window_note},
    workspace::Workspace,
};

/// Чекає на відповідь вікна або на відмову клієнта. Закритий канал — нарізку зупинено у вікні.
pub(crate) fn wait(rx: mpsc::Receiver<Result<Value>>, cancellation: &slicer::SliceCancellation) -> Result<Value> {
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) if cancellation.is_cancelled() => bail!("slice cancelled"),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!("slicing was stopped in Slicenv: the user cancelled it or started another one. Repeat slice_plate if the result is still needed")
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

/// Чи просить виклик саме те, що нарізало б вікно. `engine` тут — лише неактивний рушій
/// (`Session::other_engine`): активний викликач уже прибрав.
pub(crate) fn as_in_window(args: &SliceArgs, selection: &slicer::Selection) -> bool {
    args.engine.is_none() && [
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
        let same = as_in_window(&args, &self.selection) && self.window_can_slice();
        let running = self
            .live_slice_run()
            .map(|r| Running { plate: r.plate, current: r.stamp == self.slice_stamp(r.plate) });
        let waiter = Waiter { token: cancellation, reply };
        match plan(plate, same, self.fresh_plate_slice(plate).is_some(), running) {
            Plan::Reuse => self.reuse_plate_slice(plate, waiter, cx),
            Plan::Join => self.join_slice_run(waiter, cx),
            Plan::Busy(other) => {
                let text = format!("Slicenv is already slicing plate {other}: repeat the call when it is finished");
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
        ensure!(!self.engine_loading, "profiles are still loading: retry in a few seconds");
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
        let reason = apart_reason(&args);
        // Назви етапів — з каталогу активного рушія; іншому лишаються загальні.
        let words = self.engine_identity.clone().filter(|_| args.engine.is_none());
        let job = self.spawn_job(
            JobKind::McpSlice,
            JobTarget::any(),
            move || {
                let mut value = session.prepare_slice(args)?.run_cancellable(&cancellation)?;
                value["window"] = window_note(Some(reason));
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
            self.jobs.set_stage(job, crate::preview::slice_stage(token.clone(), words));
            self.jobs.on_cancel(job, move || token.cancel());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_windows_own_engine_and_profiles_make_a_window_slice() {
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
            engine: None,
        };
        // Інший рушій не стає нарізкою вікна й з тими самими профілями.
        assert!(!as_in_window(&SliceArgs { engine: Some("slicenv:blood".into()), ..args(None, None, None) }, &selection));
        assert!(as_in_window(&args(None, None, None), &selection));
        assert!(as_in_window(&args(Some("A1"), Some("0.20"), Some("PLA")), &selection));
        assert!(!as_in_window(&args(Some("P2S"), None, None), &selection));
        assert!(!as_in_window(&args(None, Some("0.12"), None), &selection));
        assert!(!as_in_window(&args(None, None, Some("PETG")), &selection));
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
        let (mesh, bed) = (project::Primitive::Cube.mesh(), ([0.0; 2], [256.0; 2]));
        let cube = project.add_mesh_object("куб", mesh, 1, [128.0; 2], bed.0, bed.1).unwrap();
        assert!(check_plate(&project, 1).is_ok());
        project.set_printable(cube, false).unwrap();
        assert!(check_plate(&project, 1).unwrap_err().to_string().contains("вимкнено"));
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
        assert!(wait(rx, &token).unwrap_err().to_string().contains("stopped in Slicenv"));
        let (tx, rx) = mpsc::channel();
        token.cancel();
        assert_eq!(wait(rx, &token).unwrap_err().to_string(), "slice cancelled");
        drop(tx);
    }
}
