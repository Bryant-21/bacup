//! The old/new bridge. A new implementation of a stage (a fixup segment, a record phase) implements
//! [`StageImpl`]: it reads the stage's input tap and returns its record edits. The harness applies them to
//! the input ([`apply`]) and diffs the result against the old implementation's output, which is either the
//! captured `after` tap or a replay of the old code on the same input.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::read::{Entry, GroupKey, Payload, RecordHeader, Sig, View};
use crate::write::encode_subrecord;

/// `old`: the old implementation only. `new`: the new one only. `both`: run both on the same input and diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Old,
    New,
    Both,
}

impl FromStr for Mode {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        match text {
            "old" => Ok(Mode::Old),
            "new" => Ok(Mode::New),
            "both" | "both-and-diff" => Ok(Mode::Both),
            other => Err(format!("unknown bridge mode {other:?}; expected old, new or both")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedRecord {
    pub sig: Sig,
    pub form_id: u32,
    pub flags: u32,
    pub version_control: u32,
    pub form_version: u16,
    pub version2: u16,
    pub subrecords: Vec<(Sig, Vec<u8>)>,
    /// Where a new record goes; `None` keeps an existing record in place and puts a new one in the
    /// top-level group of its signature.
    pub group: Option<Vec<GroupKey>>,
}

#[derive(Clone, Debug, Default)]
pub struct StageOutput {
    pub upserts: Vec<OwnedRecord>,
    pub deletes: Vec<u32>,
}

pub struct StageInput<'a> {
    pub tap: &'a Path,
    pub source: Option<&'a Path>,
    pub masters: &'a [PathBuf],
    pub source_game: &'a str,
    pub target_game: &'a str,
    pub workers: usize,
    /// Extracted source assets, for asset-coupled stages (`regen-ab --source-extracted-dir`).
    pub source_extracted_dir: Option<&'a Path>,
    /// A writable scratch directory for asset-coupled stages; never the real mod folder.
    pub scratch: &'a Path,
}

pub trait StageImpl: Send + Sync {
    /// The tap stage this implements, as the manifest names it (`fixup:<name>`, `phase:<name>`, `record:<label>`).
    fn stage(&self) -> &str;
    fn run(&self, input: &StageInput<'_>) -> Result<StageOutput, String>;
}

/// Applies `output` to `view`: deletes drop every occurrence, upserts replace the first occurrence in place
/// (moving it when a group is given) and new records go after the last record of their group.
pub fn apply(view: &mut View<'_>, output: StageOutput) {
    let deletes: HashSet<u32> = output.deletes.into_iter().collect();
    view.entries.retain(|e| !deletes.contains(&e.head.form_id));
    let mut groups: HashMap<Vec<GroupKey>, u32> = view.groups.iter().enumerate().map(|(i, g)| (g.clone(), i as u32)).collect();
    let mut intern = |view: &mut View<'_>, path: Vec<GroupKey>| {
        *groups.entry(path.clone()).or_insert_with(|| {
            view.groups.push(path);
            (view.groups.len() - 1) as u32
        })
    };
    let first: HashMap<u32, usize> =
        view.entries.iter().enumerate().rev().map(|(i, e)| (e.head.form_id, i)).collect();
    let mut adds: HashMap<u32, Vec<Entry<'_>>> = HashMap::new();
    for record in output.upserts {
        let group = record.group.clone().map(|path| intern(view, path));
        let entry = owned_entry(&record);
        match first.get(&record.form_id) {
            Some(&at) => {
                let slot = &mut view.entries[at];
                slot.head = entry.head;
                slot.payload = entry.payload;
                if let Some(group) = group {
                    slot.group = group;
                }
            }
            None => {
                let group = group.unwrap_or_else(|| intern(view, vec![GroupKey { label: record.sig, kind: 0 }]));
                adds.entry(group).or_default().push(Entry { group, ..entry });
            }
        }
    }
    if adds.is_empty() {
        return;
    }
    let last: HashMap<u32, usize> = view.entries.iter().enumerate().map(|(i, e)| (e.group, i)).collect();
    let entries = std::mem::take(&mut view.entries);
    let mut tail: Vec<Entry<'_>> = Vec::new();
    let mut groups_without_records: Vec<u32> = adds.keys().filter(|g| !last.contains_key(g)).copied().collect();
    groups_without_records.sort_unstable();
    for group in groups_without_records {
        tail.extend(adds.remove(&group).unwrap_or_default());
    }
    for (i, entry) in entries.into_iter().enumerate() {
        let group = entry.group;
        view.entries.push(entry);
        if last.get(&group) == Some(&i) {
            view.entries.extend(adds.remove(&group).unwrap_or_default());
        }
    }
    view.entries.extend(tail);
}

fn owned_entry(record: &OwnedRecord) -> Entry<'static> {
    let mut payload = Vec::new();
    for (sig, data) in &record.subrecords {
        encode_subrecord(&mut payload, *sig, data);
    }
    Entry {
        head: RecordHeader {
            sig: record.sig,
            flags: record.flags,
            form_id: record.form_id,
            version_control: record.version_control,
            form_version: record.form_version,
            version2: record.version2,
        },
        payload: Payload::Owned(payload),
        group: 0,
    }
}

/// The edits that turn `before` into `after` (records matched by FormID, first occurrence; group moves and
/// moves to a group's end are carried). Lets a stage implemented by writing a whole plugin report itself as a [`StageOutput`].
pub fn delta(before: &View<'_>, after: &View<'_>) -> std::io::Result<StageOutput> {
    let old: HashMap<u32, (usize, &Entry<'_>)> =
        before.entries.iter().enumerate().rev().map(|(i, e)| (e.head.form_id, (i, e))).collect();
    let mut output = StageOutput::default();
    let mut kept = HashSet::new();
    let mut moved = Vec::new();
    let mut last_in_group: HashMap<&[GroupKey], usize> = HashMap::new();
    for entry in &after.entries {
        if !kept.insert(entry.head.form_id) {
            continue;
        }
        let path = &after.groups[entry.group as usize];
        let prior = old.get(&entry.head.form_id).filter(|(_, p)| &before.groups[p.group as usize] == path);
        // A record that now follows records it used to precede was moved to its group's end: a delete
        // plus a re-add, which `apply` appends there.
        let is_moved = prior.is_some_and(|&(at, _)| {
            let last = last_in_group.entry(path.as_slice()).or_insert(at);
            let behind = at < *last;
            *last = (*last).max(at);
            behind
        });
        let unchanged = !is_moved
            && prior.is_some_and(|(_, p)| {
                p.head.content_eq(&entry.head) && p.payload.bytes().ok() == entry.payload.bytes().ok()
            });
        if is_moved {
            moved.push(entry.head.form_id);
        }
        if !unchanged {
            output.upserts.push(OwnedRecord { group: Some(path.clone()), ..to_owned_record(entry)? });
        }
    }
    output.deletes = old.keys().filter(|id| !kept.contains(*id)).chain(&moved).copied().collect();
    output.deletes.sort_unstable();
    Ok(output)
}

pub fn to_owned_record(entry: &Entry<'_>) -> std::io::Result<OwnedRecord> {
    let bytes = entry.payload.bytes()?;
    Ok(OwnedRecord {
        sig: entry.head.sig,
        form_id: entry.head.form_id,
        flags: entry.head.flags & !crate::write::COMPRESSED_FLAG,
        version_control: entry.head.version_control,
        form_version: entry.head.form_version,
        version2: entry.head.version2,
        subrecords: crate::read::split_subrecords(&bytes).into_iter().map(|(s, d)| (s, d.to_vec())).collect(),
        group: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(ids: &[u32]) -> View<'static> {
        let head = |form_id| RecordHeader { sig: *b"WEAP", flags: 0, form_id, version_control: 0, form_version: 131, version2: 0 };
        View {
            plugin_name: "T.esm".into(),
            masters: Vec::new(),
            groups: vec![vec![GroupKey { label: *b"WEAP", kind: 0 }]],
            entries: ids.iter().map(|&id| Entry { head: head(id), payload: Payload::Owned(Vec::new()), group: 0 }).collect(),
        }
    }

    #[test]
    fn delta_carries_a_move_to_the_group_end() {
        let (before, after) = (view(&[1, 2, 3, 4]), view(&[1, 3, 4, 2]));
        let mut replayed = view(&[1, 2, 3, 4]);
        apply(&mut replayed, delta(&before, &after).unwrap());
        let order: Vec<u32> = replayed.entries.iter().map(|e| e.head.form_id).collect();
        assert_eq!(order, vec![1, 3, 4, 2]);
    }
}
