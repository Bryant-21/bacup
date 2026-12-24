//! Records are matched by (FormID, occurrence). A matched record is `changed` when its header (compression bit aside)
//! or subrecord bytes differ, `moved` when only its group path differs. Group order is compared separately: a group
//! whose shared records appear in a different order counts once in `reordered_groups`.

use std::collections::{BTreeMap, HashMap};
use std::io;

use serde_json::{Value, json};

use crate::read::{Entry, Sig, View, split_subrecords};

#[derive(Clone, Debug)]
pub struct DiffOptions {
    pub samples: usize,
    pub sigs: Option<Vec<Sig>>,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self { samples: 3, sigs: None }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SigStats {
    pub same: u64,
    pub changed: u64,
    pub moved: u64,
    pub added: u64,
    pub removed: u64,
}

impl SigStats {
    pub fn diffs(&self) -> u64 {
        self.changed + self.moved + self.added + self.removed
    }
}

#[derive(Clone, Debug)]
pub struct Sample {
    pub sig: String,
    pub form_key: String,
    pub kind: &'static str,
    pub detail: String,
}

#[derive(Clone, Debug, Default)]
pub struct DiffReport {
    pub left: String,
    pub right: String,
    pub masters_differ: bool,
    pub per_sig: BTreeMap<String, SigStats>,
    pub samples: Vec<Sample>,
    pub reordered_groups: u64,
    pub reorder_samples: Vec<String>,
}

impl DiffReport {
    pub fn diff_count(&self) -> u64 {
        self.per_sig.values().map(SigStats::diffs).sum::<u64>() + self.reordered_groups + u64::from(self.masters_differ)
    }

    pub fn is_clean(&self) -> bool {
        self.diff_count() == 0
    }

    pub fn to_json(&self) -> Value {
        json!({
            "left": self.left,
            "right": self.right,
            "clean": self.is_clean(),
            "diffs": self.diff_count(),
            "masters_differ": self.masters_differ,
            "reordered_groups": self.reordered_groups,
            "reorder_samples": self.reorder_samples,
            "per_sig": self.per_sig.iter().map(|(sig, s)| (sig.clone(), json!({
                "same": s.same, "changed": s.changed, "moved": s.moved, "added": s.added, "removed": s.removed,
            }))).collect::<serde_json::Map<_, _>>(),
            "samples": self.samples.iter().map(|s| json!({
                "sig": s.sig, "form_key": s.form_key, "kind": s.kind, "detail": s.detail,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn render(&self) -> String {
        let mut out = format!("{} vs {}\n", self.left, self.right);
        let total: u64 = self.per_sig.values().map(|s| s.same + s.changed + s.moved + s.removed).sum();
        if self.is_clean() {
            out += &format!("CLEAN: {total} records identical in bytes and position\n");
            return out;
        }
        if self.masters_differ {
            out += "masters differ\n";
        }
        out += "sig   changed    moved    added  removed     same\n";
        for (sig, s) in self.per_sig.iter().filter(|(_, s)| s.diffs() > 0) {
            out += &format!("{sig}  {:>7}  {:>7}  {:>7}  {:>7}  {:>7}\n", s.changed, s.moved, s.added, s.removed, s.same);
        }
        if self.reordered_groups > 0 {
            out += &format!("reordered groups: {}\n", self.reordered_groups);
            for sample in &self.reorder_samples {
                out += &format!("  {sample}\n");
            }
        }
        for s in &self.samples {
            out += &format!("{} {} {}: {}\n", s.kind, s.sig, s.form_key, s.detail);
        }
        out += &format!("DIFFS: {}\n", self.diff_count());
        out
    }
}

fn sig_text(sig: &Sig) -> String {
    String::from_utf8_lossy(sig).into_owned()
}

/// Keys records by (FormID, occurrence), in file order.
fn keyed<'v, 'a>(view: &'v View<'a>, opts: &DiffOptions) -> Vec<((u32, u32), &'v Entry<'a>)> {
    let mut seen: HashMap<u32, u32> = HashMap::new();
    view.entries
        .iter()
        .filter(|e| opts.sigs.as_ref().is_none_or(|sigs| sigs.contains(&e.head.sig)))
        .map(|e| {
            let n = seen.entry(e.head.form_id).or_default();
            *n += 1;
            ((e.head.form_id, *n), e)
        })
        .collect()
}

pub fn diff_views(a: &View<'_>, b: &View<'_>, opts: &DiffOptions) -> io::Result<DiffReport> {
    let mut report = DiffReport {
        left: a.plugin_name.clone(),
        right: b.plugin_name.clone(),
        masters_differ: a.masters != b.masters,
        ..Default::default()
    };
    let left = keyed(a, opts);
    let right = keyed(b, opts);
    let right_index: HashMap<(u32, u32), usize> = right.iter().enumerate().map(|(i, (k, _))| (*k, i)).collect();
    let mut matched = vec![false; right.len()];
    let mut sampled: HashMap<(String, &'static str), usize> = HashMap::new();
    let mut sample = |report: &mut DiffReport, sig: String, form_key: String, kind: &'static str, detail: &dyn Fn() -> String| {
        let count = sampled.entry((sig.clone(), kind)).or_default();
        if *count < opts.samples {
            *count += 1;
            report.samples.push(Sample { sig, form_key, kind, detail: detail() });
        }
    };

    for (key, ea) in &left {
        let sig = sig_text(&ea.head.sig);
        let stats = report.per_sig.entry(sig.clone()).or_default();
        let Some(&j) = right_index.get(key) else {
            stats.removed += 1;
            sample(&mut report, sig, a.form_key(key.0), "removed", &|| String::new());
            continue;
        };
        matched[j] = true;
        let eb = right[j].1;
        let (pa, pb) = (ea.payload.bytes()?, eb.payload.bytes()?);
        if !ea.head.content_eq(&eb.head) || pa != pb {
            stats.changed += 1;
            sample(&mut report, sig, a.form_key(key.0), "changed", &|| describe_change(ea, eb, &pa, &pb));
        } else if a.groups[ea.group as usize] != b.groups[eb.group as usize] {
            stats.moved += 1;
            let detail = || format!("{} -> {}", group_text(&a.groups[ea.group as usize]), group_text(&b.groups[eb.group as usize]));
            sample(&mut report, sig, a.form_key(key.0), "moved", &detail);
        } else {
            stats.same += 1;
        }
    }
    for (key, eb) in right.iter().enumerate().filter(|(j, _)| !matched[*j]).map(|(_, item)| item) {
        let sig = sig_text(&eb.head.sig);
        report.per_sig.entry(sig.clone()).or_default().added += 1;
        sample(&mut report, sig, b.form_key(key.0), "added", &|| group_text(&b.groups[eb.group as usize]));
    }

    // Group order over the records both sides share, by group path.
    let shared: Vec<((u32, u32), &Entry<'_>)> = left.iter().filter(|(k, _)| right_index.contains_key(k)).copied().collect();
    let mut order_a: HashMap<&[crate::read::GroupKey], Vec<(u32, u32)>> = HashMap::new();
    for (key, e) in &shared {
        order_a.entry(&a.groups[e.group as usize]).or_default().push(*key);
    }
    let mut order_b: HashMap<&[crate::read::GroupKey], Vec<(u32, u32)>> = HashMap::new();
    let shared_keys: std::collections::HashSet<(u32, u32)> = shared.iter().map(|(k, _)| *k).collect();
    for (key, e) in right.iter().filter(|(k, _)| shared_keys.contains(k)) {
        order_b.entry(&b.groups[e.group as usize]).or_default().push(*key);
    }
    let mut reordered: Vec<String> = order_a
        .iter()
        .filter(|(path, keys)| order_b.get(*path).is_some_and(|other| other != *keys))
        .map(|(path, _)| group_text(path))
        .collect();
    reordered.sort();
    report.reordered_groups = reordered.len() as u64;
    report.reorder_samples = reordered.into_iter().take(opts.samples.max(1) * 3).collect();
    Ok(report)
}

fn group_text(path: &[crate::read::GroupKey]) -> String {
    if path.is_empty() {
        return "<root>".into();
    }
    path.iter()
        .map(|g| match g.kind {
            0 => sig_text(&g.label),
            kind => format!("{kind}:{:08X}", u32::from_le_bytes(g.label)),
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn describe_change(ea: &Entry<'_>, eb: &Entry<'_>, pa: &[u8], pb: &[u8]) -> String {
    let mut parts = Vec::new();
    if !ea.head.content_eq(&eb.head) {
        parts.push(format!("header {:?} -> {:?}", ea.head, eb.head));
    }
    let (sa, sb) = (split_subrecords(pa), split_subrecords(pb));
    let differing = sa.len().max(sb.len()) - sa.iter().zip(&sb).filter(|(x, y)| x == y).count();
    if differing > 0 {
        let first = (0..sa.len().max(sb.len())).find(|&i| sa.get(i) != sb.get(i)).unwrap_or(0);
        let show = |side: Option<&(Sig, &[u8])>, other: Option<&(Sig, &[u8])>| match side {
            None => "-".to_string(),
            Some((sig, data)) => {
                let at = other.map_or(0, |(_, o)| data.iter().zip(o.iter()).position(|(x, y)| x != y).unwrap_or(data.len().min(o.len())));
                let start = at.saturating_sub(4);
                format!("{}[{}] @{at}: {}", sig_text(sig), data.len(), hex(&data[start..(start + 24).min(data.len())]))
            }
        };
        parts.push(format!(
            "{} of {}/{} subrecords differ; first #{first}: {} | {}",
            differing,
            sa.len(),
            sb.len(),
            show(sa.get(first), sb.get(first)),
            show(sb.get(first), sa.get(first))
        ));
    }
    parts.join("; ")
}
