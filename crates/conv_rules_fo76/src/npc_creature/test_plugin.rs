use conv_core::plugin::{Plugin, Rec, Sub};

pub fn sub(sig: &[u8; 4], data: impl Into<Vec<u8>>) -> Sub {
    Sub { sig: *sig, data: data.into() }
}

pub fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
    Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
}

fn encode(rec: &Rec) -> Vec<u8> {
    let body: Vec<u8> = rec
        .subs
        .iter()
        .flat_map(|s| s.sig.iter().copied().chain((s.data.len() as u16).to_le_bytes()).chain(s.data.iter().copied()))
        .collect();
    let mut out = rec.sig.to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(rec.flags.to_le_bytes());
    out.extend(rec.form_id.to_le_bytes());
    out.extend([0u8; 8]);
    out.extend(body);
    out
}

pub fn plugin(name: &str, masters: &[&str], records: &[Rec]) -> Plugin {
    let mut header = vec![sub(b"HEDR", [1.0f32.to_le_bytes(), 0u32.to_le_bytes(), 0x900u32.to_le_bytes()].concat())];
    for m in masters {
        header.push(sub(b"MAST", [m.as_bytes(), &[0]].concat()));
        header.push(sub(b"DATA", vec![0; 8]));
    }
    let mut bytes = encode(&rec(b"TES4", 0, header));
    let mut sigs: Vec<[u8; 4]> = Vec::new();
    for r in records {
        if !sigs.contains(&r.sig) {
            sigs.push(r.sig);
        }
    }
    for sig in sigs {
        let body: Vec<u8> = records.iter().filter(|r| r.sig == sig).flat_map(encode).collect();
        bytes.extend(b"GRUP");
        bytes.extend(((body.len() + 24) as u32).to_le_bytes());
        bytes.extend(sig);
        bytes.extend([0u8; 12]);
        bytes.extend(body);
    }
    Plugin::from_bytes(name, bytes).unwrap()
}
