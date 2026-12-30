//! Точні байти STL: оновлення `stl_io` не має змінити ні того, що ми пишемо, ні порядку вершин,
//! який читаємо (на нього спираються номери вершин і граней у проєкті).

use std::path::Path;

/// Тетраедр: заголовок із `title`, далі грані з нормалями й двома байтами ознак.
fn binary_stl(title: &[u8]) -> Vec<u8> {
    let v = [[0f32, 0., 0.], [10., 0., 0.], [0., 10., 0.], [0., 0., 10.]];
    let mut out = title.to_vec();
    out.resize(80, 0);
    out.extend(4u32.to_le_bytes());
    for face in [[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]] {
        for value in [0f32; 3].into_iter().chain(face.into_iter().flat_map(|i: usize| v[i])) {
            out.extend(value.to_le_bytes());
        }
        out.extend([0, 0]);
    }
    out
}

fn read(bytes: &[u8], dir: &Path) -> project::IndexedMesh {
    let path = dir.join("m.stl");
    std::fs::write(&path, bytes).unwrap();
    project::read_stl(&path).unwrap()
}

#[test]
fn binary_stl_keeps_vertex_and_face_order() {
    let dir = tempfile::tempdir().unwrap();
    let mesh = read(&binary_stl(b"model"), dir.path());
    assert_eq!(mesh.positions, [[0., 0., 0.], [0., 10., 0.], [10., 0., 0.], [0., 0., 10.]]);
    assert_eq!(mesh.triangles, [[0, 1, 2], [0, 2, 3], [2, 1, 3], [1, 0, 3]]);
}

/// Чимало програм пишуть «solid …» у заголовок двійкового файлу.
#[test]
fn binary_stl_with_a_solid_header_is_not_taken_for_text() {
    let dir = tempfile::tempdir().unwrap();
    let mesh = read(&binary_stl(b"solid exported by CAD"), dir.path());
    assert_eq!((mesh.positions.len(), mesh.triangles.len()), (4, 4));
}

#[test]
fn exported_stl_has_exact_layout() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("m.stl");
    std::fs::write(&source, binary_stl(b"")).unwrap();
    let project = project::Project::load(&source).unwrap();
    let keys: Vec<_> = (0..project.objects[0].instances.len())
        .map(|instance| project::InstanceRef { object: project.objects[0].id, instance })
        .collect();
    let out = dir.path().join("out.stl");
    assert_eq!(project.export_stl(&keys, &out).unwrap(), 4);
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(bytes.len(), 84 + 4 * 50);
    assert_eq!(bytes[..80], [0; 80]);
    assert_eq!(bytes[80..84], 4u32.to_le_bytes());
    let float = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    // Перша грань лежить унизу: нормаль дивиться вниз, далі три вершини й нульові ознаки.
    assert_eq!([84, 88, 92].map(float), [0., 0., -1.]);
    assert_eq!([float(96 + 12) - float(96), float(96 + 16) - float(96 + 4)], [0., 10.]);
    assert!(bytes[84..].as_chunks::<50>().0.iter().all(|face| face[48..] == [0, 0]));
}
