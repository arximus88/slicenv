use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result};
use glam::Vec3;

use crate::arc::tessellate_arc;
use crate::model::{FilamentUse, GcodeStats, Layer, Marker, Role, Segment, Toolpath};
use crate::time::{Limits, Motion, MoveKind, MoveMeta, TimeMachine, TimeSink};

#[derive(Default)]
struct MachineState {
    pos: Vec3,
    e: f32,
    feedrate: f32,
    xyz_relative: bool,
    e_relative: bool,
    tool: u8,
    role: Role,
    width: f32,
    height: f32,
    z_height: f32,
    is_wiping: bool,
    fan: u8,
    temp: u16,
}

/// Детектор швів `GCodeProcessor::SeamsDetector` (Bambu Studio / OrcaSlicer): шов — середина
/// між початком петлі зовнішньої стінки й місцем, де вона закінчилась, якщо вони ближче 0.25 мм.
#[derive(Default)]
struct SeamsDetector {
    active: bool,
    first: Option<Vec3>,
    /// `spiral_mode` або `has_scarf_joint_seam`: похила петля — початок оновлюється з ростом Z.
    layer_based_on_tag: bool,
}

impl SeamsDetector {
    fn activate(&mut self, active: bool) {
        if self.active != active {
            self.active = active;
            if active {
                self.first = None;
            }
        }
    }

    /// Рух `kind` ролі `role` з початком у `start`; повертає позицію шва, якщо петля замкнулась.
    fn process(&mut self, kind: MoveKind, role: Role, start: Vec3) -> Option<Vec3> {
        let outer = kind == MoveKind::Extrude && role == Role::ExternalPerimeter;
        if !self.active {
            if outer {
                self.activate(true);
                self.first = Some(start);
            }
            return None;
        }
        match self.first {
            None if outer => self.first = Some(start),
            Some(first) if outer => {
                if self.layer_based_on_tag && start.z > first.z {
                    self.first = Some(start);
                }
            }
            Some(first)
                if kind != MoveKind::Extrude
                    || (role != Role::ExternalPerimeter && role != Role::OverhangPerimeter) =>
            {
                self.activate(false);
                if (start - first).length_squared() < 0.0625 {
                    return Some((start + first) * 0.5);
                }
            }
            _ => {}
        }
        None
    }
}

/// Тип руху як `move_type` у Bambu для G0/G1.
fn linear_kind(d: [f32; 4], wiping: bool) -> Option<MoveKind> {
    let xyz = d[0] != 0.0 || d[1] != 0.0 || d[2] != 0.0;
    Some(if wiping {
        MoveKind::Wipe
    } else if d[3] < 0.0 {
        if xyz {
            MoveKind::Travel
        } else {
            MoveKind::Retract
        }
    } else if d[3] > 0.0 {
        if d[0] == 0.0 && d[1] == 0.0 {
            if d[2] == 0.0 {
                MoveKind::Unretract
            } else {
                MoveKind::Travel
            }
        } else {
            MoveKind::Extrude
        }
    } else if xyz {
        MoveKind::Travel
    } else {
        return None;
    })
}

/// Геометрія дуги для оцінки часу: довжина в XY, радіус і дотичні на кінцях.
fn arc_motion(
    start: Vec3,
    end: Vec3,
    center: Vec3,
    ccw: bool,
    full_turns: Option<f32>,
) -> (f32, f32, Vec3, Vec3) {
    let (a, b) = ((start - center).truncate(), (end - center).truncate());
    let radius = a.length();
    let length = match full_turns {
        Some(p) => p * 2.0 * std::f32::consts::PI * radius,
        None => {
            let mut angle = b.y.atan2(b.x) - a.y.atan2(a.x);
            if !ccw {
                angle = -angle;
            }
            if (a - b).length() < 1e-6 {
                angle = 2.0 * std::f32::consts::PI;
            } else if angle < 0.0 {
                angle += 2.0 * std::f32::consts::PI;
            }
            angle * radius
        }
    };
    let tangent = |v: glam::Vec2| {
        let t = if ccw {
            glam::Vec2::new(-v.y, v.x)
        } else {
            glam::Vec2::new(v.y, -v.x)
        };
        t.normalize_or_zero().extend(0.0)
    };
    (length, radius, tangent(a), tangent(b))
}

/// Рядок, розібраний на слова: усе, для чого не потрібен стан принтера.
struct Token<'a> {
    line: &'a str,
    /// Команда без коментаря; порожньо для коментарів.
    cmd: &'a str,
    word: &'a str,
    params: [Option<f32>; 5],
}

fn token(line: &str) -> Option<Token<'_>> {
    #[cfg(test)]
    assert!(line != tests::PANIC_IN_LEXER);
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut t = Token { line, cmd: "", word: "", params: [None; 5] };
    if line.starts_with(';') {
        return Some(t);
    }
    // Відокремлюємо команду від можливого коментаря в кінці рядка
    t.cmd = match memchr::memchr(b';', line.as_bytes()) {
        Some(at) => line[..at].trim(),
        None => line,
    };
    t.word = t.cmd.split_ascii_whitespace().next().unwrap_or("");
    if matches!(t.word, "G0" | "G1" | "G2" | "G3") {
        t.params = motion_params(t.cmd);
    }
    Some(t)
}

/// Прапорець скасування розбору: копії спільні. Скасований розбір повертає помилку.
#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub fn check(&self) -> Result<()> {
        anyhow::ensure!(!self.is_cancelled(), "розбір G-code скасовано");
        Ok(())
    }
}

/// Як ділити розбір між потоками: `lexers` потоків ріжуть рядки на слова, ще два — стан
/// принтера (потік, що викликав) й оцінка часу.
#[derive(Clone, Copy)]
struct Pipeline {
    lexers: usize,
    /// Текст одного шматка, байтів: малий, щоб партія лишалась у кеші, а черги — короткими.
    chunk: usize,
}

/// Менші файли розбираються одним потоком: виграш — одиниці мілісекунд.
const PARALLEL_FROM: usize = 2 << 20;

impl Pipeline {
    /// `None` — послідовно: малий файл або замало ядер. Чверть ядер лишається інтерфейсу й
    /// рушію; понад шість лексерів стан принтера вже не встигає за ними.
    fn choose(len: usize, cores: usize) -> Option<Self> {
        (cores >= 4 && len >= PARALLEL_FROM).then(|| Self {
            lexers: (cores - cores / 4).saturating_sub(2).clamp(1, 6),
            chunk: 1 << 18,
        })
    }
}

/// Парсить G-code із рядка в памʼяті.
pub fn parse(src: &str) -> Result<Toolpath> {
    parse_cancellable(src, &Cancel::default())
}

/// Як [`parse`], але розбір можна зупинити з іншого потоку.
pub fn parse_cancellable(src: &str, cancel: &Cancel) -> Result<Toolpath> {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    parse_with(src, Pipeline::choose(src.len(), cores), cancel)
}

/// Великі файли — конвеєром: лексери ріжуть текст на шматки за межами рядків, цей потік по
/// порядку веде стан принтера й складає сегменти, ще один рахує час. Порядок команд той самий,
/// тож результат побітово не залежить від `pipeline`.
fn parse_with(src: &str, pipeline: Option<Pipeline>, cancel: &Cancel) -> Result<Toolpath> {
    cancel.check()?;
    let orca = memchr::memmem::find(src.as_bytes(), b"generated by OrcaSlicer").is_some();
    // Конфіг потрібен до рухів (межі принтера), а Orca пише його в кінці файлу.
    let mut stats = GcodeStats::default();
    if let Some(start) = memchr::memmem::find(src.as_bytes(), b"; CONFIG_BLOCK_START") {
        let rest = &src[start..];
        let block = rest
            .find("; CONFIG_BLOCK_END")
            .map_or(rest, |end| &rest[..end]);
        for line in block.lines().skip(1) {
            parse_config_line(line.trim(), &mut stats);
        }
    }
    let machine = TimeMachine::new(Limits::from_config(&stats.config), orca);
    let Some(Pipeline { lexers, chunk }) = pipeline else {
        let mut time = TimeSink::Local(machine);
        let moves = read_moves(src, src.lines().filter_map(token), stats, orca, &mut time, cancel)?;
        return moves.finish(time.into_machine());
    };
    let cuts = line_cuts(src, chunk);
    std::thread::scope(|scope| {
        let mut workers = Vec::with_capacity(lexers);
        let mut queues = Vec::with_capacity(lexers);
        for k in 0..lexers {
            let (to, from) = std::sync::mpsc::sync_channel::<Vec<Token>>(4);
            queues.push(from);
            let cuts = &cuts;
            workers.push(scope.spawn(move || {
                for c in cuts.windows(2).skip(k).step_by(lexers) {
                    let text = &src[c[0]..c[1]];
                    let mut out = Vec::with_capacity(text.len().min(chunk) / 24);
                    out.extend(text.lines().filter_map(token));
                    // Черги закрито: розбір зупинився раніше (помилка або скасування).
                    if to.send(out).is_err() {
                        return;
                    }
                }
            }));
        }
        let (to, from) = std::sync::mpsc::sync_channel(16);
        let mut time = TimeSink::remote(&machine, to);
        let clock = scope.spawn(move || machine.run(from));
        // Шматок i — у черзі i mod n; закрита черга — кінець файлу або паніка лексера.
        let tokens = (0..).map_while(|i| queues[i % lexers].recv().ok()).flatten();
        let moves = read_moves(src, tokens, stats, orca, &mut time, cancel);
        time.close();
        drop(queues);
        // Паніка будь-якого потоку — помилка розбору, а не обрізана траєкторія чи зависання.
        // Дочекатись треба всіх: паніку потоку, якого не чекали, `scope` підняв би сам.
        let panicked = workers.into_iter().map(|w| w.join()).filter(Result::is_err).count();
        let (Ok(machine), 0) = (clock.join(), panicked) else {
            anyhow::bail!("внутрішня помилка розбору G-code");
        };
        moves?.finish(machine)
    })
}

/// Межі шматків по `chunk` байтів, зсунуті до кінця рядка.
fn line_cuts(src: &str, chunk: usize) -> Vec<usize> {
    let mut cuts = vec![0];
    let mut at = chunk;
    while at < src.len()
        && let Some(n) = memchr::memchr(b'\n', &src.as_bytes()[at..])
    {
        cuts.push(at + n + 1);
        at += n + 1 + chunk;
    }
    if cuts.last() != Some(&src.len()) {
        cuts.push(src.len());
    }
    cuts
}

/// Прочитана траєкторія, якій бракує лише часу.
struct Moves {
    layers: Vec<Layer>,
    segments: Vec<Segment>,
    stats: GcodeStats,
    markers: Vec<Marker>,
    filament_by_role: Vec<[f64; Role::COUNT]>,
}

fn read_moves<'a>(
    src: &'a str,
    tokens: impl Iterator<Item = Token<'a>>,
    mut stats: GcodeStats,
    orca: bool,
    time: &mut TimeSink,
    cancel: &Cancel,
) -> Result<Moves> {
    let mut segments = Vec::with_capacity(src.len() / 40);
    let mut layers = Vec::with_capacity(300);

    let flag = |key: &str| stats.config.get(key).is_some_and(|v| v.trim() == "1");
    let mut seams = SeamsDetector {
        layer_based_on_tag: flag("spiral_mode") || flag("has_scarf_joint_seam"),
        ..Default::default()
    };
    let mut markers: Vec<Marker> = Vec::new();
    let mut filament_by_role = vec![[0.0f64; Role::COUNT]; 256];
    let flavor = stats
        .config
        .get("gcode_flavor")
        .cloned()
        .unwrap_or_default();
    let bbl = src.contains("BambuStudio")
        || stats
            .config
            .get("printer_model")
            .is_some_and(|v| v.starts_with("Bambu"));
    let config_time = |key: &str| {
        stats
            .config
            .get(key)
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0)
    };
    // Ключ має режим comDevelop і в CONFIG_BLOCK зазвичай не пишеться; обидва рушії
    // тоді беруть типові 260 с (PrintConfig.cpp у Bambu Studio й OrcaSlicer).
    let prepare_compensation = stats
        .config
        .get("machine_prepare_compensation_time")
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(260.0);
    let load_time = config_time("machine_load_filament_time");
    let unload_time = config_time("machine_unload_filament_time");
    let mut loaded_tool = None;
    let mut measure_g29 = false;
    let mut g1_line_id = 0u64;
    let mut prepare = false;
    let mut timelapse = false;
    let mut in_skippable = false;
    let mut layer_id = 0u32;

    let mut state = MachineState {
        width: 0.42,
        height: 0.2,
        feedrate: 3000.0,
        ..Default::default()
    };

    let mut in_header = false;
    let mut in_config = false;
    let has_layer_tags = src.lines().any(|line| {
        matches!(
            line.trim().strip_prefix(';').map(str::trim),
            Some("CHANGE_LAYER" | "LAYER_CHANGE")
        )
    });
    let mut in_layers = !has_layer_tags;
    let mut current_layer_start = 0usize;
    let mut current_layer_z = 0.0f32;
    let mut current_layer_h = 0.2f32;

    for (n, Token { line, cmd: cmd_part, word: cmd_word, params }) in tokens.enumerate() {
        if n % 8192 == 0 {
            cancel.check()?;
        }
        // Блоки заголовка та конфігурації
        if line.starts_with("; HEADER_BLOCK_START") {
            in_header = true;
            continue;
        }
        if line.starts_with("; HEADER_BLOCK_END") {
            in_header = false;
            continue;
        }
        if line.starts_with("; CONFIG_BLOCK_START") {
            in_config = true;
            continue;
        }
        if line.starts_with("; CONFIG_BLOCK_END") {
            in_config = false;
            continue;
        }

        if in_header {
            parse_header_line(line, &mut stats);
            continue;
        }

        if in_config {
            continue;
        }

        // Коментарі з тегами
        if let Some(comment) = line.strip_prefix(';') {
            let comment = comment.trim();

            if comment.starts_with("FEATURE:") {
                let tag = comment.strip_prefix("FEATURE:").unwrap();
                state.role = Role::from_feature_tag(tag);
                if state.role == Role::ExternalPerimeter {
                    seams.activate(true);
                }
                prepare = state.role == Role::Custom && g1_line_id == 0;
                continue;
            }

            if comment == "SKIPPABLE_START" {
                in_skippable = true;
                continue;
            }
            if comment == "SKIPPABLE_END" {
                in_skippable = false;
                timelapse = false;
                continue;
            }
            if let Some(kind) = comment.strip_prefix("SKIPTYPE:") {
                timelapse = in_skippable && kind.trim() == "timelapse";
                continue;
            }

            if comment == "CHANGE_LAYER" || comment == "LAYER_CHANGE" {
                layer_id += 1;
                if in_layers {
                    let range = current_layer_start..segments.len();
                    layers.push(Layer {
                        z: current_layer_z,
                        height: current_layer_h,
                        segment_range: range,
                        time_estimate: None,
                    });
                }
                in_layers = true;
                current_layer_start = segments.len();
                current_layer_z = state.z_height;
                current_layer_h = state.height;
                continue;
            }

            if let Some(val_str) = comment.strip_prefix("Z_HEIGHT:") {
                if let Ok(val) = val_str.trim().parse::<f32>() {
                    state.z_height = val;
                    current_layer_z = val;
                }
                continue;
            }

            if let Some(val_str) = comment.strip_prefix("LAYER_HEIGHT:") {
                if let Ok(val) = val_str.trim().parse::<f32>() {
                    state.height = val;
                    current_layer_h = val;
                }
                continue;
            }

            if let Some(val_str) = comment.strip_prefix("LINE_WIDTH:") {
                if let Ok(val) = val_str.trim().parse::<f32>() {
                    state.width = val;
                }
                continue;
            }

            if crate::layer_events::is_pause(comment) {
                if in_layers && stats.pauses.last() != Some(&layers.len()) {
                    stats.pauses.push(layers.len());
                }
                continue;
            }

            if comment == "WIPE_START" || comment == "_WIPE_START" {
                state.is_wiping = true;
                continue;
            }

            if comment == "WIPE_END" || comment == "_WIPE_END" {
                state.is_wiping = false;
                continue;
            }

            // Підсумки філаменту OrcaSlicer — наприкінці файлу, поза HEADER_BLOCK.
            parse_orca_summary_line(comment, &mut stats);

            // Інші коментарі пропускаємо
            continue;
        }

        if cmd_part.is_empty() {
            continue;
        }

        match cmd_word {
            "G0" | "G1" | "G28" | "G2" | "G3" => {
                let arc = matches!(cmd_word, "G2" | "G3");
                let (x, y, z, e) = if cmd_word == "G28" {
                    // Bambu: G28 — рух G1 у нуль заданих осей (або всіх).
                    let has = |c: char| has_word(cmd_part, c);
                    let all = !has('X') && !has('Y') && !has('Z');
                    let zero = |c: char| (all || has(c)).then_some(0.0);
                    (zero('X'), zero('Y'), zero('Z'), None)
                } else {
                    (params[0], params[1], params[2], params[3])
                };
                let f = params[4];
                g1_line_id += 1;

                if let Some(feed) = f {
                    state.feedrate = feed;
                }

                let axis = |value: Option<f32>, current: f32| {
                    if state.xyz_relative && cmd_word != "G28" {
                        current + value.unwrap_or(0.0)
                    } else {
                        value.unwrap_or(current)
                    }
                };
                let target_pos = Vec3::new(
                    axis(x, state.pos.x),
                    axis(y, state.pos.y),
                    axis(z, state.pos.z),
                );

                let delta_e = match e {
                    Some(e_val) => {
                        if state.e_relative || state.xyz_relative {
                            state.e += e_val;
                            e_val
                        } else {
                            let d = e_val - state.e;
                            state.e = e_val;
                            d
                        }
                    }
                    None => 0.0,
                };
                let start = state.pos;
                let d = target_pos - start;
                let delta = [d.x, d.y, d.z, delta_e];

                // Дуга: центр з I/J або R; P — лише повний оберт на місці.
                let arc_geometry = if arc {
                    let p = extract_param(cmd_part, 'P');
                    let same_xy = d.x.abs() < 1e-6 && d.y.abs() < 1e-6;
                    arc_center(start, target_pos, cmd_part, cmd_word == "G3")
                        .filter(|_| p.is_none_or(|p| same_xy && p as i32 == 1))
                        .map(|center| {
                            arc_motion(
                                start,
                                target_pos,
                                center,
                                cmd_word == "G3",
                                p.map(f32::trunc),
                            )
                        })
                } else {
                    None
                };
                let kind = if arc {
                    arc_geometry.and_then(|(length, ..)| {
                        (length != 0.0 || d.z != 0.0).then_some(if delta_e == 0.0 {
                            MoveKind::Travel
                        } else {
                            MoveKind::Extrude
                        })
                    })
                } else {
                    linear_kind(delta, state.is_wiping)
                };

                let first_segment = segments.len();
                if let Some(kind) = kind {
                    if let Some(seam) = seams.process(kind, state.role, start)
                        && in_layers
                    {
                        markers.push(Marker {
                            pos: seam,
                            kind: Role::Seam,
                            segment: segments.len().saturating_sub(1) as u32,
                            width: state.width,
                            height: state.height,
                        });
                    }
                    if kind == MoveKind::Extrude {
                        filament_by_role[state.tool as usize][state.role as usize] +=
                            f64::from(delta_e);
                    }
                    if in_layers && matches!(kind, MoveKind::Retract | MoveKind::Unretract) {
                        markers.push(Marker {
                            pos: start,
                            kind: if kind == MoveKind::Retract {
                                Role::Retract
                            } else {
                                Role::Unretract
                            },
                            segment: segments.len().saturating_sub(1) as u32,
                            width: state.width,
                            height: state.height,
                        });
                    }
                }

                let xyz_moved = d.length_squared() > 1e-8;
                if in_layers && (xyz_moved || arc) {
                    let is_extrusion = if arc {
                        delta_e > 1e-6
                    } else {
                        kind == Some(MoveKind::Extrude)
                    };
                    let role = if state.is_wiping {
                        Role::Wipe
                    } else if is_extrusion {
                        state.role
                    } else {
                        Role::Travel
                    };
                    // Схема «Прискорення»: переміщення — прискорення переміщень,
                    // решта (екструзія, витирання) — прискорення друку, як
                    // `store_move_vertex` в Orca.
                    let (print_accel, travel_accel) = time.profile_accelerations();
                    let accel = if role == Role::Travel {
                        travel_accel
                    } else {
                        print_accel
                    };
                    let proto = Segment {
                        from: start,
                        to: target_pos,
                        role,
                        width: state.width,
                        height: state.height,
                        feedrate: state.feedrate,
                        tool: state.tool,
                        is_extrusion,
                        fan: state.fan,
                        accel: pack_accel(accel),
                        temp: state.temp,
                        extruded: delta_e,
                        time: 0.0,
                    };
                    if arc {
                        let center_offset =
                            match (extract_param(cmd_part, 'I'), extract_param(cmd_part, 'J')) {
                                (None, None) => None,
                                (i, j) => Some((i.unwrap_or(0.0), j.unwrap_or(0.0))),
                            };
                        tessellate_arc(
                            start,
                            target_pos,
                            center_offset,
                            extract_param(cmd_part, 'R'),
                            cmd_word == "G2",
                            proto,
                            &mut segments,
                        );
                    } else {
                        segments.push(proto);
                    }
                }

                if let Some(kind) = kind {
                    // Bambu: переміщення поза Custom не належать ролі (Undefined).
                    let role = if kind != MoveKind::Travel || state.role == Role::Custom {
                        state.role
                    } else {
                        Role::None
                    };
                    let meta = MoveMeta {
                        kind,
                        role,
                        layer: layer_id,
                        prepare,
                        timelapse,
                        segments: (first_segment as u32, segments.len() as u32),
                    };
                    if orca && let Some(geometry) = arc_geometry {
                        let center =
                            arc_center(start, target_pos, cmd_part, cmd_word == "G3").unwrap();
                        push_orca_arc(
                            time,
                            start,
                            target_pos,
                            center,
                            geometry,
                            delta_e,
                            state.feedrate / 60.0,
                            flavor == "marlin2",
                            meta,
                        )?;
                    } else {
                        time.push(
                            Motion {
                                delta,
                                arc: arc_geometry,
                                feedrate: state.feedrate / 60.0,
                            },
                            MoveMeta {
                                kind,
                                role,
                                layer: layer_id,
                                prepare,
                                timelapse,
                                segments: (first_segment as u32, segments.len() as u32),
                            },
                        );
                    }
                }
                state.pos = target_pos;
            }

            // Обдув деталі: M106 без P або з P1; P2/P3 — допоміжний і камерний.
            "M106" => {
                let fan = extract_param(cmd_part, 'P').unwrap_or(1.0);
                if fan == 1.0 || fan == 0.0 {
                    let s = extract_param(cmd_part, 'S').unwrap_or(255.0);
                    state.fan = (s / 255.0 * 100.0).round().clamp(0.0, 100.0) as u8;
                }
            }
            "M107" => state.fan = 0,
            "M104" | "M109" => {
                if let Some(t) = extract_param(cmd_part, 'S') {
                    state.temp = t.clamp(0.0, 500.0) as u16;
                }
            }

            "M622" => {
                if extract_param(cmd_part, 'J').is_some_and(|j| j.round() == 1.0) {
                    measure_g29 = true;
                }
            }
            "M623" => measure_g29 = false,
            "G29" => {
                if !bbl || measure_g29 {
                    time.synchronize(prepare_compensation);
                }
            }
            "SET_VELOCITY_LIMIT" => {
                let named = |key: &str| {
                    let mut words = cmd_part
                        .split(|c: char| c.is_ascii_whitespace() || c == '=')
                        .filter(|w| !w.is_empty());
                    while let Some(word) = words.next() {
                        if word == key {
                            return words.next()?.parse::<f32>().ok();
                        }
                    }
                    None
                };
                if let Some(v) = named("VELOCITY") {
                    time.set_axes(203, [Some(v), Some(v), None, None]);
                }
                if let Some(v) = named("SQUARE_CORNER_VELOCITY") {
                    time.set_axes(205, [Some(v), Some(v), None, None]);
                }
                if let Some(v) = named("ACCEL") {
                    time.set_m204(None, Some(v), None, Some(v));
                }
            }
            "M204" => time.set_m204(
                extract_param(cmd_part, 'S'),
                extract_param(cmd_part, 'P'),
                extract_param(cmd_part, 'R'),
                extract_param(cmd_part, 'T'),
            ),
            "M201" | "M203" | "M205" => {
                let code = cmd_word[1..].parse().unwrap_or(0);
                let axes = ['X', 'Y', 'Z', 'E'].map(|c| {
                    extract_param(cmd_part, c).map(|v| {
                        if code == 203
                            && matches!(
                                flavor.as_str(),
                                "reprap" | "reprapfirmware" | "reprapsprinter"
                            )
                        {
                            v / 60.0
                        } else {
                            v
                        }
                    })
                });
                time.set_axes(code, axes);
                if code == 205 {
                    time.set_min_rates(extract_param(cmd_part, 'S'), extract_param(cmd_part, 'T'));
                }
            }
            "M221" => {
                if let Some(s) = extract_param(cmd_part, 'S')
                    && extract_param(cmd_part, 'T').is_none()
                {
                    time.set_extrude_factor(s * 0.01);
                }
            }
            // Паузи: час додається після спорожнення черги планувальника.
            "M400" | "G4" => {
                let s = extract_param(cmd_part, 'S');
                let p = extract_param(cmd_part, 'P');
                if s.is_some() || p.is_some() {
                    time.synchronize(s.unwrap_or(0.0) + p.unwrap_or(0.0) * 0.001);
                }
            }
            "M1" => time.synchronize(0.0),

            "G90" => state.xyz_relative = false,
            "G91" => state.xyz_relative = true,
            "M82" => state.e_relative = false,
            "M83" => state.e_relative = true,

            "G92" => {
                if let Some(e_val) = extract_param(cmd_part, 'E') {
                    state.e = e_val;
                } else {
                    time.synchronize(0.0);
                }
                if let Some(x_val) = extract_param(cmd_part, 'X') {
                    state.pos.x = x_val;
                }
                if let Some(y_val) = extract_param(cmd_part, 'Y') {
                    state.pos.y = y_val;
                }
                if let Some(z_val) = extract_param(cmd_part, 'Z') {
                    state.pos.z = z_val;
                }
            }

            word if word.starts_with('T') => {
                if let Ok(tool_id) = word[1..].parse::<u32>()
                    && tool_id < 255
                {
                    if loaded_tool != Some(tool_id) {
                        time.synchronize(
                            load_time
                                + if loaded_tool.is_some() {
                                    unload_time
                                } else {
                                    0.0
                                },
                        );
                        loaded_tool = Some(tool_id);
                    }
                    state.tool = tool_id as u8;
                }
            }

            "M620" | "M621" => {
                if let Some(tool_id) = extract_tool_from_m620(cmd_part) {
                    state.tool = tool_id;
                }
            }

            _ => {}
        }
    }

    // Завершуємо останній шар, якщо він відкритий
    if in_layers && (has_layer_tags || !segments.is_empty()) {
        let range = current_layer_start..segments.len();
        layers.push(Layer {
            z: if has_layer_tags { current_layer_z } else { state.pos.z },
            height: current_layer_h,
            segment_range: range,
            time_estimate: None,
        });
    }

    Ok(Moves { layers, segments, stats, markers, filament_by_role })
}

impl Moves {
    fn finish(self, machine: TimeMachine) -> Result<Toolpath> {
        let Self { mut layers, mut segments, stats, markers, filament_by_role } = self;
        let (mut estimate, segment_times) = machine.finish(segments.len());
        anyhow::ensure!(estimate.total.is_finite(), "некоректний час у G-code");
        estimate.layers.resize(layers.len(), 0.0);
        for (segment, t) in segments.iter_mut().zip(segment_times) {
            segment.time = t;
        }
        for (i, layer) in layers.iter_mut().enumerate() {
            let secs = estimate.layers.get(i).copied().unwrap_or(0.0);
            layer.time_estimate = Some(
                Duration::try_from_secs_f32(secs).context("некоректний час у G-code")?,
            );
        }
        let mut filament: Vec<_> = filament_by_role
            .into_iter()
            .enumerate()
            .flat_map(|(tool, values)| {
                Role::ALL
                    .into_iter()
                    .zip(values)
                    .filter(|(_, mm)| *mm != 0.0)
                    .map(move |(role, mm)| FilamentUse {
                        role,
                        tool: tool as u8,
                        mm,
                    })
            })
            .collect();
        filament.sort_by(|a, b| b.mm.total_cmp(&a.mm));

        Ok(Toolpath {
            layers,
            segments,
            stats,
            markers,
            estimate,
            filament,
        })
    }
}

/// Чи є в команді слово з літерою `c` (наприклад `G28 X`).
fn has_word(line: &str, c: char) -> bool {
    line.split_ascii_whitespace()
        .skip(1)
        .any(|w| w.starts_with(c) || w.starts_with(c.to_ascii_lowercase()))
}

/// мм/с² у `Segment::accel` (u16): заокруглення до цілого; NaN і від’ємні — 0, понад
/// 65535 — обрізання (реальні принтери не перевищують ~40 000 мм/с², а некоректні
/// значення з підозрілих файлів не мають ламати легенду).
fn pack_accel(value: f32) -> u16 {
    value.round().clamp(0.0, 65535.0) as u16
}

/// Читає та парсить G-code безпосередньо з файлу.
pub fn parse_file(path: impl AsRef<Path>) -> Result<Toolpath> {
    parse_file_cancellable(path, &Cancel::default())
}

/// Як [`parse_file`], але розбір можна зупинити з іншого потоку.
pub fn parse_file_cancellable(path: impl AsRef<Path>, cancel: &Cancel) -> Result<Toolpath> {
    let path = path.as_ref();
    let content = fs::read_to_string(path)
        .with_context(|| format!("не вдалося прочитати G-code файл {}", path.display()))?;
    parse_cancellable(&content, cancel)
}

fn parse_header_line(line: &str, stats: &mut GcodeStats) {
    let comment = line.trim_start_matches(';').trim();
    if comment.is_empty() {
        return;
    }

    if comment.starts_with("model printing time:") || comment.contains("total estimated time:") {
        for part in comment.split(';') {
            let part = part.trim();
            if let Some(s) = part.strip_prefix("model printing time:") {
                stats.model_printing_time = parse_duration(s);
            } else if let Some(s) = part.strip_prefix("total estimated time:") {
                stats.total_estimated_time = parse_duration(s);
            }
        }
    } else if let Some(s) = comment.strip_prefix("total layer number:") {
        stats.total_layer_number = s.trim().parse().ok();
    } else if let Some(s) = comment.strip_prefix("total filament length [mm] :") {
        stats.total_filament_length_mm = s.trim().parse().ok();
    } else if let Some(s) = comment.strip_prefix("total filament volume [cm^3] :") {
        stats.total_filament_volume_cm3 = s.trim().parse().ok();
    } else if let Some(s) = comment.strip_prefix("total filament weight [g] :") {
        stats.total_filament_weight_g = s.trim().parse().ok();
    } else if let Some(s) = comment.strip_prefix("max_z_height:") {
        stats.max_z_height = s.trim().parse().ok();
    } else if let Some(s) = comment.strip_prefix("filament_density:") {
        stats.filament_density = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    } else if let Some(s) = comment.strip_prefix("filament_diameter:") {
        stats.filament_diameter = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    }
}

/// Підсумки OrcaSlicer у кінці файлу, поза блоками (GCode.cpp:3218, :4918):
/// `; filament used [mm] = a, b, …` — по значенню на слот, роздільник «, », невикористані
/// слоти забиті нулями (`0`); рядки `[cm3]`/`[g]` — ті самі індекси; далі
/// `; total filament used [g] = …`, `; total filament change = N`, `; total layers count = N`.
/// Суми по слотах заповнюють `total_*`, лише якщо їх ще не задав заголовок Bambu — він
/// точніший і не перезаписується.
fn parse_orca_summary_line(comment: &str, stats: &mut GcodeStats) {
    let list = |s: &str| -> Vec<f64> { s.split(',').filter_map(|x| x.trim().parse().ok()).collect() };
    let set_if_empty = |slot: &mut Option<f64>, value: f64| {
        if slot.is_none() {
            *slot = Some(value);
        }
    };
    if let Some(s) = comment.strip_prefix("filament used [mm] =") {
        let v = list(s);
        if !v.is_empty() {
            set_if_empty(&mut stats.total_filament_length_mm, v.iter().sum());
            stats.filament_used_mm = v;
        }
    } else if let Some(s) = comment.strip_prefix("filament used [cm3] =") {
        let v = list(s);
        if !v.is_empty() {
            set_if_empty(&mut stats.total_filament_volume_cm3, v.iter().sum());
            stats.filament_used_cm3 = v;
        }
    } else if let Some(s) = comment.strip_prefix("filament used [g] =") {
        let v = list(s);
        if !v.is_empty() {
            set_if_empty(&mut stats.total_filament_weight_g, v.iter().sum());
            stats.filament_used_g = v;
        }
    } else if let Some(s) = comment.strip_prefix("total filament used [g] =") {
        if let Ok(v) = s.trim().parse::<f64>() {
            set_if_empty(&mut stats.total_filament_weight_g, v);
        }
    } else if let Some(s) = comment.strip_prefix("total filament change =") {
        stats.total_filament_changes = s.trim().parse().ok();
    } else if let Some(s) = comment.strip_prefix("total layers count =") {
        if stats.total_layer_number.is_none() {
            stats.total_layer_number = s.trim().parse().ok();
        }
    } else if let Some(s) = comment.strip_prefix("estimated printing time (normal mode) =") {
        // Не-BBL принтер (напр. Klipper): Orca пише загальний час у футер, а не в шапку.
        if stats.total_estimated_time.is_none() {
            stats.total_estimated_time = parse_duration(s);
        }
    }
}

fn parse_config_line(line: &str, stats: &mut GcodeStats) {
    let comment = line.trim_start_matches(';').trim();
    if let Some((k, v)) = comment.split_once('=') {
        stats
            .config
            .insert(k.trim().to_string(), v.trim().to_string());
    }
}

fn parse_duration(s: &str) -> Option<Duration> {
    let mut total_secs = 0u64;
    let mut num_buf = 0u64;
    let mut has_digits = false;
    for b in s.bytes() {
        match b {
            b'0'..=b'9' => {
                num_buf = num_buf.checked_mul(10)?.checked_add((b - b'0') as u64)?;
                has_digits = true;
            }
            b'd' | b'D' if has_digits => {
                total_secs = total_secs.checked_add(num_buf.checked_mul(86400)?)?;
                num_buf = 0;
                has_digits = false;
            }
            b'h' | b'H' if has_digits => {
                total_secs = total_secs.checked_add(num_buf.checked_mul(3600)?)?;
                num_buf = 0;
                has_digits = false;
            }
            b'm' | b'M' if has_digits => {
                total_secs = total_secs.checked_add(num_buf.checked_mul(60)?)?;
                num_buf = 0;
                has_digits = false;
            }
            b's' | b'S' if has_digits => {
                total_secs = total_secs.checked_add(num_buf)?;
                num_buf = 0;
                has_digits = false;
            }
            _ => {}
        }
    }
    if total_secs > 0 {
        Some(Duration::from_secs(total_secs))
    } else {
        None
    }
}

#[inline(always)]
fn extract_param(line: &str, letter: char) -> Option<f32> {
    let bytes = line.as_bytes();
    let l_byte = letter as u8;
    let l_upper = l_byte.to_ascii_uppercase();
    let l_lower = l_byte.to_ascii_lowercase();

    let mut i = 0;
    while i < bytes.len() {
        if (bytes[i] == l_upper || bytes[i] == l_lower)
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
        {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && !bytes[end].is_ascii_whitespace() && bytes[end] != b';' {
                end += 1;
            }
            if let Ok(val) = line[start..end].parse::<f32>() {
                return Some(val);
            }
        }
        i += 1;
    }
    None
}

#[inline(always)]
fn extract_tool_from_m620(line: &str) -> Option<u8> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if (bytes[i] == b'S' || bytes[i] == b's') && (i == 0 || bytes[i - 1].is_ascii_whitespace())
        {
            let mut j = i + 1;
            let mut num: u32 = 0;
            let mut has_digit = false;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                num = num.checked_mul(10)?.checked_add((bytes[j] - b'0') as u32)?;
                has_digit = true;
                j += 1;
            }
            if has_digit && num < 255 {
                return Some(num as u8);
            }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Рядок, на якому лексер падає: перевірка, що паніка стає помилкою.
    pub(super) const PANIC_IN_LEXER: &str = "; паніка лексера";

    const LIMITS: &str = "; CONFIG_BLOCK_START\n; gcode_flavor = marlin\n; machine_max_acceleration_x = 1000,1000\n; machine_max_acceleration_y = 1000,1000\n; machine_max_acceleration_z = 1000,1000\n; machine_max_acceleration_e = 1000,1000\n; machine_max_acceleration_extruding = 1000,1000\n; machine_max_acceleration_retracting = 1000,1000\n; machine_max_speed_x = 500,500\n; machine_max_speed_y = 500,500\n; machine_max_speed_z = 30,30\n; machine_max_speed_e = 30,30\n; machine_max_jerk_x = 0,0\n; machine_max_jerk_y = 0,0\n; machine_max_jerk_z = 0,0\n; machine_max_jerk_e = 0,0\n; CONFIG_BLOCK_END\n";

    /// Квадратна петля зовнішньої стінки 10 × 10 зі стартом у (0,0); `close` — де вона закінчується.
    fn square(close: (f32, f32)) -> String {
        format!(
            "; CHANGE_LAYER\n; Z_HEIGHT: 0.2\nG1 X0 Y0 Z0.2 F6000\n; FEATURE: Outer wall\n\
             G1 X10 Y0 E1 F1200\nG1 X10 Y10 E2\nG1 X0 Y10 E3\nG1 X{} Y{} E4\n\
             G1 E3.2 F1800\n; FEATURE: Inner wall\nG1 X5 Y5 F6000\nG1 X6 Y5 E3.5 F1200\n",
            close.0, close.1
        )
    }

    #[test]
    fn seam_is_where_outer_wall_loop_closes() {
        let toolpath = parse(&square((0.1, 0.1))).unwrap();
        let seams: Vec<_> = toolpath
            .markers
            .iter()
            .filter(|m| m.kind == Role::Seam)
            .collect();
        assert_eq!(seams.len(), 1);
        // Середина між початком (0,0) і кінцем петлі (0.1,0.1), як у GCodeProcessor.
        assert!((seams[0].pos - Vec3::new(0.05, 0.05, 0.2)).length() < 1e-5);
        // Шов стоїть після останнього сегмента петлі (індекс 4: переміщення + 4 сторони).
        assert_eq!(seams[0].segment, 4);
        // Ретракт без руху — окрема позначка.
        assert_eq!(
            toolpath
                .markers
                .iter()
                .filter(|m| m.kind == Role::Retract)
                .count(),
            1
        );
        // Петля, що не замкнулась (далі 0.25 мм), шва не дає.
        let open = parse(&square((0.0, 0.3))).unwrap();
        assert!(open.markers.iter().all(|m| m.kind != Role::Seam));
    }

    #[test]
    fn time_follows_trapezoid_with_acceleration() {
        // 100 мм з місця й до зупинки, 100 мм/с, 1000 мм/с²: по 5 мм розгону й гальмування
        // (0.1 с кожне) і 90 мм крейсерського руху (0.9 с) — 1.1 с; jerk 0 — розворот із зупинкою.
        let src = format!("{LIMITS}M204 S1000\n; CHANGE_LAYER\nG1 X100 F6000\nG1 X0\n");
        let toolpath = parse(&src).unwrap();
        assert!(
            (toolpath.estimate.total - 2.2).abs() < 1e-3,
            "{}",
            toolpath.estimate.total
        );
        assert!((toolpath.estimate.moves(MoveKind::Travel) - 2.2).abs() < 1e-3);
        assert!((toolpath.segments[0].time - 1.1).abs() < 1e-3);
        // M400 P500 додає паузу після спорожнення черги.
        let src = format!(
            "{LIMITS}M204 S1000\n; CHANGE_LAYER\nG1 X100 F6000\nG1 X0\nM400 P500\nG1 X100\nG1 X0\n"
        );
        let toolpath = parse(&src).unwrap();
        assert!(
            (toolpath.estimate.total - 4.9).abs() < 1e-3,
            "{}",
            toolpath.estimate.total
        );
        // Половинне прискорення M204 S500: 0.2 + 0.8 + 0.2 = 1.2 с на рух.
        let src = format!("{LIMITS}M204 S500\n; CHANGE_LAYER\nG1 X100 F6000\nG1 X0\n");
        assert!((parse(&src).unwrap().estimate.total - 2.4).abs() < 1e-3);
    }

    #[test]
    fn time_separates_travel_and_retract_from_extrusion() {
        let src = format!(
            "{LIMITS}M83\nM204 S1000\n; CHANGE_LAYER\n; FEATURE: Outer wall\nG1 X100 E1 F6000\nG1 X0\nG1 E-1 F600\nG1 E1\n"
        );
        let t = parse(&src).unwrap();
        let e = &t.estimate;
        let outer = e.role(Role::ExternalPerimeter);
        let extrusion = e.moves(MoveKind::Extrude);
        let retract = e.moves(MoveKind::Retract) + e.moves(MoveKind::Unretract);
        assert!((outer - extrusion - retract).abs() < 1e-4);
        assert!((e.role(Role::None) - e.moves(MoveKind::Travel)).abs() < 1e-4);
        assert!((e.roles.iter().map(|(_, t)| t).sum::<f32>() - e.total).abs() < 1e-4);
        assert!(e.moves(MoveKind::Travel) > 1.0);
        // Один рух теж має час, навіть без наступного блоку планувальника.
        let t = parse(&format!("{LIMITS}G1 X100 F6000\n")).unwrap();
        assert!((t.estimate.total - 1.1).abs() < 1e-4);
    }

    /// Прискорення на сегментах — як `store_move_vertex` в Orca: екструзія — P (друк),
    /// переміщення — T; `S` (legacy) — обидва одразу; все обрізається межами CONFIG_BLOCK.
    #[test]
    fn segment_acceleration_follows_m204_profiles() {
        let limits = "; CONFIG_BLOCK_START\n; gcode_flavor = marlin2\n; machine_max_acceleration_extruding = 2000,2000\n; machine_max_acceleration_retracting = 1500,1500\n; machine_max_acceleration_travel = 3000,3000\n; CONFIG_BLOCK_END\n";
        let src = format!(
            "{limits}M204 P1000 T2500\n; CHANGE_LAYER\n; FEATURE: Outer wall\n\
             G1 X10 E1 F1200\nG1 X20\nM204 S1200\nG1 X30 E2\nG1 X40\nM204 P500\nG1 X50 E3\nG1 X60\n\
             M204 P9999 T9999\nG1 X70 E4\nG1 X80\n"
        );
        let t = parse(&src).unwrap();
        let accels: Vec<f32> = t.segments.iter().map(|s| s.acceleration()).collect();
        assert_eq!(accels, [1000.0, 2500.0, 1200.0, 1200.0, 500.0, 1200.0, 2000.0, 3000.0]);
        // Схема на кожному сегменті бачить саме його значення.
        let options = crate::ViewOptions {
            scheme: crate::ColorScheme::Acceleration,
            hidden: vec![],
            ..Default::default()
        };
        assert_eq!(
            t.segments
                .iter()
                .map(|s| options.scheme.value(s, 0.0))
                .collect::<Vec<_>>(),
            accels
        );
        // Обидва профілі змінюються M204 S — стиль Bambu Studio (legacy marlin).
        let bambu = parse(
            "; CONFIG_BLOCK_START\n; gcode_flavor = marlin\n; machine_max_acceleration_extruding = 1000,1000\n; CONFIG_BLOCK_END\nM204 S900\n; CHANGE_LAYER\n; FEATURE: Inner wall\nG1 X10 E1\nG1 X20\n",
        )
        .unwrap();
        assert_eq!(
            bambu
                .segments
                .iter()
                .map(|s| s.acceleration())
                .collect::<Vec<_>>(),
            [900.0, 900.0]
        );
        // Без M204 — межа друку з CONFIG_BLOCK і типове переміщення (1250).
        let initial = parse(&format!(
            "{limits}; CHANGE_LAYER\n; FEATURE: Outer wall\nG1 X10 E1\nG1 X20\n"
        ))
        .unwrap();
        assert_eq!(
            initial
                .segments
                .iter()
                .map(|s| s.acceleration())
                .collect::<Vec<_>>(),
            [2000.0, 3000.0]
        );
        // Конфіг немає — типові 1500/1250, як у Bambu (DEFAULT_*).
        let defaults = parse("; CHANGE_LAYER\n; FEATURE: Outer wall\nG1 X10 E1\nG1 X20\n").unwrap();
        assert_eq!(
            defaults
                .segments
                .iter()
                .map(|s| s.acceleration())
                .collect::<Vec<_>>(),
            [1500.0, 1250.0]
        );
    }

    /// Klipper `SET_VELOCITY_LIMIT ACCEL` — одне живе обмеження для друку й переміщень.
    #[test]
    fn segment_acceleration_reads_klipper_velocity_limit() {
        let t = parse(
            "; CONFIG_BLOCK_START\n; gcode_flavor = klipper\n; machine_max_acceleration_extruding = 2000,2000\n; machine_max_acceleration_travel = 2500,2500\n; CONFIG_BLOCK_END\nSET_VELOCITY_LIMIT ACCEL=3000\n; CHANGE_LAYER\n; FEATURE: Outer wall\nG1 X10 E1\nG1 X20\n",
        )
        .unwrap();
        assert_eq!(
            t.segments
                .iter()
                .map(|s| s.acceleration())
                .collect::<Vec<_>>(),
            [2000.0, 2500.0]
        );
        // Дрібні значення заокруглюються до цілих мм/с², як у легенді Orca.
        let fine = parse("SET_VELOCITY_LIMIT ACCEL=999.6\n; CHANGE_LAYER\nG1 X10 E1\n").unwrap();
        assert_eq!(fine.segments[0].acceleration(), 1000.0);
    }

    #[test]
    fn missing_material_properties_do_not_invent_mass_or_cost() {
        let t = parse(&square((0.0, 0.0))).unwrap();
        let report = t.report(None);
        assert!(report.rows.iter().all(|r| r.filament_g.is_none()));
        assert!(report.rows.iter().any(|r| r.filament_m > 0.0));
        assert!(report.total_filament.is_none());
        assert!(report.cost.is_none());
    }

    #[test]
    fn seams_allow_overhang_and_restart_after_travel() {
        let src =
            square((0.0, 0.0)).replace("G1 X0 Y10 E3", "; FEATURE: Overhang wall\nG1 X0 Y10 E3");
        let t = parse(&(src.clone() + "G92 E0\n" + &src)).unwrap();
        assert_eq!(t.markers.iter().filter(|m| m.kind == Role::Seam).count(), 2);
        assert!(t.markers.windows(2).all(|m| m[0].segment <= m[1].segment));
        let inner = src.replace("FEATURE: Outer wall", "FEATURE: Inner wall");
        assert!(
            parse(&inner)
                .unwrap()
                .markers
                .iter()
                .all(|m| m.kind != Role::Seam)
        );
    }

    #[test]
    fn report_prefers_engine_times_and_header_totals() {
        let src = format!(
            "; HEADER_BLOCK_START\n; model printing time: 50s; total estimated time: 1m 0s\n\
             ; total filament length [mm] : 4\n; total filament weight [g] : 0.01\n; HEADER_BLOCK_END\n\
             ; CONFIG_BLOCK_START\n; filament_cost = 20\n; filament_density = 1.25\n; filament_diameter = 1.75\n\
             ; CONFIG_BLOCK_END\n{}",
            square((0.1, 0.1))
        );
        let toolpath = parse(&src).unwrap();
        let engine = crate::EngineReport::parse(
            r#"{"sliced_plates":[{"id":1,"total_predication":60.0,"feature_type_times":{"Outer wall":30.0,"Travel":6.0}}]}"#,
            Some(1),
        )
        .unwrap();
        let report = toolpath.report(Some(&engine));
        assert_eq!(report.rows_source, crate::Source::Engine);
        let outer = report
            .rows
            .iter()
            .find(|r| r.role == Role::ExternalPerimeter)
            .unwrap();
        assert_eq!(outer.time, 30.0);
        assert!((outer.share - 30.0 / 36.0).abs() < 1e-6);
        assert!((outer.filament_m - 0.004).abs() < 1e-9);
        assert_eq!(report.travel, Some((6.0, 6.0 / 36.0)));
        assert_eq!(report.prepare, Some(10.0));
        assert_eq!(report.seams, 1);
        assert_eq!(report.total_filament, Some((0.004, 0.01)));
        assert!((report.cost.unwrap() - 0.0002).abs() < 1e-12);
        // Без рушія — власна оцінка, рядки ті самі.
        let own = toolpath.report(None);
        assert_eq!(own.rows_source, crate::Source::Estimate);
        assert_eq!(own.rows.len(), report.rows.len());
    }

    /// Кінець файлу OrcaSlicer: підсумки після CONFIG_BLOCK_END, поза HEADER_BLOCK
    /// (еталон GCode.cpp:3218 і :4918 — `%.2lf`, роздільник «, », невикористані слоти — `0`,
    /// `; total filament change =` — лише якщо зміни були).
    fn orca_tail(mm: &str, cm3: &str, g: &str, total_g: &str, changes: Option<u32>, layers: u32) -> String {
        let change = changes.map_or(String::new(), |n| format!("; total filament change = {n}\n"));
        format!(
            "; filament used [mm] = {mm}\n; filament used [cm3] = {cm3}\n; filament used [g] = {g}\n\
             ; total filament used [g] = {total_g}\n; total filament cost = 1.10\n{change}\
             ; total layers count = {layers}\n"
        )
    }

    #[test]
    fn orca_summary_single_slot_fills_totals() {
        let src = format!(
            "; generated by OrcaSlicer 2.3.0 on 2026-12-17\n{LIMITS}{}",
            orca_tail("12345.67", "29.69", "36.77", "36.77", Some(3), 250)
        );
        let t = parse(&src).unwrap();
        assert_eq!(t.stats.total_filament_length_mm, Some(12345.67));
        assert_eq!(t.stats.total_filament_volume_cm3, Some(29.69));
        assert_eq!(t.stats.total_filament_weight_g, Some(36.77));
        assert_eq!(t.stats.filament_used_mm, vec![12345.67]);
        assert_eq!(t.stats.filament_used_cm3, vec![29.69]);
        assert_eq!(t.stats.filament_used_g, vec![36.77]);
        assert_eq!(t.stats.total_filament_changes, Some(3));
        assert_eq!(t.stats.total_layer_number, Some(250));
        // Як і з шапкою Bambu, звіт бере totals звідси: (м, г).
        let (m, g) = t.report(None).total_filament.unwrap();
        assert!((m - 12.34567).abs() < 1e-9);
        assert!((g - 36.77).abs() < 1e-9);
    }

    #[test]
    fn orca_summary_two_slots_sums_totals() {
        let src = format!(
            "{LIMITS}{}",
            orca_tail("12345.67, 789.01", "29.69, 1.90", "36.77, 2.30", "39.07", Some(1), 250)
        );
        let t = parse(&src).unwrap();
        assert_eq!(t.stats.filament_used_mm, vec![12345.67, 789.01]);
        assert_eq!(t.stats.filament_used_cm3, vec![29.69, 1.90]);
        assert_eq!(t.stats.filament_used_g, vec![36.77, 2.30]);
        assert!((t.stats.total_filament_length_mm.unwrap() - 13134.68).abs() < 1e-9);
        assert!((t.stats.total_filament_volume_cm3.unwrap() - 31.59).abs() < 1e-9);
        assert!((t.stats.total_filament_weight_g.unwrap() - 39.07).abs() < 1e-9);
        assert_eq!(t.stats.total_filament_changes, Some(1));
        // Невикористаний слот забивається нулем без десяткових: `0, 789.01` / `0, 2.30`.
        let src = format!(
            "{LIMITS}{}",
            orca_tail("0, 789.01", "0.00, 1.90", "0, 2.30", "2.30", None, 250)
        );
        let t = parse(&src).unwrap();
        assert_eq!(t.stats.filament_used_mm, vec![0.0, 789.01]);
        assert_eq!(t.stats.total_filament_length_mm, Some(789.01));
        assert_eq!(t.stats.total_filament_changes, None);
    }

    #[test]
    fn bambu_header_is_not_overwritten_by_orca_summary() {
        let src = format!(
            "; HEADER_BLOCK_START\n; total filament length [mm] : 4\n; total filament volume [cm^3] : 0.01\n\
             ; total filament weight [g] : 0.01\n; HEADER_BLOCK_END\n{LIMITS}\n{}",
            orca_tail("12345.67, 789.01", "29.69, 1.90", "36.77, 2.30", "39.07", Some(7), 250)
        );
        let t = parse(&src).unwrap();
        // Заголовок Bambu лишається головним.
        assert_eq!(t.stats.total_filament_length_mm, Some(4.0));
        assert_eq!(t.stats.total_filament_volume_cm3, Some(0.01));
        assert_eq!(t.stats.total_filament_weight_g, Some(0.01));
        // По-slot значення Orca зберігаються окремо, зміни філаменту — теж.
        assert_eq!(t.stats.filament_used_mm, vec![12345.67, 789.01]);
        assert_eq!(t.stats.filament_used_g, vec![36.77, 2.30]);
        assert_eq!(t.stats.total_filament_changes, Some(7));
        assert_eq!(t.report(None).total_filament, Some((0.004, 0.01)));
    }
}

/// Центр I/J або R; знак R вибирає коротку чи довгу дугу.
fn arc_center(start: Vec3, end: Vec3, line: &str, ccw: bool) -> Option<Vec3> {
    if let Some(r) = extract_param(line, 'R') {
        let d = (end - start).truncate();
        let length = d.length();
        if length < 1e-6 || length > 2.0 * r.abs() {
            return None;
        }
        let h = (r * r - length * length * 0.25).max(0.0).sqrt();
        let sign = if ccw == (r > 0.0) { 1.0 } else { -1.0 };
        let center =
            (start + end).truncate() * 0.5 + glam::Vec2::new(-d.y, d.x) * (sign * h / length);
        Some(center.extend(start.z))
    } else {
        let i = extract_param(line, 'I');
        let j = extract_param(line, 'J');
        (i.is_some() || j.is_some())
            .then(|| start + Vec3::new(i.unwrap_or(0.0), j.unwrap_or(0.0), 0.0))
    }
}

/// Внутрішні G1 Orca: відхилення 0,0125 мм; для Marlin 2 — часовий крок 50 Гц.
fn push_orca_arc(
    time: &mut TimeSink,
    start: Vec3,
    end: Vec3,
    center: Vec3,
    geometry: (f32, f32, Vec3, Vec3),
    extrusion: f32,
    feedrate: f32,
    marlin2: bool,
    meta: MoveMeta,
) -> Result<()> {
    let (length, radius, tangent, _) = geometry;
    anyhow::ensure!(
        length.is_finite() && radius.is_finite(),
        "надто складна або некоректна дуга G-code"
    );
    if radius <= 0.0 {
        return Ok(());
    }
    let angle = length / radius;
    let steps = if marlin2 {
        let mm = (8.0 * radius * 0.02)
            .sqrt()
            .min(feedrate / 50.0)
            .clamp(0.1, 2.0);
        (length / mm + 0.8).max(1.0) as usize
    } else if radius <= 0.0125 {
        if angle < std::f32::consts::PI
            || radius * (1.0 + (std::f32::consts::PI - angle * 0.5).cos()) < 0.0125
        {
            1
        } else {
            2
        }
    } else {
        (f64::from(angle) / (2.0 * (1.0 - 0.0125 / f64::from(radius)).acos()))
            .ceil()
            .max(1.0) as usize
    };
    // Bound CPU work and keep segment-index arithmetic within u32.
    anyhow::ensure!(steps <= 65_536, "надто складна або некоректна дуга G-code");
    let radial = start - center;
    let ccw = radial.x * tangent.y - radial.y * tangent.x > 0.0;
    let theta = angle * if ccw { 1.0 } else { -1.0 } / steps as f32;
    let mut prev = start;
    let theta = f64::from(theta);
    let mut radial64 = radial.truncate().as_dvec2();
    let mut z64 = f64::from(start.z);
    let (sin_step, cos_step) = if marlin2 {
        let (sin, cos) = (theta as f32).sin_cos();
        (f64::from(sin), f64::from(cos))
    } else {
        (
            theta - theta * theta * theta / 6.0,
            1.0 - theta * theta * 0.5,
        )
    };
    let mut correction = 25usize;
    for i in 1..=steps {
        let correct = if marlin2 {
            correction -= 1;
            correction == 0
        } else if correction == 0 {
            true
        } else {
            correction -= 1;
            false
        };
        if correct {
            let (sin, cos) = (theta * i as f64).sin_cos();
            radial64 = glam::DVec2::new(
                f64::from(radial.x) * cos - f64::from(radial.y) * sin,
                f64::from(radial.x) * sin + f64::from(radial.y) * cos,
            );
            correction = 25;
        } else {
            let y = radial64.x * sin_step + radial64.y * cos_step;
            radial64.x = radial64.x * cos_step - radial64.y * sin_step;
            radial64.y = f64::from(y as f32);
        }
        z64 += f64::from(end.z - start.z) / steps as f64;
        let next = if i == steps {
            end
        } else {
            Vec3::new(
                (f64::from(center.x) + radial64.x) as f32,
                (f64::from(center.y) + radial64.y) as f32,
                z64 as f32,
            )
        };
        let d = next - prev;
        // Видимі сегменти ділять загальний час, не дублюючи його для кожного внутрішнього G1.
        let count = meta.segments.1 - meta.segments.0;
        let from = meta.segments.0 + count * (i - 1) as u32 / steps as u32;
        let to = if count == 0 {
            from
        } else {
            (meta.segments.0 + count * i as u32 / steps as u32).max(from + 1)
        };
        time.push(
            Motion {
                delta: [d.x, d.y, d.z, extrusion / steps as f32],
                arc: None,
                feedrate,
            },
            MoveMeta {
                segments: (from, to),
                ..meta
            },
        );
        prev = next;
    }
    Ok(())
}

/// Параметри найчастіших рухів читаються одним проходом замість п’яти пошуків рядка.
fn motion_params(line: &str) -> [Option<f32>; 5] {
    let mut result = [None; 5];
    for word in line.split_ascii_whitespace().skip(1) {
        let index = match word.as_bytes()[0].to_ascii_uppercase() {
            b'X' => 0,
            b'Y' => 1,
            b'Z' => 2,
            b'E' => 3,
            b'F' => 4,
            _ => continue,
        };
        if result[index].is_none() {
            result[index] = word[1..].parse().ok();
        }
    }
    result
}

#[cfg(test)]
mod regression_tests {
    use super::*;
    #[test]
    fn full_circle_p_and_radius_have_time_and_filament() {
        for cmd in [
            "G2 I10 E1",
            "G3 I10 E1 P1",
            "G2 X20 R10 E1",
            "G3 X20 R-15 E1",
        ] {
            let t = parse(&format!(
                "M83\n; CHANGE_LAYER\n; FEATURE: Outer wall\n{cmd} F600\nG1 E-1\n"
            ))
            .unwrap();
            assert!(t.estimate.role(Role::ExternalPerimeter) > 3.0, "{cmd}");
            assert_eq!(t.filament[0].mm, 1.0);
            assert!(
                (t.segments.iter().map(|s| s.time).sum::<f32>()
                    - t.estimate.moves(MoveKind::Extrude))
                .abs()
                    < 0.001
            );
            if !cmd.contains('R') {
                assert!(t.markers.iter().any(|m| m.kind == Role::Seam));
            }
        }
    }
    #[test]
    fn orca_junction_slows_speedup_and_extrusion_start() {
        // Orca рахує jerk стику за векторами швидкостей (process_G1 у
        // GCodeProcessor.cpp): вхід береться в своїй подачі, вихід масштабується
        // до меншої, тож стик із розгоном нижчий, ніж межа jerk/|Δнапрямок| у
        // Bambu. Вісь E обмежується окремо — Bambu її не враховує.
        let moves = "M83\n; CHANGE_LAYER\n; FEATURE: Outer wall\
                     \nG1 X10 E0.001 F6000\
                     \nG1 X19.55 Y3 E0.002 F9000\
                     \nG1 X10 Y0 E0.001 F6000\
                     \nG0 X0 Y0 F36000\
                     \nG1 X-5 Y0.3 E0.5 F1800\n";
        let orca = parse(&format!("; generated by OrcaSlicer\n{moves}")).unwrap();
        let bambu = parse(&format!("; generated by BambuStudio\n{moves}")).unwrap();
        let slowdown = orca.estimate.total - bambu.estimate.total;
        assert!(
            (0.04..0.2).contains(&slowdown),
            "Orca має бути повільнішим на стиках із розгоном: {slowdown}"
        );
    }
    #[test]
    fn junction_models_agree_without_speed_changes() {
        // Рівномірний ланцюжок: формули стиків Orca й Bambu еквівалентні,
        // розгалуження за рушієм не змінює час без змін подачі.
        let moves = "M83\n; CHANGE_LAYER\n; FEATURE: Outer wall\
                     \nG1 X10 E0.01 F600\
                     \nG1 X0 E0.01\
                     \nG1 X10 E0.01\
                     \nG1 X0 E0.01\n";
        let orca = parse(&format!("; generated by OrcaSlicer\n{moves}")).unwrap();
        let bambu = parse(&format!("; generated by BambuStudio\n{moves}")).unwrap();
        assert_eq!(orca.estimate.total, bambu.estimate.total);
    }
    #[test]
    fn orca_arc_equals_internal_linear_moves() {
        // Повне коло R10 з допуском 0,0125 мм дає 63 внутрішні G1.
        let mut linear = String::from("M83\n; CHANGE_LAYER\n; FEATURE: Outer wall\n");
        for i in 1..=63 {
            use std::fmt::Write;
            let theta = std::f64::consts::TAU * i as f64 / 63.0;
            writeln!(
                linear,
                "G1 X{} Y{} E{} F600",
                10.0 - 10.0 * theta.cos(),
                -10.0 * theta.sin(),
                1.0 / 63.0
            )
            .unwrap();
        }
        let expected = parse(&linear).unwrap().estimate.total;
        let t = parse("; generated by OrcaSlicer\nM83\n; CHANGE_LAYER\n; FEATURE: Outer wall\nG3 I10 E1 F600\n").unwrap();
        assert!((t.estimate.total - expected).abs() < 0.01);
        assert!((t.segments.iter().map(|s| s.time).sum::<f32>() - expected).abs() < 0.01);
        let b = parse("M83\n; CHANGE_LAYER\n; FEATURE: Outer wall\nG3 I10 E1 F600\n").unwrap();
        assert!((t.estimate.total - b.estimate.total).abs() > 0.001);
    }
    #[test]
    fn g29_conditional_and_loading_delays() {
        let prefix = "; generated by BambuStudio\n; CONFIG_BLOCK_START\n; machine_prepare_compensation_time = 260\n; machine_load_filament_time = 25\n; CONFIG_BLOCK_END\n; FEATURE: Custom\nG1 X10 F600\n";
        let base = parse(prefix).unwrap().estimate.total;
        let t = parse(&format!(
            "{prefix}G29\nM622 J0\nG29\nM622 J1\nG29\nM623\nG29\nT0\nT0\nG1 X20\n"
        ))
        .unwrap();
        assert!((t.estimate.total - (base * 2.0 + 285.0)).abs() < 0.01);
        assert!((t.estimate.prepare - t.estimate.total).abs() < 0.001);
    }
    #[test]
    fn g29_without_config_key_uses_engine_default() {
        let prefix = "; generated by BambuStudio\n; FEATURE: Custom\nG1 X10 F600\n";
        let base = parse(prefix).unwrap().estimate.total;
        let t = parse(&format!("{prefix}M622 J1\nG29\nM623\n")).unwrap();
        assert!((t.estimate.total - base - 260.0).abs() < 0.01);
    }
    #[test]
    fn orca_footer_time_for_non_bbl_printer() {
        let t = parse(
            "; generated by OrcaSlicer 2.4.2\n; FEATURE: Outer wall\nG1 X10 E1 F600\n\n\
             ; estimated printing time (normal mode) = 11m 27s\n\
             ; estimated first layer printing time (normal mode) = 0.776259s\n",
        )
        .unwrap();
        assert_eq!(t.stats.total_estimated_time.map(|d| d.as_secs()), Some(687));
        assert_eq!(t.stats.model_printing_time, None);
        let header = parse(
            "; HEADER_BLOCK_START\n; model printing time: 50s; total estimated time: 1m 0s\n; HEADER_BLOCK_END\n\
             ; estimated printing time (normal mode) = 2m 0s\n",
        )
        .unwrap();
        assert_eq!(header.stats.total_estimated_time.map(|d| d.as_secs()), Some(60));
    }
    #[test]
    fn shares_sum_to_one_and_layers_match() {
        let t = parse("; HEADER_BLOCK_START\n; total estimated time: 1h\n; HEADER_BLOCK_END\nM83\n; CHANGE_LAYER\n; FEATURE: Outer wall\nG1 X10 E1 F600\nG1 X20\n; CHANGE_LAYER\n; CHANGE_LAYER\n").unwrap();
        let r = t.report(None);
        assert!(
            (r.rows.iter().map(|r| r.share).sum::<f32>() + r.travel.unwrap().1 - 1.0).abs() < 1e-6
        );
        assert_eq!(t.layers.len(), t.estimate.layers.len());
    }
    #[test]
    fn spiral_and_scarf_update_seam_z() {
        for key in ["spiral_mode", "has_scarf_joint_seam"] {
            let src = format!(
                "; CONFIG_BLOCK_START\n; {key} = 1\n; CONFIG_BLOCK_END\nM83\n; CHANGE_LAYER\n; FEATURE: Outer wall\nG1 X10 E1\nG1 X0 Z0.2 E1\nG1 X10 E1\nG1 X0 Z0.4 E1\nG1 X10 E1\nG1 X0 E1\nG1 E-1\n"
            );
            let t = parse(&src).unwrap();
            let seam = t.markers.iter().find(|m| m.kind == Role::Seam).unwrap();
            assert!((seam.pos.z - 0.4).abs() < 1e-6);
        }
    }
    #[test]
    fn klipper_command_matches_m_commands_and_reprap_units() {
        let tail =
            "M83\n; CHANGE_LAYER\n; FEATURE: Outer wall\nG1 X100 Y100 E1 F60000\nG1 X0 Y0 E1\n";
        let a = parse(&format!(
            "SET_VELOCITY_LIMIT ACCEL = 500 SQUARE_CORNER_VELOCITY=5 VELOCITY =50\n{tail}"
        ))
        .unwrap();
        let b = parse(&format!("M204 P500 T500\nM205 X5 Y5\nM203 X50 Y50\n{tail}")).unwrap();
        assert_eq!(a.estimate.total, b.estimate.total);
        let r = parse(&format!("; CONFIG_BLOCK_START\n; gcode_flavor = reprapfirmware\n; CONFIG_BLOCK_END\nM204 P500 T500\nM205 X5 Y5\nM203 X3000 Y3000\n{tail}")).unwrap();
        assert_eq!(r.estimate.total, b.estimate.total);
    }
}

#[cfg(test)]
mod input_safety_tests {
    use super::*;

    #[test]
    fn material_commands_use_zero_based_tools_and_ignore_sentinels() {
        let src = "M83\n; CHANGE_LAYER\nT1\nM621 S1A\nG1 X10 E1\nM620 S0A\nG1 X20 E2\nM621 S2A\nG1 X30 E3\nM621 S255\nM620 S65535\nM621 S65279\nG1 X40 E4\n";
        let t = parse(src).unwrap();
        assert_eq!(t.segments.iter().map(|s| s.tool).collect::<Vec<_>>(), [1, 0, 2, 2]);
        assert_eq!(t.filament.iter().find(|f| f.tool == 2).unwrap().mm, 7.0);
    }

    #[test]
    fn untagged_gcode_retains_moves_and_a_fallback_layer() {
        let t = parse("G1 Z0.2 F600\nG1 X10 E1\nG1 Y10 E2\n").unwrap();
        assert_eq!(t.segments.len(), 3);
        assert_eq!(t.layers.len(), 1);
        assert_eq!(t.layers[0].segment_range, 0..3);
        assert_eq!(t.layers[0].z, 0.2);
        assert!(t.layers[0].time_estimate.unwrap().as_secs_f32() > 0.0);
        assert!(parse("").unwrap().layers.is_empty());
        // Preparation moves must stay hidden when explicit layer tags exist.
        let tagged = parse("G1 X5\n; CHANGE_LAYER\nG1 X10\n").unwrap();
        assert_eq!(tagged.segments.len(), 1);
        assert_eq!(tagged.segments[0].from.x, 5.0);
    }

    #[test]
    fn orca_arc_subdivision_has_a_work_limit() {
        for flavor in ["marlin", "marlin2"] {
            for radius in ["1e9", "1e30"] {
                let src = format!("; generated by OrcaSlicer\n; CONFIG_BLOCK_START\n; gcode_flavor = {flavor}\n; CONFIG_BLOCK_END\n; CHANGE_LAYER\nG3 I{radius} E1 F600\n");
                assert!(parse(&src).is_err());
            }
        }
    }

    #[test]
    fn invalid_layer_durations_return_errors() {
        for dwell in ["inf", "1e30"] {
            assert!(parse(&format!("; CHANGE_LAYER\nG1 X10 F600\nG4 S{dwell}\n")).is_err());
        }
    }

    #[test]
    fn oversized_integer_fields_are_ignored() {
        let huge = "9".repeat(100);
        for value in [huge.as_str(), "18446744073709551615h", "18446744073709551615s 1s"] {
            assert!(parse_duration(value).is_none());
        }
        assert_eq!(parse_duration("1d 2h 3m 4s"), Some(Duration::from_secs(93784)));
        for command in ["M620", "M621"] {
            let t = parse(&format!("{command} S{huge}A\n; CHANGE_LAYER\nG1 X10 E1\n")).unwrap();
            assert_eq!(t.segments[0].tool, 0);
        }
    }
}

/// Конвеєр проти послідовного розбору: той самий код лексера й стану, інший розподіл потоків.
#[cfg(test)]
mod pipeline_tests {
    use super::*;
    use std::fmt::Write as _;

    /// Усе, що є в траєкторії; `Debug` чисел f32 точний, тож рівність тексту — рівність бітів.
    fn dump(t: &Result<Toolpath>) -> String {
        match t {
            Ok(t) => {
                let config: std::collections::BTreeMap<_, _> = t.stats.config.iter().collect();
                let stats = GcodeStats { config: Default::default(), ..t.stats.clone() };
                format!("{:?}{:?}{:?}{:?}{:?}{stats:?}{config:?}", t.layers, t.segments, t.markers, t.estimate, t.filament)
            }
            Err(e) => format!("{e:#}"),
        }
    }

    fn same_in_pipeline(name: &str, src: &str) {
        let one = dump(&parse_with(src, None, &Cancel::default()));
        for (lexers, chunk) in [(1, 1), (2, 7), (3, 64), (6, 1000), (6, 1 << 18)] {
            // Шматок в один байт — кожен рядок окремо: для довгих файлів завелика черга.
            if src.len() / chunk > 20_000 {
                continue;
            }
            let many = dump(&parse_with(src, Some(Pipeline { lexers, chunk }), &Cancel::default()));
            assert!(one == many, "{name}: лексерів {lexers}, шматок {chunk}");
        }
    }

    const CONFIG: &str = "; CONFIG_BLOCK_START\n; gcode_flavor = marlin2\n; machine_max_acceleration_extruding = 12000,12000\n; machine_max_acceleration_travel = 9000,9000\n; machine_max_speed_x = 500,200\n; machine_max_jerk_x = 9,9\n; machine_load_filament_time = 25\n; machine_unload_filament_time = 29\n; filament_colour = #FF0000;#00FF00;#0000FF\n; CONFIG_BLOCK_END\n";

    /// Багатоколірна пластина з усіма командами, які читає розбір. `orca` — без HEADER_BLOCK, з
    /// підсумками й конфігом у кінці; `relative` — M83.
    fn plate(orca: bool, relative: bool) -> String {
        let mut t = String::new();
        if orca {
            t += "; generated by OrcaSlicer 2.4.2 on 2026-01-01\n; THUMBNAIL_BLOCK_START\n; iVBOR;G1 X5\n; THUMBNAIL_BLOCK_END\n";
        } else {
            t += "; HEADER_BLOCK_START\n; BambuStudio 02.07.01.62\n; model printing time: 1m 0s; total estimated time: 1m 30s\n; total layer number: 12\n; filament_density: 1.26,1.24\n; HEADER_BLOCK_END\n";
            t += CONFIG;
        }
        t += "M201 X12000 Y12000 Z500 E5000\nM203 X500 Y500 Z20 E30\nM205 X9 Y9 Z3 E2.5 S1 T2\nM104 S140\nG28\nG28 X\nM622 J1\nG29 A1\nM623\nG4 S3\nM400 P500\nM1\n";
        t += if relative { "M83\n" } else { "M82\nG92 E0\n" };
        let mut e = 0.0;
        let mut extrude = |mm: f64| {
            e += mm;
            if relative { mm } else { e }
        };
        for k in 1..=12 {
            let z = f64::from(k) * 0.2;
            writeln!(t, "; CHANGE_LAYER\n; Z_HEIGHT: {z:.2}\n; LAYER_HEIGHT: 0.2\nG1 Z{z:.2} F1200\nM106 S{}\nM106 P2 S50", k * 6).unwrap();
            if k % 3 == 0 {
                writeln!(t, "M620 S{0}A\nM600 B3\nT{0}\nM621 S{0}A\nG92 E0\nM109 S{1}\nM204 S{2}", k % 4, 200 + k, 4000 + k * 100).unwrap();
            }
            writeln!(t, "M204 P{} R3000 T9000\nSET_VELOCITY_LIMIT ACCEL={} SQUARE_CORNER_VELOCITY=7", 5000 + k, 6000 + k * 10).unwrap();
            for role in ["Outer wall", "Overhang wall", "Sparse infill", "Support", "Bridge"] {
                writeln!(t, "; FEATURE: {role}\n; LINE_WIDTH: 0.4{}\nG0 X0 Y0 F30000", k % 5).unwrap();
                writeln!(t, "G1 E{:.5} F1800\nG1 X20 Y0.05 E{:.5} F{} ; коментар", extrude(0.8), extrude(0.7), 1200 + k).unwrap();
                writeln!(t, "g1 x20 y20\nG1  X20\tY20 E{:.5}", extrude(0.7)).unwrap();
                writeln!(t, "G3 X10 Y20 I-5 J{} E{:.5}\nG2 X0 Y20 R5.5 E{:.5}", f64::from(k % 3) * 0.01, extrude(0.5), extrude(0.4)).unwrap();
                writeln!(t, "G2 I3 J0 P1 E{:.5}\nG17\nG3 Z{:.2} I1.2 J0 P1 F30000", extrude(0.6), z + 0.4).unwrap();
                writeln!(t, "G1 X0 Y0 E{:.5}\n; WIPE_START\nG1 X3 E{:.5}\n; WIPE_END\nG1 E{:.5}", extrude(0.9), extrude(-0.2), extrude(-0.6)).unwrap();
            }
            writeln!(t, "; SKIPPABLE_START\n; SKIPTYPE: timelapse\nG91\nG1 Z1 F1200\nG90\nM400 S0.3\n; SKIPPABLE_END\nM221 S9{}\nM107", k % 10).unwrap();
        }
        if orca {
            t += "; filament used [mm] = 12.5, 0, 3.25\n; filament used [g] = 1.1, 0, 0.3\n; total filament change = 13\n; estimated printing time (normal mode) = 1h 2m 3s\n";
            t += CONFIG;
        }
        t
    }

    #[test]
    fn pipeline_gives_the_same_toolpath_bit_for_bit() {
        for (orca, relative) in [(false, true), (false, false), (true, true), (true, false)] {
            let src = plate(orca, relative);
            let t = parse(&src).unwrap();
            assert!(t.segments.len() > 1000 && t.layers.len() == 12 && !t.markers.is_empty() && t.estimate.total > 60.0);
            let name = format!("orca {orca}, відносна екструзія {relative}");
            same_in_pipeline(&name, &src);
            same_in_pipeline(&format!("{name}, CRLF"), &src.replace('\n', "\r\n"));
            // Обірваний файл: посеред слова, числа, блоку й багатобайтового символу.
            for cut in (1..9).map(|k| src.len() * k / 9 - 1) {
                let cut = (cut..).find(|&c| src.is_char_boundary(c)).unwrap();
                same_in_pipeline(&format!("{name}, обрив на {cut}"), &src[..cut]);
            }
            let untagged: String = src.lines().filter(|l| *l != "; CHANGE_LAYER").flat_map(|l| [l, "\n"]).collect();
            same_in_pipeline(&format!("{name}, без міток шарів"), &untagged);
        }
        for (name, src) in [("bambu", include_str!("../../../tools/fixtures/gcode-diff/bambu.gcode")), ("orca", include_str!("../../../tools/fixtures/gcode-diff/orca.gcode"))] {
            same_in_pipeline(name, src);
        }
    }

    #[test]
    fn pipeline_handles_odd_files_like_the_sequential_parser() {
        let long = format!("; CHANGE_LAYER\n; {}\nG1 X1 E1 ; {}\nG1 {}X5 E2\nG1 Y3 E3", "д".repeat(300_000), "x".repeat(400_000), " ".repeat(300_000));
        for (name, src) in [
            ("порожній", ""),
            ("порожні рядки", "\n\n\r\n \n"),
            ("без переведення в кінці", "G1 X1 E1"),
            ("лише коментар", ";"),
            ("дуже довгі рядки", &long),
            ("один рядок", &"G1 X1 ".repeat(100_000)),
            ("сміття", "G1 XYZ E\nG1 X1e40 E1\nG1 Xnan Einf\nG2 X1 I\nT999999999999\nM620 S\nG92\n\u{feff}G1 X2 E1\nG1 X\u{2028}3\n"),
            ("конфіг без кінця", "; CHANGE_LAYER\nG1 X5 E1\n; CONFIG_BLOCK_START\n; gcode_flavor = klipper\nG1 X9 E3\n"),
            // Помилка посеред файлу: Orca обмежує кількість частин дуги.
            ("завелика дуга", "; generated by OrcaSlicer\n; CHANGE_LAYER\nG1 X1 E1 F600\nG3 X2 I1e30 J1 E1\nG1 X5 E3\n"),
            ("нескінченний час", "; CHANGE_LAYER\nG1 X5 E1 F600\nG4 S1e39\nG1 X9 E3\n"),
        ] {
            same_in_pipeline(name, src);
        }
        assert!(parse("; CHANGE_LAYER\nG1 X5 E1 F600\nG4 S1e39\nG1 X9 E3\n").is_err());
    }

    /// `f` в окремому потоці: зависання — провал тесту, а не вічне очікування.
    fn finishes<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
        let (to, from) = std::sync::mpsc::channel();
        std::thread::spawn(move || to.send(f()));
        from.recv_timeout(Duration::from_secs(30)).expect("розбір завис")
    }

    #[test]
    fn panic_in_any_thread_is_an_error_not_a_hang_or_a_cut_file() {
        let body = plate(false, true).repeat(8);
        for bad in [tests::PANIC_IN_LEXER.to_owned(), format!("G4 S{}", crate::time::PANIC_IN_CLOCK)] {
            for (at, src) in [("на початку", format!("{bad}\n{body}")), ("в кінці", format!("{body}{bad}\n"))] {
                for lexers in [1, 3, 6] {
                    let src = src.clone();
                    let result = finishes(move || parse_with(&src, Some(Pipeline { lexers, chunk: 256 }), &Cancel::default()));
                    let err = result.err().unwrap_or_else(|| panic!("{bad} {at}, лексерів {lexers}: паніку проковтнуто"));
                    assert_eq!(err.to_string(), "внутрішня помилка розбору G-code");
                }
            }
        }
    }

    #[test]
    fn cancelled_parsing_stops_early() {
        let src = plate(true, true);
        let cancel = Cancel::default();
        assert!(parse_cancellable(&src, &cancel).is_ok());
        cancel.cancel();
        assert!(parse_cancellable(&src, &cancel).is_err());
        // Скасування посеред роботи, коли черги повні.
        let big = src.repeat(200);
        let cancel = Cancel::default();
        let other = cancel.clone();
        let result = finishes(move || {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(5));
                    other.cancel();
                });
                parse_with(&big, Some(Pipeline { lexers: 3, chunk: 4096 }), &cancel)
            })
        });
        assert_eq!(result.unwrap_err().to_string(), "розбір G-code скасовано");
    }

    #[test]
    fn small_files_and_few_cores_stay_sequential() {
        let lexers = |len, cores| Pipeline::choose(len, cores).map(|p| p.lexers);
        assert_eq!(lexers(PARALLEL_FROM - 1, 16), None);
        assert_eq!([1, 2, 3, 4, 8, 16, 64].map(|cores| lexers(PARALLEL_FROM, cores)), [None, None, None, Some(1), Some(4), Some(6), Some(6)]);
    }
}
