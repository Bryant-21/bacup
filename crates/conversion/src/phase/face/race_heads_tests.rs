use super::*;

fn table(sex: &Sex) -> Table {
    Table::parse(sex.table).unwrap()
}

#[test]
fn the_head_tables_leave_a_seam_unmoved_and_carry_a_whole_face() {
    for sex in &SEXES {
        let table = table(sex);
        let moved = table.carry(&vec![[0.0, 1.0, 0.0]; 1024]);
        let (still, whole) = (moved.iter().filter(|v| **v == [0.0; 3]).count(), moved.iter().filter(|v| (v[1] - 1.0).abs() < 0.05).count());
        assert!(still > 50, "{}: {still} of {} stay", sex.name, moved.len());
        assert!(whole * 2 > moved.len(), "{}: {whole} of {} move with their Skyrim point", sex.name, moved.len());
        assert!(table.points.sample_count > table.shape.len(), "the rear head's rows follow the face's");
    }
}

#[test]
fn a_triangle_turned_inside_out_is_smoothed_back() {
    let side = 6;
    let rest: Vec<V3> = (0..side * side).map(|i| [(i % side) as f32 * 0.5, 0.0, (i / side) as f32 * 0.5]).collect();
    let mut triangles = Vec::new();
    for (x, z) in (0..side - 1).flat_map(|z| (0..side - 1).map(move |x| (x, z))) {
        let at = z * side + x;
        triangles.extend([[at, at + 1, at + side], [at + 1, at + side + 1, at + side]]);
    }
    let mut delta = vec![[0.0, 0.1, 0.0]; rest.len()];
    delta[0] = [0.0; 3];
    delta[2 * side + 2] = [0.8, 0.1, 0.0];
    assert!(!folded(&rest, &triangles, &delta).is_empty());
    let smoothed = unfold(&rest, &triangles, delta);
    assert!(folded(&rest, &triangles, &smoothed).is_empty());
    assert_eq!(smoothed[0], [0.0; 3], "a vertex on a seam never moves");
}

#[test]
fn the_usual_tint_color_comes_first() {
    let interner = StringInterner::new();
    let key = |local| FieldValue::FormKey(FormKey { local, plugin: interner.intern("Skyrim.esm") });
    let mut race = Record::new(SigCode(*b"RACE"), FormKey { local: 1, plugin: interner.intern("Skyrim.esm") });
    let mask = FieldValue::String(interner.intern("SkinTone.dds"));
    for (sig, value) in [
        (*b"NAM0", FieldValue::None), (*b"FNAM", FieldValue::None), (*b"TINT", mask), (*b"TIND", key(12)),
        (*b"TINC", key(10)), (*b"TINV", FieldValue::Float(1.0)), (*b"TINC", key(12)), (*b"TINV", FieldValue::Float(0.4)),
    ] {
        race.fields.push(FieldEntry { sig: SubrecordSig(sig), value });
    }
    let colors: Vec<u32> = race_tints(&race, true, &interner)[0].2.iter().map(|(key, _)| key.local).collect();
    assert_eq!(colors, [12, 10]);
    assert!(race_tints(&race, false, &interner).is_empty());
}

#[test]
fn a_lost_extra_part_leaves_the_vanilla_one() {
    let interner = StringInterner::new();
    let key = |local| FormKey { local, plugin: interner.intern("Out.esm") };
    let mut record = Record::new(SigCode(*b"HDPT"), key(1));
    for extra in [2, 3, 4] {
        record.fields.push(FieldEntry { sig: SubrecordSig(*b"HNAM"), value: FieldValue::FormKey(key(extra)) });
    }
    replace_lost_extras(&mut record, &HashMap::from([(key(2), Some(key(20))), (key(3), None)]));
    assert_eq!(field_form_keys(&record, *b"HNAM").collect::<Vec<_>>(), [key(20), key(4)]);
}

fn extracted() -> (PathBuf, PathBuf) {
    let root = PathBuf::from(std::env::var("B21_EXTRACTED").expect("set B21_EXTRACTED"));
    (root.join("skyrimse"), root.join("fo4"))
}

fn maps() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/embedded/translation_maps")
}

#[test]
#[ignore = "needs the games' extracted files"]
fn every_race_head_keeps_fo4s_mesh_and_neck_and_the_races_shape() {
    let (source, target) = extracted();
    let scratch = tempfile::tempdir().unwrap();
    for sex in &SEXES {
        let heads = Heads::load(sex, &source, &target, &maps()).unwrap();
        let lowest = heads.rest.iter().map(|v| v[2]).fold(f32::INFINITY, f32::min);
        for (_, race) in RACES {
            let fit = Fit::new(&heads, race).unwrap();
            let delta: Vec<V3> = fit.moves.iter().map(|(_, delta)| *delta).collect();
            let folds = folded(&heads.rest, &heads.triangles, &delta);
            folds.iter().for_each(|triangle| eprintln!("  {:?}", triangle.map(|v| heads.rest[v])));
            let folds = folds.len();
            let most = delta.iter().map(|delta| length(*delta)).fold(0.0, f32::max);
            eprintln!("{} {race}: furthest move {most:.2}, {folds} folded", sex.name);
            assert!(folds <= 4 && (0.3..5.0).contains(&most));

            let out = scratch.path().join(format!("{}{race}.nif", sex.name));
            let vanilla = target.join(format!("{FO4_HEADS}/base{}head.nif", sex.name));
            write_refit(&vanilla, &out, &fit, race == "OrcRace").unwrap();
            for twin in ["", "_faceBones"] {
                let named = |path: &Path| path.with_file_name(format!("{}{twin}.nif", path.file_stem().unwrap().to_str().unwrap()));
                let (before, after) = (NifFile::load(named(&vanilla)).unwrap(), NifFile::load(named(&out)).unwrap());
                let shape = shapes(&before)[0];
                assert_eq!(shapes(&after), [shape]);
                assert_eq!(before.blocks[shape].get_field("Triangles"), after.blocks[shape].get_field("Triangles"));
                let vertices = |nif: &NifFile| match nif.blocks[shape].get_field("Vertex Data") {
                    Some(NifValue::Array(vertices)) => vertices.clone(),
                    _ => panic!(),
                };
                let (before, after) = (vertices(&before), vertices(&after));
                assert_eq!(before.len(), after.len());
                for (v, (before, after)) in before.iter().zip(&after).enumerate() {
                    let (NifValue::Struct(before), NifValue::Struct(after)) = (before, after) else { panic!() };
                    assert_eq!(before.get("UV"), after.get("UV"));
                    if !(race == "OrcRace" && !twin.is_empty()) {
                        assert_eq!(before.get("Bone Weights"), after.get("Bone Weights"));
                        assert_eq!(before.get("Bone Indices"), after.get("Bone Indices"));
                    }
                    if delta[v] == [0.0; 3] {
                        assert_eq!(before, after, "{race} vertex {v} on a seam");
                    } else {
                        let at = nif_vec3(after.get("Vertex").unwrap()).unwrap();
                        assert!(length(sub(at, add(heads.rest[v], delta[v]))) < 0.01, "{race} vertex {v}");
                    }
                    if heads.rest[v][2] < lowest + 0.5 {
                        assert_eq!(before, after, "{race} neck vertex {v}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_fold_turns_as_the_surface_without_it() {
    use nif_core_native::operations::access::{structure, triangle_value};
    let turned = |unfolded: Option<&[Vec<V3>; 2]>| {
        let mut nif = NifFile::new("fo4");
        let shape = nif.add_block("BSSubIndexTriShape", None);
        let vertex = |at: V3| structure([("Vertex", NifValue::Vec3(at)), ("Normal", NifValue::Vec3([0.0, 1.0, 0.0]))]);
        nif.blocks[shape].set_field("Vertex Data", NifValue::Array([[-1.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 0.02, 0.9]].map(vertex).to_vec()));
        nif.blocks[shape].set_field("Triangles", NifValue::Array(vec![triangle_value([0, 1, 2])]));
        move_unfolded(&mut nif, shape, &[[0.0; 3], [0.0; 3], [0.0, 0.0, 0.2]], unfolded);
        let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field("Vertex Data") else { panic!() };
        let NifValue::Struct(edge) = &vertices[2] else { panic!() };
        nif_vec3(&edge["Normal"]).unwrap()[1]
    };
    assert!(turned(None) < 0.0, "the small move turns the fold over");
    let hanging = vec![[-1.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 0.0, -1.0]];
    assert!(turned(Some(&[hanging.clone(), hanging])) > 0.99);
}
