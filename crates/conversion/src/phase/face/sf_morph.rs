//! Starfield performance blendshapes (`morph.dat`, `MDAT` version 3) as FO4 expression morphs. Layout: `MDAT`, `u32 version`, `u32 vertexCount`,
//! `u32 morphCount`, the names (`u32 len` + chars), `u32 deltaCount`, `u32 vertexCount`, `deltaCount × 16 B` deltas (first 6 B = half3 position delta in
//! metres), then per vertex `u32 firstDelta` + a 128-bit morph mask (bit k = byte k/8, LSB first). A vertex's deltas are consecutive from `firstDelta`,
//! one per set bit in ascending morph order. FACS shapes map onto FO4's 50 `BSFaceGenMorphData::Morphs` ([`FACS`]); corrective `c_*` shapes are dropped.

use super::anim_tri::Tri;

type Delta = Vec<[f32; 3]>;

pub(crate) struct Mdat {
    pub vertex_count: usize,
    pub morphs: Vec<(String, Delta)>,
}

fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((bits >> 10) & 0x1F);
    let frac = f32::from(bits & 0x3FF);
    sign * match exp {
        0 => frac * 2f32.powi(-24),
        31 => f32::INFINITY,
        _ => (1.0 + frac / 1024.0) * 2f32.powi(exp - 15),
    }
}

pub(crate) fn read_mdat(bytes: &[u8]) -> Result<Mdat, String> {
    if bytes.get(..4) != Some(b"MDAT") {
        return Err("not an MDAT morph.dat".into());
    }
    let mut cursor = 4usize;
    let word = |cursor: &mut usize| -> Result<usize, String> {
        let raw = bytes.get(*cursor..*cursor + 4).ok_or("truncated morph.dat")?;
        *cursor += 4;
        Ok(u32::from_le_bytes(raw.try_into().unwrap()) as usize)
    };
    let (version, vertex_count, morph_count) = (word(&mut cursor)?, word(&mut cursor)?, word(&mut cursor)?);
    if version != 3 {
        return Err(format!("morph.dat version {version} (expected 3)"));
    }
    let mut names = Vec::with_capacity(morph_count);
    for _ in 0..morph_count {
        let len = word(&mut cursor)?;
        let raw = bytes.get(cursor..cursor + len).ok_or("truncated morph.dat name")?;
        cursor += len;
        names.push(String::from_utf8_lossy(raw).trim_end_matches('\0').to_string());
    }
    let (delta_count, vertices) = (word(&mut cursor)?, word(&mut cursor)?);
    if vertices != vertex_count || morph_count > 128 {
        return Err(format!("morph.dat vertex count {vertices} != {vertex_count} or {morph_count} morphs"));
    }
    let deltas = bytes.get(cursor..cursor + delta_count * 16).ok_or("truncated morph.dat deltas")?;
    let table = bytes.get(cursor + delta_count * 16..cursor + delta_count * 16 + vertex_count * 20).ok_or("truncated morph.dat vertices")?;
    let mut morphs: Vec<(String, Delta)> = names.into_iter().map(|n| (n, vec![[0.0; 3]; vertex_count])).collect();
    for (vertex, row) in table.chunks_exact(20).enumerate() {
        let mut next = u32::from_le_bytes(row[..4].try_into().unwrap()) as usize;
        for morph in 0..morph_count {
            if row[4 + morph / 8] >> (morph % 8) & 1 == 0 {
                continue;
            }
            let d = deltas.get(next * 16..next * 16 + 6).ok_or("morph.dat delta index out of range")?;
            morphs[morph].1[vertex] = std::array::from_fn(|axis| half(u16::from_le_bytes([d[2 * axis], d[2 * axis + 1]])));
            next += 1;
        }
    }
    Ok(Mdat { vertex_count, morphs })
}

/// FO4 morph ← weighted Starfield shapes, written for the left side; [`expression_morphs`] mirrors the
/// `L`/`R` names. `LMidBrowDn`/`LOutBrowDn` (and R) split `browLowerer` by distance from the midline.
pub(crate) const FACS: &[(&str, &[(&str, f32)])] = &[
    ("BrowSqueeze", &[("browLowererL", 0.5), ("browLowererR", 0.5)]),
    ("JawFwd", &[("jawThrust", 1.0)]),
    ("JawOpen", &[("jawOpen", 1.0)]),
    ("LBrowOutUp", &[("outerBrowRaiseL", 1.0)]),
    ("LCheekUp", &[("cheekRaiseL", 1.0)]),
    ("LFrown", &[("lipCornerDepressL", 1.0)]),
    ("LJaw", &[("jawLeft", 1.0)]),
    ("LLipCornerIn", &[("lipCornerInL", 1.0)]),
    ("LLipCornerOut", &[("lipStretchL", 1.0)]),
    ("LLwrLidUp", &[("lidTightenerL", 1.0)]),
    ("LLwrLipDn", &[("lowerLipDepressL", 1.0)]),
    ("LLwrLipUp", &[("lowerLipUpL", 1.0)]),
    ("LMidBrowDn", &[("browLowererL", 1.0)]),
    ("LMidBrowUp", &[("innerBrowRaiseL", 1.0)]),
    ("LNoseUp", &[("noseWrinkleL", 1.0)]),
    ("LOutBrowDn", &[("browLowererL", 1.0)]),
    ("LSmile", &[("lipCornerPullL", 1.0)]),
    ("LUprLidDn", &[("eyeClosedL", 1.0)]),
    ("LUprLidUp", &[("eyeOpenL", 1.0)]),
    ("LUprLipDn", &[("upperLipDownL", 1.0)]),
    ("LUprLipUp", &[("upperLipRaiseL", 1.0)]),
    ("LwrLipFunnel", &[("lowerLipFunnel", 1.0)]),
    ("LwrLipRollIn", &[("lowerLipSuck", 1.0)]),
    ("LwrLipRollOut", &[("lowerLipPuff", 1.0)]),
    ("Pucker", &[("lipPucker", 1.0)]),
    ("StickyLips", &[("lipPress", 1.0), ("lipZipperL", 0.5), ("lipZipperR", 0.5)]),
    ("UprLipFunnel", &[("upperLipFunnel", 1.0)]),
    ("UprLipRollIn", &[("upperLipSuck", 1.0)]),
    ("UprLipRollOut", &[("upperLipPuff", 1.0)]),
    ("Tongue", &[("tongueOut", 1.0)]),
];

/// Width (FO4 units) of the mid brow: `browLowerer` vertices within 1 unit of the midline are all
/// `MidBrowDn`, past 4 units all `OutBrowDn`.
const MID_BROW: (f32, f32) = (1.0, 4.0);

pub(crate) fn mirror(name: &str) -> String {
    if let Some(stem) = name.strip_suffix("Left") {
        return format!("{stem}Right");
    }
    match name.strip_suffix('L') {
        Some(stem) => format!("{stem}R"),
        None => name.to_string(),
    }
}

/// The left-side FO4 name's right twin (`LSmile` → `RSmile`), `None` for a centre morph.
fn right_twin(fo4: &str) -> Option<String> {
    fo4.strip_prefix('L').filter(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase())).map(|rest| format!("R{rest}"))
}

/// FO4 expression morphs from a part's Starfield shapes. `positions` are the part's FO4 vertices (for
/// the brow split, midline = their mean x); `to_fo4` maps a Starfield delta (metres) into them. Only
/// morphs with a source shape are returned, in FO4 engine order.
pub(crate) fn expression_morphs(mdat: &Mdat, positions: &[[f32; 3]], to_fo4: &[[f32; 3]; 3]) -> Vec<(String, Delta)> {
    let shape = |name: &str| mdat.morphs.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, d)| d);
    let centre = positions.iter().map(|p| p[0]).sum::<f32>() / positions.len().max(1) as f32;
    let mid = |i: usize| ((MID_BROW.1 - (positions[i][0] - centre).abs()) / (MID_BROW.1 - MID_BROW.0)).clamp(0.0, 1.0);
    let build = |fo4: &str, sources: &[(String, f32)]| -> Option<Delta> {
        let found: Vec<(&Delta, f32)> = sources.iter().filter_map(|(n, w)| shape(n).map(|d| (d, *w))).collect();
        if found.is_empty() {
            return None;
        }
        let split = if fo4.ends_with("MidBrowDn") { Some(true) } else if fo4.ends_with("OutBrowDn") { Some(false) } else { None };
        let mut out = vec![[0f32; 3]; mdat.vertex_count];
        for (i, o) in out.iter_mut().enumerate() {
            let side = match split {
                Some(true) if i < positions.len() => mid(i),
                Some(false) if i < positions.len() => 1.0 - mid(i),
                _ => 1.0,
            };
            for (delta, w) in &found {
                let d = delta[i];
                for (axis, value) in o.iter_mut().enumerate() {
                    *value += side * w * (to_fo4[axis][0] * d[0] + to_fo4[axis][1] * d[1] + to_fo4[axis][2] * d[2]);
                }
            }
        }
        Some(out)
    };
    let mut morphs: Vec<(String, Delta)> = Vec::new();
    for (fo4, sources) in FACS {
        let left: Vec<(String, f32)> = sources.iter().map(|(n, w)| (n.to_string(), *w)).collect();
        morphs.extend(build(fo4, &left).map(|d| (fo4.to_string(), d)));
        if let Some(right) = right_twin(fo4) {
            let mirrored: Vec<(String, f32)> = sources.iter().map(|(n, w)| (mirror(n), *w)).collect();
            morphs.extend(build(&right, &mirrored).map(|d| (right, d)));
        }
    }
    let order = |name: &str| super::anim_tri::FO4_FACE_MORPHS.iter().position(|m| *m == name).unwrap_or(usize::MAX);
    morphs.sort_by_key(|(name, _)| order(name));
    morphs
}

/// FO4 morph channel (`BSFaceGenMorphData::Morphs` index) ← the Starfield curves that drive it, for performance LIPs: the morph's weight
/// is the strongest of its curves. `BrowSqueeze` is left out: driving it too would lower the brow twice.
pub(crate) fn lip_channels() -> Vec<(usize, Vec<String>)> {
    let channel = |name: &str| super::anim_tri::FO4_FACE_MORPHS.iter().position(|m| *m == name);
    let mut out = Vec::new();
    for (fo4, sources) in FACS.iter().filter(|(fo4, _)| *fo4 != "BrowSqueeze") {
        out.extend(channel(fo4).map(|c| (c, sources.iter().map(|(n, _)| n.to_string()).collect())));
        if let Some(right) = right_twin(fo4) {
            out.extend(channel(&right).map(|c| (c, sources.iter().map(|(n, _)| mirror(n)).collect())));
        }
    }
    out.sort_by_key(|(c, _)| *c);
    out
}

#[cfg(test)]
pub(crate) fn lip_channel_index(fo4_morph: &str) -> Option<usize> {
    super::anim_tri::FO4_FACE_MORPHS.iter().position(|m| *m == fo4_morph)
}

pub(crate) fn part_tri_bytes(positions: &[[f32; 3]], triangles: &[[u32; 3]], morphs: Vec<(String, Delta)>) -> Vec<u8> {
    let triangles = triangles.iter().map(|t| t.map(|v| v as i32)).collect();
    Tri::new(positions.to_vec(), triangles, morphs).to_bytes()
}

/// Least-squares linear map (rotation and scale, no translation) taking centred `source` points onto
/// centred `target` points: how a Starfield shape-space delta moves in the converted FO4 shape.
pub(crate) fn fit_linear(source: &[[f32; 3]], target: &[[f32; 3]]) -> Option<[[f32; 3]; 3]> {
    if source.len() != target.len() || source.len() < 4 {
        return None;
    }
    let mean = |points: &[[f32; 3]]| -> [f64; 3] {
        std::array::from_fn(|axis| points.iter().map(|p| f64::from(p[axis])).sum::<f64>() / points.len() as f64)
    };
    let (ms, mt) = (mean(source), mean(target));
    let (mut xx, mut yx) = ([[0f64; 3]; 3], [[0f64; 3]; 3]);
    for (s, t) in source.iter().zip(target) {
        let x: [f64; 3] = std::array::from_fn(|a| f64::from(s[a]) - ms[a]);
        let y: [f64; 3] = std::array::from_fn(|a| f64::from(t[a]) - mt[a]);
        for i in 0..3 {
            for j in 0..3 {
                xx[i][j] += x[i] * x[j];
                yx[i][j] += y[i] * x[j];
            }
        }
    }
    let inv = invert3(&xx)?;
    Some(std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| yx[i][k] * inv[k][j]).sum::<f64>() as f32)))
}

fn invert3(m: &[[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let c = |r: usize, k: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (k1, k2) = ((k + 1) % 3, (k + 2) % 3);
        m[r1][k1] * m[r2][k2] - m[r1][k2] * m[r2][k1]
    };
    let det = m[0][0] * c(0, 0) + m[0][1] * c(0, 1) + m[0][2] * c(0, 2);
    (det.abs() > 1e-18).then(|| std::array::from_fn(|i| std::array::from_fn(|j| c(j, i) / det)))
}

#[cfg(test)]
pub(crate) fn parse_tri_for_tests(bytes: &[u8]) -> (usize, Vec<String>) {
    let tri = Tri::parse(bytes).unwrap();
    (tri.vertex_count(), tri.morphs.iter().map(|(n, _)| n.clone()).collect())
}

#[cfg(test)]
pub(crate) fn parse_tri_morph_for_tests(bytes: &[u8], name: &str) -> (Vec<[f32; 3]>, Delta) {
    let tri = Tri::parse(bytes).unwrap();
    let delta = tri.morphs.iter().find(|(n, _)| n == name).unwrap().1.clone();
    (tri.positions().to_vec(), delta)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mdat_bytes(names: &[&str], vertices: usize, rows: &[(usize, usize, [f32; 3])]) -> Vec<u8> {
        let mut out = b"MDAT".to_vec();
        for v in [3u32, vertices as u32, names.len() as u32] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for n in names {
            out.extend_from_slice(&(n.len() as u32).to_le_bytes());
            out.extend_from_slice(n.as_bytes());
        }
        let mut sorted = rows.to_vec();
        sorted.sort_by_key(|(v, m, _)| (*v, *m));
        out.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
        out.extend_from_slice(&(vertices as u32).to_le_bytes());
        for (_, _, d) in &sorted {
            for c in d {
                let bits: u16 = [(0.0, 0), (0.5, 0x3800), (1.0, 0x3C00), (2.0, 0x4000), (-1.0, 0xBC00)].iter().find(|(v, _)| *v == *c).unwrap().1;
                out.extend_from_slice(&bits.to_le_bytes());
            }
            out.extend_from_slice(&[0; 10]);
        }
        let mut first = 0u32;
        for v in 0..vertices {
            let mut mask = [0u8; 16];
            for (_, m, _) in sorted.iter().filter(|(rv, _, _)| *rv == v) {
                mask[m / 8] |= 1 << (m % 8);
            }
            out.extend_from_slice(&first.to_le_bytes());
            out.extend_from_slice(&mask);
            first += mask.iter().map(|b| b.count_ones()).sum::<u32>();
        }
        out
    }

    #[test]
    fn mdat_deltas_land_on_their_vertex_and_morph() {
        let bytes = mdat_bytes(&["jawOpen", "lipCornerPullL", "lipCornerPullR"], 3, &[(0, 0, [0.0, 0.0, -1.0]), (2, 1, [1.0, 0.0, 0.0]), (2, 2, [-1.0, 0.5, 0.0])]);
        let mdat = read_mdat(&bytes).unwrap();
        assert_eq!(mdat.vertex_count, 3);
        assert_eq!(mdat.morphs[0].1, [[0.0, 0.0, -1.0], [0.0; 3], [0.0; 3]]);
        assert_eq!(mdat.morphs[1].1[2], [1.0, 0.0, 0.0]);
        assert_eq!(mdat.morphs[2].1[2], [-1.0, 0.5, 0.0]);
    }

    #[test]
    fn facs_shapes_become_fo4_morphs_scaled_mirrored_and_split() {
        let bytes = mdat_bytes(
            &["jawOpen", "lipCornerPullL", "lipCornerPullR", "browLowererL", "c_jawdrop"],
            3,
            &[(0, 0, [0.0, 0.0, -1.0]), (1, 1, [1.0, 0.0, 0.0]), (1, 2, [2.0, 0.0, 0.0]), (0, 3, [0.0, 0.0, 1.0]), (2, 3, [0.0, 0.0, 1.0]), (1, 4, [1.0, 1.0, 1.0])],
        );
        let mdat = read_mdat(&bytes).unwrap();
        let scale = [[10.0, 0.0, 0.0], [0.0, 10.0, 0.0], [0.0, 0.0, 10.0]];
        let positions = [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [5.0, 0.0, 0.0]];
        let morphs = expression_morphs(&mdat, &positions, &scale);
        let names: Vec<&str> = morphs.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["BrowSqueeze", "JawOpen", "LMidBrowDn", "LOutBrowDn", "LSmile", "RSmile"], "engine order, correctives dropped");
        let get = |n: &str| &morphs.iter().find(|(m, _)| m == n).unwrap().1;
        assert_eq!(get("JawOpen")[0], [0.0, 0.0, -10.0]);
        assert_eq!(get("RSmile")[1], [20.0, 0.0, 0.0]);
        assert_eq!(get("BrowSqueeze")[0], [0.0, 0.0, 5.0], "half of the left lowerer (the right one is absent)");
        assert!(get("LMidBrowDn")[0][2] > 7.0 && get("LOutBrowDn")[2][2] > 7.0);
        let total: f32 = get("LMidBrowDn")[2][2] + get("LOutBrowDn")[2][2];
        assert!((total - 10.0).abs() < 1e-5, "the split keeps the whole shape");
    }

    #[test]
    fn linear_fit_recovers_scale_and_axis_swap() {
        let source: Vec<[f32; 3]> = (0..20).map(|i| [i as f32 * 0.1, (i * i % 7) as f32 * 0.05, (i % 3) as f32 * 0.2]).collect();
        let target: Vec<[f32; 3]> = source.iter().map(|p| [-p[1] * 70.0 + 3.0, p[0] * 70.0, p[2] * 70.0 + 120.0]).collect();
        let a = fit_linear(&source, &target).unwrap();
        let expect = [[0.0, -70.0, 0.0], [70.0, 0.0, 0.0], [0.0, 0.0, 70.0]];
        for i in 0..3 {
            for j in 0..3 {
                assert!((a[i][j] - expect[i][j]).abs() < 1e-2, "{a:?}");
            }
        }
    }
}
