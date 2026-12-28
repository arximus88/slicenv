//! Супутні дані проєкту, які не є його вмістом: не впливають на `Project ==`, `Debug` (з нього
//! рахують ключі кешу нарізок), відбитки, undo й вхід рушія.
use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// Походження об’єкта, частини чи пластини в межах процесу. Нове значення — унікальне, копія й
/// знімок історії зберігають його, тож річ упізнають після перенумерації, дублювання й undo.
#[derive(Clone, Copy)]
pub struct Lineage(u64);

impl Lineage {
    /// Число для порівняння: `==` самої `Lineage` завжди істинне.
    pub fn id(self) -> u64 {
        self.0
    }
}

impl Default for Lineage {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Файл [`crate::CHAT_CHANGES`] прочитаного 3MF і те, що запише [`crate::Project::save_3mf`].
/// Рушієві (`save_3mf_for_engine`) не дістається.
#[derive(Clone, Default)]
pub struct SideNote(pub Option<Arc<[u8]>>);

macro_rules! not_content {
    ($type:ty) => {
        impl PartialEq for $type {
            fn eq(&self, _: &Self) -> bool {
                true
            }
        }
        impl Eq for $type {}
        impl fmt::Debug for $type {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("_")
            }
        }
    };
}
not_content!(Lineage);
not_content!(SideNote);
