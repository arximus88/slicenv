//! Час смуг «Перегляду» на справжньому файлі: `cargo run --release -p gcode --example rhythm -- FILE…`.
use std::{hint::black_box, time::Instant};

fn best<T>(mut f: impl FnMut() -> T) -> (f64, T) {
    let mut out = None;
    let mut ms = f64::MAX;
    for _ in 0..7 {
        let start = Instant::now();
        let value = black_box(f());
        ms = ms.min(start.elapsed().as_secs_f64() * 1e3);
        out = Some(value);
    }
    (ms, out.expect("сім прогонів"))
}

fn main() -> anyhow::Result<()> {
    for path in std::env::args().skip(1) {
        let t = gcode::parse_file(&path)?;
        let (build, rhythm) = best(|| gcode::LayerRhythm::new(&t));
        let (histogram, _) = best(|| rhythm.histogram(300));
        let (big, layer) = t.layers.iter().enumerate().map(|(i, l)| (i, l.segment_range.len())).max_by_key(|l| l.1).unwrap_or_default();
        let (clock, _) = best(|| gcode::LayerClock::new(&t, big));
        let (makeup, m) = best(|| gcode::LayerMakeup::new(&t, big, 160));
        let last = t.layer_count().saturating_sub(1);
        println!(
            "{path}\n  {} сегментів, {} шарів; ритм {build:.2} мс, гістограма {histogram:.3} мс; шар {} ({layer} сегментів): годинник {clock:.3} мс, склад {makeup:.3} мс, відрізків {}",
            t.segments.len(), t.layer_count(), big + 1, m.bands.len(),
        );
        let report = t.report(None);
        println!(
            "  кінець останнього шару {:.0} с, повний час {:.0} с ({:?}), власна оцінка {:.0} с, підготовка {:.0} с; позначки {:?}; найповільніші {:?}",
            rhythm.end_of(last), report.total_time, report.total_source, t.estimate.total, t.estimate.prepare, rhythm.marks,
            rhythm.slowest.iter().map(|i| (i + 1, rhythm.layer_time(*i))).collect::<Vec<_>>(),
        );
    }
    Ok(())
}
