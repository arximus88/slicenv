//! Чия деталь за яким номером у нарізці: номери міток G-code ↔ копії проєкту за місцем на столі.
//! Рушій веде номери сам ([`slicer::object_ids`]), а друкується кожна копія там, де стоїть.
use anyhow::Result;
use project::{BuildVolume, InstanceRef, Project};
use slicer::{SliceOutput, object_ids};
use std::{collections::BTreeMap, path::Path};

/// Номери деталей у нарізці й вид столу `lo`…`hi` згори з цими номерами. `None` — рушій міток не
/// ставив або якийсь номер однозначно не вказує на копію: деталі одна над одною, інша кількість.
pub fn find(
    archive: &Path,
    project: &Project,
    plate: u32,
    lo: [f64; 2],
    hi: [f64; 2],
) -> Result<Option<(BTreeMap<u32, InstanceRef>, Vec<u32>)>> {
    let copies: BTreeMap<u32, InstanceRef> = (1..).zip(project.printable_copies(plate)).collect();
    let size = object_ids::PICK_SIZE;
    let view = project::engine_top_view(lo, hi, size);
    // Читання G-code й растеризація — окремі великі роботи, тож ідуть поруч.
    let (traces, map) = std::thread::scope(|scope| {
        let traces = scope.spawn(|| object_ids::traces(archive, plate));
        let map = project.separate_id_map(&copies, size, &view);
        (traces.join().expect("потік читання G-code"), map)
    });
    let (Some(traces), Some(mut map)) = (traces?, map?) else { return Ok(None) };
    let pixel = |[x, y]: [f64; 2]| view(project::DVec3::new(x, y, 0.0)).map(|p| [p.x, p.y]);
    let Some(owners) = traces.assign(&map, copies.len(), pixel) else { return Ok(None) };
    let ids: BTreeMap<u32, u32> = owners.iter().map(|(id, copy)| (*copy, *id)).collect();
    for pixel in map.iter_mut().filter(|copy| **copy != 0) {
        *pixel = ids[pixel];
    }
    Ok(Some((owners.iter().map(|(id, copy)| (*id, copies[copy])).collect(), map)))
}

/// Дописує в нарізку, де яка деталь, щоб її можна було пропустити під час друку. Сумнів чи
/// помилка — лише лог: файл лишається як є, а друку це не заважає.
pub fn attach(out: &SliceOutput, project: &Project, plate: u32, volume: Option<&BuildVolume>) {
    let Some(volume) = volume else { return };
    let attached = || -> Result<bool> {
        let Some((ids, map)) = find(&out.gcode_3mf, project, plate, volume.lo, volume.hi)? else { return Ok(false) };
        let named = ids.iter().map(|(id, key)| Ok((*id, project.object(key.object)?.name.clone())));
        object_ids::attach_parts(&out.gcode_3mf, plate, &named.collect::<Result<_>>()?, &map)
    };
    match attached() {
        Ok(true) => {}
        Ok(false) => eprintln!("[slice] номери деталей пластини {plate} не зіставлено: пропуск деталі недоступний"),
        Err(e) => eprintln!("[slice] номери деталей: {e:#}"),
    }
}
