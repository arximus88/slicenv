//! Що сам G-code каже про себе: кількість шарів і оцінка часу (заголовок Bambu Studio й
//! OrcaSlicer, для принтерів інших виробників — кінець файлу).
use std::{
    fs::File,
    io::{self, BufRead, BufReader},
    path::Path,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub layers: Option<u32>,
    pub print_secs: Option<u64>,
}

pub fn read(path: &Path, plate: u32) -> io::Result<Facts> {
    let file = File::open(path)?;
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("3mf")) {
        return scan(BufReader::new(file));
    }
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(io::Error::other)?;
    let entry = zip
        .by_name(&format!("Metadata/plate_{plate}.gcode"))
        .map_err(io::Error::other)?;
    scan(BufReader::new(entry))
}

fn scan(mut reader: impl BufRead) -> io::Result<Facts> {
    let mut facts = Facts::default();
    let mut line = Vec::new();
    while facts.layers.is_none() || facts.print_secs.is_none() {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let Some(comment) = line.strip_prefix(b";").and_then(|l| std::str::from_utf8(l).ok()) else {
            continue;
        };
        let comment = comment.trim();
        if let Some(n) = comment
            .strip_prefix("total layer number:")
            .or_else(|| comment.strip_prefix("total layers count ="))
        {
            facts.layers = facts.layers.or(n.trim().parse().ok().filter(|n| *n > 0));
        }
        let time = comment
            .split(';')
            .find_map(|part| part.trim().strip_prefix("total estimated time:"))
            .or_else(|| comment.strip_prefix("estimated printing time (normal mode) ="));
        if let Some(text) = time {
            facts.print_secs = facts.print_secs.or(seconds(text));
        }
    }
    Ok(facts)
}

/// `1d 2h 3m 4s`; невідоме слово — `None`.
fn seconds(text: &str) -> Option<u64> {
    let mut total = 0;
    for part in text.split_whitespace() {
        let unit = match part.chars().last()? {
            'd' => 86_400,
            'h' => 3_600,
            'm' => 60,
            's' => 1,
            _ => return None,
        };
        total += part[..part.len() - 1].parse::<u64>().ok()? * unit;
    }
    (total > 0).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_bambu_header_and_the_klipper_footer() {
        let bambu = "; HEADER_BLOCK_START\n; model printing time: 5h 12m 10s; total estimated time: 5h 18m 52s\n; total layer number: 80\nG1 X1\n; total layer number: 9\n";
        assert_eq!(scan(bambu.as_bytes()).unwrap(), Facts { layers: Some(80), print_secs: Some(19_132) });
        let klipper = "G1 X1\n; total layers count = 12\n; estimated printing time (normal mode) = 1d 2m 3s\n";
        assert_eq!(scan(klipper.as_bytes()).unwrap(), Facts { layers: Some(12), print_secs: Some(86_523) });
        assert_eq!(scan("G1 X1\n; total layer number: 0\n; \u{448}\n".as_bytes()).unwrap(), Facts::default());
        assert_eq!(seconds("2 weeks"), None);
    }
}
