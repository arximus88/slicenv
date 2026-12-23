//! Іконка в треї: Linux — StatusNotifierItem (`linux.rs`), Windows — область сповіщень
//! (`windows.rs`). На macOS трею немає, тож і робота у фоні там вимкнена.
//!
//! Іконка живе у власному потоці й надсилає [`Command`]; [`View`] до неї приходить готовим: з
//! перекладеними підписами. Стан зв’язку видно формою позначки, а не лише кольором.
#![cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]

#[cfg(target_os = "linux")]
#[path = "tray/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "tray/windows.rs"]
mod platform;

/// Чи вміє Slicenv на цій ОС жити без вікна.
pub const SUPPORTED: bool = cfg!(any(target_os = "linux", windows));

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Разом із дозволом Wayland на фокус, якщо панель його дала.
    Open(Option<String>),
    NewProject(Option<String>),
    ToggleRelay(Option<String>),
    Quit,
    /// Система показує іконку чи ні.
    Shown(Shown),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// Ще не відомо.
    Starting,
    Yes,
    /// Показувати нікому: GNOME без розширення AppIndicator, немає панелі чи шини D-Bus.
    No,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    /// Галочка.
    Connected,
    /// Знак оклику: зв’язку немає, хоч він увімкнений.
    Problem,
    /// Риска: вимкнено.
    Off,
}

/// Що показує трей.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub badge: Badge,
    /// «Зв’язок із claude.ai: підключено».
    pub status: String,
    pub open: String,
    pub new_project: String,
    pub relay: String,
    pub relay_on: bool,
    pub quit: String,
}

/// Іконка існує, доки живе це значення.
pub struct Tray {
    #[cfg(any(target_os = "linux", windows))]
    inner: platform::Tray,
}

impl Tray {
    /// Не чекає на систему: чи видно іконку, скаже [`Command::Shown`].
    pub fn start(view: View, commands: async_channel::Sender<Command>) -> Option<Self> {
        #[cfg(any(target_os = "linux", windows))]
        return platform::Tray::start(view, commands).map(|inner| Self { inner });
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (view, commands);
            None
        }
    }

    pub fn update(&self, view: View) {
        #[cfg(any(target_os = "linux", windows))]
        self.inner.update(view);
        #[cfg(not(any(target_os = "linux", windows)))]
        let _ = view;
    }
}

/// Іконка застосунку `size`×`size` з позначкою стану в куті, RGBA.
fn icon(size: u32, badge: Badge) -> image::RgbaImage {
    static BASE: std::sync::OnceLock<image::RgbaImage> = std::sync::OnceLock::new();
    let base = BASE.get_or_init(|| {
        image::load_from_memory_with_format(include_bytes!("../../assets/app/tray.png"), image::ImageFormat::Png)
            .expect("вшита іконка трею")
            .into_rgba8()
    });
    let mut icon = image::imageops::resize(base, size, size, image::imageops::FilterType::Triangle);
    // Вимкнено — іконка ще й бліда.
    if badge == Badge::Off {
        for pixel in icon.pixels_mut() {
            pixel[3] = (f32::from(pixel[3]) * 0.6) as u8;
        }
    }
    let s = size as f32;
    let radius = s * 0.27;
    let center = s - radius;
    let stroke = radius * 0.17;
    let color = match badge {
        Badge::Connected => [30u8, 142, 62],
        Badge::Problem => [200, 90, 0],
        Badge::Off => [95, 99, 104],
    };
    // Відстань від точки до відрізка в одиницях радіуса позначки.
    let segment = |x: f32, y: f32, a: (f32, f32), b: (f32, f32)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let t = (((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
        (x - a.0 - t * dx).hypot(y - a.1 - t * dy)
    };
    for (px, py, pixel) in icon.enumerate_pixels_mut() {
        let (x, y) = (px as f32 + 0.5 - center, py as f32 + 0.5 - center);
        let (u, v) = (x / radius, y / radius);
        let mark = match badge {
            Badge::Connected => segment(u, v, (-0.45, 0.05), (-0.12, 0.38)).min(segment(u, v, (-0.12, 0.38), (0.48, -0.32))),
            Badge::Problem => segment(u, v, (0., -0.55), (0., 0.1)).min(segment(u, v, (0., 0.5), (0., 0.501))),
            Badge::Off => segment(u, v, (-0.5, 0.), (0.5, 0.)),
        } * radius;
        let disc = (radius - x.hypot(y) + 0.5).clamp(0., 1.);
        let glyph = (stroke - mark + 0.5).clamp(0., 1.);
        for (channel, value) in color.into_iter().enumerate() {
            let shown = f32::from(value) * (1. - glyph) + 255. * glyph;
            pixel[channel] = (f32::from(pixel[channel]) * (1. - disc) + shown * disc) as u8;
        }
        pixel[3] = pixel[3].max((disc * 255.) as u8);
    }
    icon
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Стани розрізняє форма: у відтінках сірого іконки теж різні.
    #[test]
    fn states_differ_without_colour() {
        let gray = |badge| {
            let icon = icon(32, badge);
            icon.pixels().map(|p| (u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])) / 3).collect::<Vec<_>>()
        };
        let all = [Badge::Connected, Badge::Problem, Badge::Off].map(gray);
        for (a, b) in [(0, 1), (0, 2), (1, 2)] {
            let different = all[a].iter().zip(&all[b]).filter(|(x, y)| x.abs_diff(**y) > 60).count();
            assert!(different > 12, "{a} і {b}: {different}");
        }
    }
}
