//! StatusNotifierItem через `ksni` (zbus, без GTK).
use super::{Badge, Command, Shown, View, icon};
use ksni::{
    MenuItem, OfflineReason, ToolTip,
    blocking::TrayMethods as _,
    menu::{CheckmarkItem, StandardItem},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

pub struct Tray(mpsc::Sender<View>);

impl Tray {
    pub fn start(view: View, commands: async_channel::Sender<Command>) -> Option<Self> {
        let (views, updates) = mpsc::channel::<View>();
        // D-Bus може відповідати довго (шина чи панель зависла) — не на потоці інтерфейсу.
        std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || {
                let offline = Arc::new(AtomicBool::new(false));
                let item =
                    Item { icons: icons(view.badge), view, commands: commands.clone(), offline: offline.clone() };
                let handle = item
                    // Ім’я на шині в Flatpak закрите, а панелі досить адреси з’єднання.
                    .disable_dbus_name(std::env::var_os("FLATPAK_ID").is_some())
                    // Панель може з’явитися згодом: автозапуск, перезапуск GNOME Shell, нове розширення.
                    .assume_sni_available(true)
                    .spawn();
                let handle = match handle {
                    Ok(handle) => handle,
                    Err(err) => {
                        eprintln!("[tray] {err}");
                        let _ = commands.send_blocking(Command::Shown(Shown::No));
                        return;
                    }
                };
                // Панелі не було від початку — `Shown::No` уже надіслав `watcher_offline`.
                if !offline.load(Ordering::Acquire) {
                    let _ = commands.send_blocking(Command::Shown(Shown::Yes));
                }
                while let Ok(view) = updates.recv() {
                    let updated = handle.update(|item: &mut Item| {
                        if item.view.badge != view.badge {
                            item.icons = icons(view.badge);
                        }
                        item.view = view;
                    });
                    if updated.is_none() {
                        return;
                    }
                }
                handle.shutdown().wait();
            })
            .ok()?;
        Some(Self(views))
    }

    pub fn update(&self, view: View) {
        let _ = self.0.send(view);
    }
}

fn icons(badge: Badge) -> Vec<ksni::Icon> {
    [22, 32, 48, 64]
        .map(|size| {
            let mut data = icon(size, badge).into_vec();
            for pixel in data.as_chunks_mut::<4>().0 {
                pixel.rotate_right(1);
            }
            ksni::Icon { width: size as i32, height: size as i32, data }
        })
        .into()
}

struct Item {
    view: View,
    icons: Vec<ksni::Icon>,
    commands: async_channel::Sender<Command>,
    offline: Arc<AtomicBool>,
}

impl Item {
    fn send(&self, command: impl FnOnce(Option<String>) -> Command) {
        // KDE надсилає дозвіл поруч із подією, інколи на мить пізніше.
        let token = ksni::current_xdg_activation_token().or_else(|| {
            std::thread::sleep(std::time::Duration::from_millis(1));
            ksni::current_xdg_activation_token()
        });
        let _ = self.commands.try_send(command(token));
    }
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        crate::APP_ID.into()
    }
    fn title(&self) -> String {
        "Slicenv".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icons.clone()
    }
    fn tool_tip(&self) -> ToolTip {
        ToolTip { title: "Slicenv".into(), description: self.view.status.clone(), ..Default::default() }
    }
    fn activate(&mut self, _: i32, _: i32) {
        self.send(Command::Open);
    }
    fn watcher_online(&self) {
        let _ = self.commands.try_send(Command::Shown(Shown::Yes));
    }
    fn watcher_offline(&self, reason: OfflineReason) -> bool {
        eprintln!("[tray] no StatusNotifierWatcher: {reason:?}");
        self.offline.store(true, Ordering::Release);
        let _ = self.commands.try_send(Command::Shown(Shown::No));
        true
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let v = &self.view;
        let item = |label: &str, run: fn(&mut Self)| {
            StandardItem { label: label.into(), activate: Box::new(run), ..Default::default() }.into()
        };
        vec![
            StandardItem { label: v.status.clone(), enabled: false, ..Default::default() }.into(),
            MenuItem::Separator,
            item(&v.open, |t| t.send(Command::Open)),
            item(&v.new_project, |t| t.send(Command::NewProject)),
            CheckmarkItem {
                label: v.relay.clone(),
                checked: v.relay_on,
                activate: Box::new(|t: &mut Self| t.send(Command::ToggleRelay)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            item(&v.quit, |t| t.send(|_| Command::Quit)),
        ]
    }
}
