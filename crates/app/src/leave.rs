//! Закриття вікна й вихід: незбережене не зникає мовчки.
//!
//! Кожен шлях, яким людина закриває вікно (хрестик у заголовку, запит системи, «Вийти»), сходиться в
//! [`Workspace::request_exit`]. Якщо є незбережені проєкти, а фоновий режим їх не втримає, вікно
//! лишається й показує один діалог з їхніми назвами. Коли питати вже нема кого (сеанс системи
//! завершується), усе незбережене записує чернетками `background`.
use std::{path::PathBuf, rc::Rc};

use gpui::{Context, SharedString, Window, div, prelude::*, px};

use crate::{
    save_flow::{SaveAction, SaveType},
    theme::zed,
    ui::{self, IconName, PrimaryAction as _},
    widgets::{ToastKind, modal},
    workspace::Workspace,
};

/// Стільки назв видно в діалозі; решта — рядком «…і ще N».
const NAMES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exit {
    /// Закрити вікно: з роботою у фоні процес лишається.
    Window,
    /// Завершити програму.
    Quit,
}

/// Людину питають про незбережене. Живе, доки відкрито діалог: закрито його — закриття скасовано.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Leaving {
    exit: Exit,
    /// Проєкти вже записуються; можливо, відкрито вибір файлу.
    saving: bool,
}

/// Незбережений проєкт відкритої вкладки.
pub(crate) struct Unsaved {
    pub document: u64,
    pub name: SharedString,
    /// Куди писати; `Dialog` — спершу спитати місце.
    pub save: SaveAction,
}

/// Повторний запит, доки питання відкрите: діалог той самий, але «Вийти» сильніше за «закрити вікно».
fn asked_again(leaving: Leaving, exit: Exit) -> Leaving {
    Leaving { exit: if exit == Exit::Quit { exit } else { leaving.exit }, ..leaving }
}

/// Назви для діалогу й скільки їх не вмістилося.
fn listed(names: Vec<SharedString>) -> (Vec<SharedString>, usize) {
    // Рядок «…і ще 1» займає стільки ж, як сама назва.
    if names.len() <= NAMES + 1 {
        return (names, 0);
    }
    let more = names.len() - NAMES;
    (names.into_iter().take(NAMES).collect(), more)
}

impl Workspace {
    /// Людина закриває вікно або виходить. Поле, у якому ще набирають, спершу віддає значення
    /// проєкту: інакше воно зникло б, а проєкт вважався б незміненим.
    pub(crate) fn request_exit(&mut self, exit: Exit, window: &mut Window, cx: &mut Context<Self>) {
        self.after_field(window, cx, move |this, window, cx| this.leave_or_ask(exit, window, cx));
    }

    fn leave_or_ask(&mut self, exit: Exit, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(leaving) = &mut self.leaving {
            *leaving = asked_again(*leaving, exit);
            window.activate_window();
            return;
        }
        if self.unsaved().is_empty() {
            return self.leave(exit, window, cx);
        }
        if crate::background::keeps_projects(&self.preferences) {
            // Вікно, що закривається у фон, пише чернетки саме; проєкти лишаються й у пам’яті.
            if exit == Exit::Window || self.move_to_drafts() {
                return self.leave(exit, window, cx);
            }
            self.toast(ToastKind::Error, crate::i18n::tr("Чернетку проєкту не записано"), cx);
        }
        self.open_app_modal(Rc::new(dialog), window, cx);
        self.leaving = Some(Leaving { exit, saving: false });
        // Запит міг прийти з трею, а вікно — бути згорнутим.
        window.activate_window();
    }

    fn leave(&mut self, exit: Exit, window: &mut Window, cx: &mut Context<Self>) {
        match exit {
            Exit::Window => window.remove_window(),
            Exit::Quit => crate::background::quit_now(cx),
        }
    }

    /// «Не зберігати»: те саме, що закрити без збереження кожну вкладку.
    fn discard_and_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(leaving) = self.leaving else { return };
        self.discard_unsaved();
        self.close_modal(cx);
        self.leave(leaving.exit, window, cx);
    }

    /// «Зберегти»: по черзі всі незбережені, для нових — з вибором місця. Скасований вибір, помилка
    /// запису чи закритий діалог лишають вікно відкритим.
    fn save_and_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &mut self.leaving {
            Some(leaving) if !leaving.saving => leaving.saving = true,
            _ => return,
        }
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(Some(next)) = this.update(cx, |this, _| this.unsaved().into_iter().next()) {
                let target = match next.save {
                    SaveAction::Silent(target) => Some(target),
                    SaveAction::Dialog { dir, name } => {
                        // Лише проєкт: STL не зберіг би того, що інакше зникне.
                        let Ok(answer) = cx.update(|window, _| {
                            crate::file_menu::prompt_save(window, "Зберегти проєкт", &dir, &name, &[SaveType::Project])
                        }) else {
                            return;
                        };
                        answer.await.map(|(path, _)| path)
                    }
                };
                let saved = this.update(cx, |this, cx| this.save_before_leaving(next.document, target, cx));
                if !matches!(saved, Ok(true)) {
                    return;
                }
            }
            this.update_in(cx, |this, window, cx| {
                let Some(leaving) = this.leaving else { return };
                this.close_modal(cx);
                this.leave(leaving.exit, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// `true` — записано, і людина досі хоче вийти.
    fn save_before_leaving(&mut self, document: u64, target: Option<PathBuf>, cx: &mut Context<Self>) -> bool {
        // Файл уже вибрано: проєкт записується й тоді, коли діалог тим часом закрили.
        let saved = target.is_some_and(|target| self.save_document(document, target, false, cx));
        if !saved && self.leaving.is_some() {
            self.close_modal(cx);
        }
        saved && self.leaving.is_some()
    }
}

fn dialog(ws: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let z = zed();
    let idle = ws.leaving.is_some_and(|l| !l.saving);
    let mut names: Vec<_> = ws.unsaved().into_iter().map(|u| u.name).collect();
    let body = div().p(px(14.)).flex().flex_col().gap(px(8.)).text_sm();
    let body = if names.len() == 1 {
        let name = names.remove(0);
        body.child(crate::tr_format!("Зберегти зміни в «{name}» перед закриттям?", name = name.as_ref()))
    } else {
        let (names, more) = listed(names);
        body.child(crate::i18n::tr("Зберегти зміни в цих проєктах перед закриттям?"))
            .child(div().flex().flex_col().gap(px(4.)).children(names.into_iter().map(|name| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(ui::icon(IconName::FileBox).flex_none().text_color(z.text_muted))
                    .child(div().min_w_0().truncate().child(name))
            })))
            .when(more > 0, |d| {
                d.child(div().text_color(z.text_muted).child(crate::tr_format!("…і ще {n}", n = more)))
            })
    };
    let footer = div()
        .flex()
        .gap(px(6.))
        .child(ui::ghost_button("exit-cancel", None, "Скасувати").h(px(28.)).on_click(cx.listener(|ws, _, _, cx| ws.close_modal(cx))))
        .child(
            ui::ghost_button("exit-discard", Some(IconName::Trash), "Не зберігати").h(px(28.))
                .border_1()
                .border_color(z.border_variant)
                .on_click(cx.listener(|ws, _, window, cx| ws.discard_and_leave(window, cx))),
        )
        .child(
            ui::accent_button("exit-save", IconName::Save, "Зберегти", idle)
                .on_primary(cx.listener(|ws, _, window, cx| ws.save_and_leave(window, cx))),
        );
    modal("Незбережені зміни", 460., body, Some(footer.into_any_element()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asking_again_keeps_the_dialog_and_never_weakens_quit() {
        let window = Leaving { exit: Exit::Window, saving: true };
        let quit = Leaving { exit: Exit::Quit, saving: true };
        assert_eq!(asked_again(window, Exit::Window), window);
        assert_eq!(asked_again(window, Exit::Quit), quit);
        assert_eq!(asked_again(quit, Exit::Window), quit);
    }

    #[test]
    fn long_list_says_how_many_are_hidden() {
        let names = |n: usize| (0..n).map(|i| SharedString::from(format!("{i}"))).collect::<Vec<_>>();
        assert_eq!(listed(names(2)), (names(2), 0));
        assert_eq!(listed(names(NAMES + 1)), (names(NAMES + 1), 0));
        assert_eq!(listed(names(NAMES + 2)), (names(NAMES), 2));
    }
}
