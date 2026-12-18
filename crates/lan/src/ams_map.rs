//! Прототип AMS-мапінгу (аудит IDEAS, III.3): підбір лотків AMS під філаменти нарізки
//! за типом матеріалу й кольором. Чисті функції без побічних ефектів і без залежностей
//! від `lan`/`cloud`: у друк ще НЕ підключено (потрібна перевірка на живому принтері з AMS).
//!
//! Звідки ідеї (Bambu Studio, лише читання `~/Projects/ref/BambuStudio`):
//! - `src/slic3r/GUI/DeviceCore/DevMapping.cpp`, `DevMappingUtil::ams_filament_mapping` —
//!   матриця відстаней «філамент нарізки × лоток принтера», тип матеріалу — жорсткий
//!   фільтр (`is_type_match`), колір — відстань у Lab; далі жадібний вибір глобально
//!   найменшої відстані серед ще не зайнятих лотків, а якщо вільних нема — повторний
//!   прохід із дозволом перевикористати зайнятий лоток. Порожні лотки відсіюються
//!   (`is_valid_mapping_result(..., check_empty_slot = true)`). Ідентифікатор лотка —
//!   `ams_id * 4 + tray_id`, зовнішні котушки — 254/255 (`VIRTUAL_TRAY_MAIN_ID`/`DEPUTY`).
//! - `src/slic3r/GUI/DeviceManager.cpp`, `calc_color_distance` — sRGB → Lab і відстань
//!   кольору (там DeltaE76); `src/slic3r/Utils/ColorSpaceConvert.cpp`, `RGB2Lab`,
//!   `DeltaE00`, `DeltaE76` — перетворення кольору й формули відстаней.
//! - `src/slic3r/GUI/DeviceCore/DevFilaSystem.cpp`, `DevAmsTray::get_filament_type` —
//!   нормалізація службових назв (`Sup.PLA` → `PLA-S`, `Support W` → `PLA-S`,
//!   `Support G` → `PA-S`); `MachineObject::setting_id_to_type` (`DeviceManager.cpp`)
//!   підставляє тип із системного пресета за `tray_info_idx`.
//! - `src/slic3r/GUI/AmsMappingPopupUpdate.cpp`, `AmsMapingPopup::update_items_check_state`
//!   — лише показ результату в діалозі, алгоритму не містить.
//!
//! Відхилення від Bambu (свідомі, для прототипу):
//! 1. Відстань кольору — **CIEDE2000** (Sharma, Wu, Dalal, 2005) замість DeltaE76:
//!    рівномірніше сприйняття різниці кольорів, особливо в темних і насичених тонах.
//! 2. Тип матеріалу порівнюється без урахування регістру й зайвих пробілів
//!    (`" pla "` = `"PLA"`); Bambu порівнює рядки точно (`filaments[i].type != tray.type`).
//!    Підтипи на кшталт `PLA-S` (support PLA) чи `PLA Silk` лишаються ОКРЕМИМИ типами,
//!    як і в Bambu: `PLA Silk` у Bambu — це `tray_type = "PLA"` + `tray_sub_brands = "Silk"`,
//!    а `PLA-S` — інший тип пресета. Службові аліаси `Sup.PLA`/`Support W`/`Support G`
//!    зведено до `PLA-S`/`PA-S`, як у `DevAmsTray::get_filament_type`.
//! 3. Немає полів `filament_id`/`setting_id`/`remain`, тож немає пріоритету підкласу
//!    пресета й вибору залишку котушки при рівній відстані: рівні відстані розв’язуються
//!    детерміновано — менший номер філаменту нарізки, потім менший `id` лотка.
//! 4. Немає понять двох сопел (`H2D`), `AMS Lite` зі змішаними слотами та `N3S`:
//!    приймаються вже готові глобальні `id` лотків (`ams * 4 + tray`, 254/255 — зовнішні).
//! 5. Не враховується `alpha` кольору (прозорість) і `tray_color` у форматі RGBA: колір
//!    передається як готовий `[r, g, b]`.

/// Потрібний філамент нарізки.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedFilament {
    /// Номер філаменту в нарізці, з 0 (лише для читача; порядок результату — порядок
    /// елементів вхідного зрізу).
    pub slot: usize,
    /// Тип матеріалу: `PLA`, `PETG`, `ABS`, `PLA-S`…
    pub kind: String,
    /// Колір sRGB: `[r, g, b]`.
    pub color: [u8; 3],
}

/// Лоток AMS або зовнішня котушка принтера.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tray {
    /// Глобальний індекс лотка, як у Bambu: `ams * 4 + tray`; зовнішня котушка — 254/255.
    pub id: i32,
    /// Тип матеріалу зі звіту принтера (`tray_type`).
    pub kind: String,
    /// Колір sRGB: `[r, g, b]`.
    pub color: [u8; 3],
    /// Лоток порожній або дані ще не готові — не береться.
    pub empty: bool,
}

/// sRGB (0..=255) → CIE Lab (D65, 2°). Білий → `L = 100`, `a ≈ b ≈ 0`; чорний → усі нулі.
pub fn srgb_to_lab(rgb: [u8; 3]) -> [f64; 3] {
    let lin = |c: u8| {
        let v = f64::from(c) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = (lin(rgb[0]), lin(rgb[1]), lin(rgb[2]));
    // sRGB → XYZ D65 (IEC 61966-2-1).
    let x = 0.4124564 * r + 0.3575761 * g + 0.1804375 * b;
    let y = 0.2126729 * r + 0.7151522 * g + 0.0721750 * b;
    let z = 0.0193339 * r + 0.1191920 * g + 0.9503041 * b;
    // D65 біла точка.
    let (xn, yn, zn) = (0.95047, 1.0, 1.08883);
    let f = |t: f64| {
        if t > 216.0 / 24389.0 {
            t.cbrt()
        } else {
            (24389.0 / 27.0 * t + 16.0) / 116.0
        }
    };
    let (fx, fy, fz) = (f(x / xn), f(y / yn), f(z / zn));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// CIEDE2000 (kL = kC = kH = 1) між двома кольорами Lab.
/// Формула й крайні випадки — за Sharma, Wu, Dalal (2005), «The CIEDE2000
/// Color-Difference Formula: Implementation Notes, Supplementary Test Data, and
/// Mathematical Observations», Color Research & Application 30(1), 21–30.
pub fn delta_e00(lab1: [f64; 3], lab2: [f64; 3]) -> f64 {
    let [l1, a1, b1] = lab1;
    let [l2, a2, b2] = lab2;

    let c1 = (a1 * a1 + b1 * b1).sqrt();
    let c2 = (a2 * a2 + b2 * b2).sqrt();
    let c_bar = (c1 + c2) / 2.0;
    let c_bar7 = c_bar.powi(7);
    let g = 0.5 * (1.0 - (c_bar7 / (c_bar7 + 25.0_f64.powi(7))).sqrt());

    let a1p = (1.0 + g) * a1;
    let a2p = (1.0 + g) * a2;
    let c1p = (a1p * a1p + b1 * b1).sqrt();
    let c2p = (a2p * a2p + b2 * b2).sqrt();

    let hue = |b: f64, ap: f64| -> f64 {
        if b == 0.0 && ap == 0.0 {
            0.0
        } else {
            let h = b.atan2(ap).to_degrees();
            if h < 0.0 { h + 360.0 } else { h }
        }
    };
    let h1p = hue(b1, a1p);
    let h2p = hue(b2, a2p);

    let dlp = l2 - l1;
    let dcp = c2p - c1p;
    let dhp = if c1p * c2p == 0.0 {
        0.0
    } else {
        let d = h2p - h1p;
        if d > 180.0 {
            d - 360.0
        } else if d < -180.0 {
            d + 360.0
        } else {
            d
        }
    };
    let dhp_big = 2.0 * (c1p * c2p).sqrt() * (dhp.to_radians() / 2.0).sin();

    let l_bar = (l1 + l2) / 2.0;
    let c_bar_p = (c1p + c2p) / 2.0;
    let h_bar_p = if c1p * c2p == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= 180.0 {
        (h1p + h2p) / 2.0
    } else if h1p + h2p < 360.0 {
        (h1p + h2p + 360.0) / 2.0
    } else {
        (h1p + h2p - 360.0) / 2.0
    };

    let t = 1.0 - 0.17 * (h_bar_p - 30.0).to_radians().cos()
        + 0.24 * (2.0 * h_bar_p).to_radians().cos()
        + 0.32 * (3.0 * h_bar_p + 6.0).to_radians().cos()
        - 0.20 * (4.0 * h_bar_p - 63.0).to_radians().cos();

    let d_theta = 30.0 * (-((h_bar_p - 275.0) / 25.0).powi(2)).exp();
    let c_bar_p7 = c_bar_p.powi(7);
    let rc = 2.0 * (c_bar_p7 / (c_bar_p7 + 25.0_f64.powi(7))).sqrt();
    let sl = 1.0 + 0.015 * (l_bar - 50.0).powi(2) / (20.0 + (l_bar - 50.0).powi(2)).sqrt();
    let sc = 1.0 + 0.045 * c_bar_p;
    let sh = 1.0 + 0.015 * c_bar_p * t;
    let rt = -(2.0 * d_theta).to_radians().sin() * rc;

    let tl = dlp / sl;
    let tc = dcp / sc;
    let th = dhp_big / sh;
    (tl * tl + tc * tc + th * th + rt * tc * th).max(0.0).sqrt()
}

/// Відстань CIEDE2000 між двома кольорами sRGB.
pub fn color_distance(a: [u8; 3], b: [u8; 3]) -> f64 {
    delta_e00(srgb_to_lab(a), srgb_to_lab(b))
}

/// Нормалізація типу матеріалу: без регістру й зайвих пробілів, службові аліаси
/// Bambu (`Sup.PLA`, `Support W`, `Support G`, `Support`) — як у `DevAmsTray::get_filament_type`.
fn normalize_kind(kind: &str) -> String {
    let upper = kind
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase();
    match upper.as_str() {
        "SUP.PLA" | "SUPPORT W" | "SUPPORT" => "PLA-S".to_owned(),
        "SUP.PA" | "SUPPORT G" => "PA-S".to_owned(),
        "SUP.ABS" => "ABS-S".to_owned(),
        _ => upper,
    }
}

/// Підбір лотка для кожного потрібного філаменту: `Some(id)` — глобальний `id` лотка,
/// `None` — відповідного матеріалу немає (усі лотки порожні або іншого типу).
///
/// Жадібно за найменшою відстанню CIEDE2000 глобально по всіх ще не зіставлених
/// філаментах і вільних лотках того самого типу; якщо вільних лотків не лишилося,
/// дозволяється перевикористати вже зайнятий лоток (як у Bambu). Порожні лотки
/// ігноруються. Результат — паралельно до `need`.
pub fn map_filaments(need: &[NeedFilament], trays: &[Tray]) -> Vec<Option<i32>> {
    let mut out = vec![None; need.len()];
    if need.is_empty() {
        return out;
    }
    let need_kinds: Vec<String> = need.iter().map(|n| normalize_kind(&n.kind)).collect();
    let tray_kinds: Vec<String> = trays.iter().map(|t| normalize_kind(&t.kind)).collect();
    let need_lab: Vec<[f64; 3]> = need.iter().map(|n| srgb_to_lab(n.color)).collect();
    let tray_lab: Vec<[f64; 3]> = trays.iter().map(|t| srgb_to_lab(t.color)).collect();

    // Відстані лише для сумісних за типом і не порожніх лотків.
    let dist = |i: usize, j: usize| -> Option<f64> {
        let t = &trays[j];
        if t.empty || need_kinds[i] != tray_kinds[j] {
            return None;
        }
        Some(delta_e00(need_lab[i], tray_lab[j]))
    };

    let mut used = vec![false; trays.len()];
    let mut done = vec![false; need.len()];
    let mut left = need.len();

    // Вибір глобально найкращої пари (філамент, лоток) серед дозволених лотків.
    // Рівні відстані: менший номер філаменту, потім менший id лотка.
    let pick = |done: &[bool], used: &[bool], allow_used: bool| -> Option<(usize, usize, f64)> {
        let mut best: Option<(usize, usize, f64)> = None;
        for i in 0..need.len() {
            if done[i] {
                continue;
            }
            for j in 0..trays.len() {
                if !allow_used && used[j] {
                    continue;
                }
                let Some(d) = dist(i, j) else { continue };
                let better = match best {
                    None => true,
                    Some((bi, bj, bd)) => {
                        d < bd
                            || (d == bd
                                && (i < bi || (i == bi && trays[j].id < trays[bj].id)))
                    }
                };
                if better {
                    best = Some((i, j, d));
                }
            }
        }
        best
    };

    while left > 0 {
        // Спершу — лише вільні лотки; якщо таких пар немає — перевикористати зайнятий.
        let Some((i, j, _)) = pick(&done, &used, false).or_else(|| pick(&done, &used, true))
        else {
            break;
        };
        out[i] = Some(trays[j].id);
        done[i] = true;
        used[j] = true;
        left -= 1;
    }
    out
}

/// Те саме, що [`map_filaments`], але у формі `ams_mapping` прошивки Bambu:
/// `-1` замість `None`.
pub fn ams_mapping(need: &[NeedFilament], trays: &[Tray]) -> Vec<i32> {
    map_filaments(need, trays)
        .into_iter()
        .map(|v| v.unwrap_or(-1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fil(slot: usize, kind: &str, color: [u8; 3]) -> NeedFilament {
        NeedFilament { slot, kind: kind.to_owned(), color }
    }
    fn tray(id: i32, kind: &str, color: [u8; 3]) -> Tray {
        Tray { id, kind: kind.to_owned(), color, empty: false }
    }

    /// Еталонні пари Lab і ΔE00 зі статті Sharma, Wu, Dalal (2005), таблиця 1 (34 пари).
    const SHARMA: [([f64; 3], [f64; 3], f64); 34] = [
        ([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485], 2.0425),
        ([50.0, 3.1571, -77.2803], [50.0, 0.0, -82.7485], 2.8615),
        ([50.0, 2.8361, -74.0200], [50.0, 0.0, -82.7485], 3.4412),
        ([50.0, -1.3802, -84.2814], [50.0, 0.0, -82.7485], 1.0000),
        ([50.0, -1.1848, -84.8006], [50.0, 0.0, -82.7485], 1.0000),
        ([50.0, -0.9009, -85.5211], [50.0, 0.0, -82.7485], 1.0000),
        ([50.0, 0.0, 0.0], [50.0, -1.0, 2.0], 2.3669),
        ([50.0, -1.0, 2.0], [50.0, 0.0, 0.0], 2.3669),
        ([50.0, 2.4900, -0.0010], [50.0, -2.4900, 0.0009], 7.1792),
        ([50.0, 2.4900, -0.0010], [50.0, -2.4900, 0.0010], 7.1792),
        ([50.0, 2.4900, -0.0010], [50.0, -2.4900, 0.0011], 7.2195),
        ([50.0, 2.4900, -0.0010], [50.0, -2.4900, 0.0012], 7.2195),
        ([50.0, -0.0010, 2.4900], [50.0, 0.0009, -2.4900], 4.8045),
        ([50.0, -0.0010, 2.4900], [50.0, 0.0010, -2.4900], 4.8045),
        ([50.0, -0.0010, 2.4900], [50.0, 0.0011, -2.4900], 4.7461),
        ([50.0, 2.5, 0.0], [50.0, 0.0, -2.5], 4.3065),
        ([50.0, 2.5, 0.0], [73.0, 25.0, -18.0], 27.1492),
        ([50.0, 2.5, 0.0], [61.0, -5.0, 29.0], 22.8977),
        ([50.0, 2.5, 0.0], [56.0, -27.0, -3.0], 31.9030),
        ([50.0, 2.5, 0.0], [58.0, 24.0, 15.0], 19.4535),
        ([50.0, 2.5, 0.0], [50.0, 3.1736, 0.5854], 1.0000),
        ([50.0, 2.5, 0.0], [50.0, 3.2972, 0.0], 1.0000),
        ([50.0, 2.5, 0.0], [50.0, 1.8634, 0.5757], 1.0000),
        ([50.0, 2.5, 0.0], [50.0, 3.2592, 0.3350], 1.0000),
        ([60.2574, -34.0099, 36.2677], [60.4626, -34.1751, 39.4387], 1.2644),
        ([63.0109, -31.0961, -5.8663], [62.8187, -29.7946, -4.0864], 1.2630),
        ([61.2901, 3.7196, -5.3901], [61.4292, 2.2480, -4.9620], 1.8731),
        ([35.0831, -44.1164, 3.7933], [35.0232, -40.0716, 1.5901], 1.8645),
        ([22.7233, 20.0904, -46.6940], [23.0331, 14.9730, -42.5619], 2.0373),
        ([36.4612, 47.8580, 18.3852], [36.2715, 50.5065, 21.2231], 1.4146),
        ([90.8027, -2.0831, 1.4410], [91.1528, -1.6435, 0.0447], 1.4441),
        ([90.9257, -0.5406, -0.9208], [88.6381, -0.8985, -0.7239], 1.5381),
        ([6.7747, -0.2908, -2.4247], [5.8714, -0.0985, -2.2286], 0.6377),
        ([2.0776, 0.0795, -1.1350], [0.9033, -0.0636, -0.5514], 0.9082),
    ];

    #[test]
    fn ciede2000_sharma_34_pairs() {
        for (idx, (a, b, expected)) in SHARMA.iter().enumerate() {
            let got = delta_e00(*a, *b);
            assert!(
                (got - expected).abs() < 1e-4,
                "пара {}: got {got:.6}, expected {expected:.4}",
                idx + 1
            );
            // Симетрія.
            let rev = delta_e00(*b, *a);
            assert!((got - rev).abs() < 1e-9, "пара {}: несиметрично {got} vs {rev}", idx + 1);
        }
    }

    #[test]
    fn srgb_to_lab_known_colors() {
        let white = srgb_to_lab([255, 255, 255]);
        assert!((white[0] - 100.0).abs() < 1e-3, "{white:?}");
        assert!(white[1].abs() < 1e-3 && white[2].abs() < 1e-3, "{white:?}");

        let black = srgb_to_lab([0, 0, 0]);
        assert!(black.iter().all(|v| v.abs() < 1e-9), "{black:?}");

        // Середній сірий sRGB 128: L ≈ 53.585, a = b = 0.
        let gray = srgb_to_lab([128, 128, 128]);
        assert!((gray[0] - 53.585).abs() < 0.01, "{gray:?}");
        assert!(gray[1].abs() < 1e-4 && gray[2].abs() < 1e-4, "{gray:?}");

        // Чистий червоний sRGB: L ≈ 53.24, a ≈ 80.09, b ≈ 67.20.
        let red = srgb_to_lab([255, 0, 0]);
        assert!((red[0] - 53.24).abs() < 0.02, "{red:?}");
        assert!((red[1] - 80.09).abs() < 0.05, "{red:?}");
        assert!((red[2] - 67.20).abs() < 0.05, "{red:?}");

        // Однаковий колір — нульова відстань.
        assert!(color_distance([12, 34, 56], [12, 34, 56]).abs() < 1e-12);
    }

    #[test]
    fn exact_color_match() {
        let trays = vec![
            tray(0, "PLA", [255, 0, 0]),
            tray(1, "PLA", [0, 0, 255]),
        ];
        let need = vec![fil(0, "PLA", [0, 0, 255])];
        assert_eq!(map_filaments(&need, &trays), vec![Some(1)]);
        assert_eq!(ams_mapping(&need, &trays), vec![1]);
    }

    #[test]
    fn nearest_color_among_same_type() {
        let trays = vec![
            tray(0, "PLA", [200, 0, 0]),
            tray(1, "PLA", [255, 0, 0]),
            tray(2, "PETG", [255, 0, 0]),
        ];
        let need = vec![fil(0, "PLA", [250, 5, 5])];
        assert_eq!(map_filaments(&need, &trays), vec![Some(1)]);
    }

    #[test]
    fn missing_material_gives_none_and_minus_one() {
        let trays = vec![tray(0, "PETG", [255, 0, 0]), tray(1, "ABS", [0, 0, 0])];
        let need = vec![fil(0, "PLA", [255, 0, 0]), fil(1, "PETG", [255, 0, 0])];
        assert_eq!(map_filaments(&need, &trays), vec![None, Some(0)]);
        assert_eq!(ams_mapping(&need, &trays), vec![-1, 0]);
        // Порожній список лотків.
        assert_eq!(ams_mapping(&need, &[]), vec![-1, -1]);
    }

    #[test]
    fn two_identical_filaments_get_different_trays() {
        let trays = vec![
            tray(0, "PLA", [10, 20, 30]),
            tray(1, "PLA", [10, 20, 30]),
        ];
        let need = vec![fil(0, "PLA", [10, 20, 30]), fil(1, "PLA", [10, 20, 30])];
        let map = map_filaments(&need, &trays);
        assert_eq!(map, vec![Some(0), Some(1)]);
        // Якщо лоток один — обидва отримують його (як повторний прохід у Bambu).
        assert_eq!(map_filaments(&need, &trays[..1]), vec![Some(0), Some(0)]);
    }

    #[test]
    fn greedy_global_minimum_not_first_come() {
        // Філамент 0 ближчий до лотка 1, філамент 1 — лише до лотка 0 (інший тип не пасує).
        // Глобальний жадібний вибір має віддати лоток 1 філаменту 0, а лоток 0 — філаменту 1.
        let trays = vec![
            tray(0, "PLA", [0, 0, 255]),
            tray(1, "PLA", [255, 0, 0]),
        ];
        let need = vec![fil(0, "PLA", [250, 0, 0]), fil(1, "PLA", [0, 0, 250])];
        assert_eq!(map_filaments(&need, &trays), vec![Some(1), Some(0)]);
    }

    #[test]
    fn empty_tray_is_ignored() {
        let trays = vec![
            Tray { empty: true, ..tray(0, "PLA", [255, 0, 0]) },
            tray(1, "PLA", [0, 0, 255]),
        ];
        let need = vec![fil(0, "PLA", [255, 0, 0])];
        assert_eq!(map_filaments(&need, &trays), vec![Some(1)]);
        let only_empty = vec![Tray { empty: true, ..tray(0, "PLA", [255, 0, 0]) }];
        assert_eq!(ams_mapping(&need, &only_empty), vec![-1]);
    }

    #[test]
    fn kind_case_and_whitespace_insensitive() {
        let trays = vec![tray(254, " pla ", [255, 0, 0]), tray(255, "Petg", [0, 0, 255])];
        let need = vec![fil(0, "PLA", [255, 0, 0]), fil(1, "  PETG ", [0, 0, 255])];
        assert_eq!(map_filaments(&need, &trays), vec![Some(254), Some(255)]);
        // Підтипи лишаються окремими типами, як у Bambu.
        assert_eq!(ams_mapping(&[fil(0, "PLA-S", [255, 0, 0])], &trays), vec![-1]);
        assert_eq!(ams_mapping(&[fil(0, "PLA Silk", [255, 0, 0])], &trays), vec![-1]);
        // Службові аліаси Bambu.
        let sup = vec![tray(0, "PLA-S", [255, 0, 0])];
        assert_eq!(ams_mapping(&[fil(0, "Sup.PLA", [255, 0, 0])], &sup), vec![0]);
        assert_eq!(ams_mapping(&[fil(0, "Support W", [255, 0, 0])], &sup), vec![0]);
    }
}
