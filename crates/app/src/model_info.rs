//! «Про модель…» у меню вкладки: що автор записав у 3MF (назва, автор, ліцензія, опис).
//!
//! Решту проєкту видно на місці: шлях — у підказці вкладки, профілі — у панелі «Друк», пластини й
//! об’єкти — у списку ліворуч.
use gpui::{Context, Window, div, prelude::*, px};

use crate::{ui, workspace::Workspace};

const FIELDS: [(&str, &str); 8] = [
    ("Title", "Назва"),
    ("Designer", "Автор"),
    ("License", "Ліцензія"),
    ("CreationDate", "Створено"),
    ("ModificationDate", "Змінено"),
    ("Description", "Опис"),
    ("ProfileTitle", "Профіль моделі"),
    ("ProfileDescription", "Опис профілю"),
];

/// Опис із чужого файлу може містити екранований HTML: лишається сам текст.
fn plain(text: &str) -> String {
    let decoded = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    let mut plain = String::new();
    let mut in_tag = false;
    for ch in decoded.chars() {
        match ch {
            '<' => {
                in_tag = true;
                plain.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => plain.push(ch),
            _ => {}
        }
    }
    plain.trim().to_owned()
}

impl Workspace {
    fn model_info(&self) -> Vec<(&'static str, String)> {
        let Some(project) = &self.project else { return Vec::new() };
        FIELDS
            .iter()
            .filter_map(|(key, label)| Some((*label, plain(project.metadata.get(*key)?))))
            .filter(|(_, text)| !text.is_empty())
            .collect()
    }

    pub(crate) fn has_model_info(&self) -> bool {
        !self.model_info().is_empty()
    }

    pub(crate) fn open_model_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.model_info();
        self.open_modal(
            std::rc::Rc::new(move |_, _, _| {
                let rows = rows.iter().map(|(label, text)| {
                    ui::prop_row(*label, div().min_w_0().whitespace_normal().text_sm().child(text.clone()))
                        .flex_none()
                        .py(px(4.))
                        .items_start()
                });
                let body = div()
                    .id("model-info")
                    .flex()
                    .flex_col()
                    .py(px(8.))
                    .max_h(px(480.))
                    .overflow_y_scroll()
                    .children(rows);
                crate::widgets::modal("Про модель", 520., body, None)
            }),
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn descriptions_lose_markup_but_not_words() {
        assert_eq!(plain("&lt;p&gt;Ваза &amp; кришка&lt;/p&gt;"), "Ваза & кришка");
        assert_eq!(plain("просто текст"), "просто текст");
    }
}
