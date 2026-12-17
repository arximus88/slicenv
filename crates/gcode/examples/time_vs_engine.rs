//! Порівнює час OrcaSlicer із шапки G-code (`total estimated time` та `model printing time`)
//! з власною оцінкою Slicenv.
//! Запуск: `cargo run --release -p gcode --example time_vs_engine -- /path/to/gcode/dir`
//! Вивід: таблиця Markdown у stdout.

use std::fs;
use std::path::Path;

fn main() -> anyhow::Result<()> {
    let dir = std::env::args().nth(1).expect("Directory with .gcode files");
    let dir_path = Path::new(&dir);

    let mut entries: Vec<_> = fs::read_dir(dir_path)?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "gcode"))
        .map(|e| e.path())
        .collect();
    entries.sort();

    if entries.is_empty() {
        eprintln!("No .gcode files found in {}", dir);
        return Ok(());
    }

    #[derive(Debug)]
    struct Row {
        file: String,
        orca_total_secs: f32,
        orca_model_secs: Option<f32>,
        slicenv_total_secs: f32,
        slicenv_prepare_secs: f32,
        slicenv_timelapse_secs: f32,
        diff_total_secs: f32,
        diff_total_pct: f32,
        diff_model_secs: Option<f32>,
        diff_model_pct: Option<f32>,
    }

    let mut rows = Vec::new();

    for path in &entries {
        let file_name = path.file_name().unwrap().to_string_lossy().to_string();
        let t = match gcode::parse_file(path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("Failed to parse {}: {}", file_name, e);
                continue;
            }
        };

        let orca_total = t.stats.total_estimated_time.map(|d| d.as_secs_f32());
        let orca_model = t.stats.model_printing_time.map(|d| d.as_secs_f32());
        let slicenv_total = t.estimate.total;
        let slicenv_prepare = t.estimate.prepare;
        let slicenv_timelapse = t.estimate.timelapse;

        let Some(orca_total_secs) = orca_total else {
            eprintln!("{} — no total time in header or footer", file_name);
            continue;
        };

        let diff_total_secs = slicenv_total - orca_total_secs;
        let diff_total_pct = if orca_total_secs != 0.0 {
            (diff_total_secs / orca_total_secs) * 100.0
        } else {
            0.0
        };

        // `model printing time` не містить підготовки, тож і від нашої оцінки її віднімаємо.
        // Не-BBL принтери (Klipper) цього рядка не пишуть — порівнюємо лише повний час.
        let (diff_model_secs, diff_model_pct) = match orca_model {
            Some(orca_model_secs) => {
                let secs = slicenv_total - slicenv_prepare - orca_model_secs;
                let pct = if orca_model_secs != 0.0 {
                    (secs / orca_model_secs) * 100.0
                } else {
                    0.0
                };
                (Some(secs), Some(pct))
            }
            None => (None, None),
        };

        rows.push(Row {
            file: file_name,
            orca_total_secs,
            orca_model_secs: orca_model,
            slicenv_total_secs: slicenv_total,
            slicenv_prepare_secs: slicenv_prepare,
            slicenv_timelapse_secs: slicenv_timelapse,
            diff_total_secs,
            diff_total_pct,
            diff_model_secs,
            diff_model_pct,
        });
    }

    if rows.is_empty() {
        eprintln!("No files with valid time data");
        return Ok(());
    }

    // Print Markdown table: vs total estimated time
    println!("## Comparison vs OrcaSlicer `total estimated time` (includes preparation)");
    println!();
    println!("| File | OrcaSlicer Total (s) | Slicenv Total (s) | Slicenv Prepare (s) | Slicenv Timelapse (s) | Diff (s) | Diff (%) |");
    println!("|------|----------------------|-------------------|---------------------|-----------------------|----------|----------|");

    for row in &rows {
        println!(
            "| {} | {:.1} | {:.1} | {:.1} | {:.1} | {:+.1} | {:+.2}% |",
            row.file,
            row.orca_total_secs,
            row.slicenv_total_secs,
            row.slicenv_prepare_secs,
            row.slicenv_timelapse_secs,
            row.diff_total_secs,
            row.diff_total_pct
        );
    }

    // Summary statistics vs total
    let diffs_total_pct: Vec<f32> = rows.iter().map(|r| r.diff_total_pct.abs()).collect();
    let diffs_total_secs: Vec<f32> = rows.iter().map(|r| r.diff_total_secs.abs()).collect();

    let mut sorted_total_pct = diffs_total_pct.clone();
    sorted_total_pct.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median_total_pct = sorted_total_pct[sorted_total_pct.len() / 2];
    let max_total_pct = sorted_total_pct.iter().copied().fold(0.0f32, f32::max);

    let mut sorted_total_secs = diffs_total_secs.clone();
    sorted_total_secs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median_total_secs = sorted_total_secs[sorted_total_secs.len() / 2];
    let max_total_secs = sorted_total_secs.iter().copied().fold(0.0f32, f32::max);

    let over_3_total = rows.iter().filter(|r| r.diff_total_pct.abs() > 3.0).count();
    let over_5_total = rows.iter().filter(|r| r.diff_total_pct.abs() > 5.0).count();
    let over_10_total = rows.iter().filter(|r| r.diff_total_pct.abs() > 10.0).count();

    println!();
    println!("### Summary vs `total estimated time`");
    println!();
    println!("- Files compared: {}", rows.len());
    println!("- Median |diff|: {:.1} s ({:.2}%)", median_total_secs, median_total_pct);
    println!("- Max |diff|: {:.1} s ({:.2}%)", max_total_secs, max_total_pct);
    println!("- Files with |diff| > 3%: {} / {}", over_3_total, rows.len());
    println!("- Files with |diff| > 5%: {} / {}", over_5_total, rows.len());
    println!("- Files with |diff| > 10%: {} / {}", over_10_total, rows.len());

    // Print Markdown table: vs model printing time
    println!();
    println!("## Comparison vs OrcaSlicer `model printing time` (excludes preparation)");
    println!();
    println!("| File | OrcaSlicer Model (s) | Slicenv Total (s) | Slicenv Prepare (s) | Slicenv Timelapse (s) | Diff (s) | Diff (%) |");
    println!("|------|----------------------|-------------------|---------------------|-----------------------|----------|----------|");

    let model_rows: Vec<&Row> = rows.iter().filter(|r| r.orca_model_secs.is_some()).collect();
    for row in &model_rows {
        let (Some(m), Some(ds), Some(dp)) =
            (row.orca_model_secs, row.diff_model_secs, row.diff_model_pct)
        else {
            continue;
        };
        println!(
            "| {} | {:.1} | {:.1} | {:.1} | {:.1} | {:+.1} | {:+.2}% |",
            row.file,
            m,
            row.slicenv_total_secs,
            row.slicenv_prepare_secs,
            row.slicenv_timelapse_secs,
            ds,
            dp
        );
    }

    // Summary statistics vs model
    let diffs_model_pct: Vec<f32> = model_rows.iter().filter_map(|r| r.diff_model_pct.map(f32::abs)).collect();
    let diffs_model_secs: Vec<f32> = model_rows.iter().filter_map(|r| r.diff_model_secs.map(f32::abs)).collect();

    let mut sorted_model_pct = diffs_model_pct.clone();
    sorted_model_pct.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median_model_pct = sorted_model_pct.get(sorted_model_pct.len() / 2).copied().unwrap_or(0.0);
    let max_model_pct = sorted_model_pct.iter().copied().fold(0.0f32, f32::max);

    let mut sorted_model_secs = diffs_model_secs.clone();
    sorted_model_secs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median_model_secs = sorted_model_secs.get(sorted_model_secs.len() / 2).copied().unwrap_or(0.0);
    let max_model_secs = sorted_model_secs.iter().copied().fold(0.0f32, f32::max);

    let over_3_model = model_rows.iter().filter(|r| r.diff_model_pct.is_some_and(|p| p.abs() > 3.0)).count();
    let over_5_model = model_rows.iter().filter(|r| r.diff_model_pct.is_some_and(|p| p.abs() > 5.0)).count();
    let over_10_model = model_rows.iter().filter(|r| r.diff_model_pct.is_some_and(|p| p.abs() > 10.0)).count();

    println!();
    println!("### Summary vs `model printing time`");
    println!();
    println!("- Files compared: {}", model_rows.len());
    println!("- Median |diff|: {:.1} s ({:.2}%)", median_model_secs, median_model_pct);
    println!("- Max |diff|: {:.1} s ({:.2}%)", max_model_secs, max_model_pct);
    println!("- Files with |diff| > 3%: {} / {}", over_3_model, rows.len());
    println!("- Files with |diff| > 5%: {} / {}", over_5_model, rows.len());
    println!("- Files with |diff| > 10%: {} / {}", over_10_model, rows.len());

    // Preparation time analysis
    println!();
    println!("## Preparation time analysis");
    println!();
    println!("| File | Orca Prepare (s) | Slicenv Prepare (s) | Diff Prepare (s) |");
    println!("|------|------------------|---------------------|------------------|");
    for row in &model_rows {
        let Some(model) = row.orca_model_secs else { continue };
        let orca_prepare = row.orca_total_secs - model;
        let diff_prepare = row.slicenv_prepare_secs - orca_prepare;
        println!(
            "| {} | {:.1} | {:.1} | {:+.1} |",
            row.file, orca_prepare, row.slicenv_prepare_secs, diff_prepare
        );
    }

    Ok(())
}