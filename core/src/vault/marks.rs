//! What the user marks items with: a star, tags, a folder color. Kept in one record, where every
//! mark carries the time it was set: records of two devices merge into one, the latest mark wins.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::MutexGuard;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::records::{Record, replaceable};
use super::stamped::{Stamped, milliseconds};
use super::{Vault, VaultError};
use crate::index::{Index, Node, NodeId, RecordKind};

const VERSION: u32 = 1;
const MOST_TAGS: usize = 20;
const MOST_TAG_CHARS: usize = 40;
/// Marks of an item this vault does not list are kept this long: it may still arrive from
/// another device.
const UNLISTED_KEPT_MILLISECONDS: u64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FolderColor {
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
}

/// What one item is marked with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Marks {
    pub starred: bool,
    pub tags: BTreeSet<String>,
    pub color: Option<FolderColor>,
}

/// One change the user makes to the marks of items.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MarkChange {
    Star { on: bool },
    Tag { name: String, on: bool },
    Color { color: Option<FolderColor> },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ItemMarks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    star: Option<Stamped<bool>>,
    /// Each tag on its own, so tags added on two devices are both kept.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tags: BTreeMap<String, Option<Stamped<bool>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<Stamped<Option<FolderColor>>>,
}

impl ItemMarks {
    fn merge(&mut self, other: Self) {
        self.star = self.star.take().max(other.star);
        self.color = self.color.take().max(other.color);
        for (name, stamped) in other.tags {
            let mine: &mut Option<Stamped<bool>> = self.tags.entry(name).or_default();
            *mine = mine.take().max(stamped);
        }
    }

    fn apply(&mut self, change: &MarkChange, now: u64) {
        match change {
            MarkChange::Star { on } => Stamped::set(&mut self.star, *on, now),
            MarkChange::Color { color } => Stamped::set(&mut self.color, *color, now),
            MarkChange::Tag { name, on } => {
                Stamped::set(self.tags.entry(name.clone()).or_default(), *on, now);
            }
        }
    }

    fn shown(&self) -> Marks {
        Marks {
            starred: self.star.as_ref().is_some_and(|star| star.value),
            tags: self
                .tags
                .iter()
                .filter(|(_, tag)| tag.as_ref().is_some_and(|tag| tag.value))
                .map(|(name, _)| name.clone())
                .collect(),
            color: self.color.as_ref().and_then(|color| color.value),
        }
    }

    fn latest(&self) -> u64 {
        let tags = self.tags.values().flatten().map(|tag| tag.at);
        let star = self.star.iter().map(|star| star.at);
        let color = self.color.iter().map(|color| color.at);
        tags.chain(star).chain(color).max().unwrap_or(0)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Document {
    version: u32,
    items: BTreeMap<NodeId, ItemMarks>,
}

impl Document {
    /// Several records, from several devices, as one, with those it was made of. One this version
    /// cannot read, or of a newer version, is left alone.
    fn merged(records: Vec<Record>) -> (Self, Vec<Record>) {
        let mut merged: Self = Self {
            version: VERSION,
            ..Self::default()
        };
        let mut read: Vec<Record> = Vec::new();
        for record in records {
            let Some(document) = record.parse::<Self>().filter(|one| one.version <= VERSION) else {
                continue;
            };
            for (id, marks) in document.items {
                merged.items.entry(id).or_default().merge(marks);
            }
            read.push(record);
        }
        (merged, read)
    }

    /// Drops the marks of items deleted for good, whose tags would otherwise outlive them.
    fn forget_deleted(&mut self, index: &Index, now: u64) {
        let limit: u64 = now.saturating_sub(UNLISTED_KEPT_MILLISECONDS);
        self.items.retain(|id, marks| {
            index.get(id).is_ok() || (!index.is_purged(id) && marks.latest() > limit)
        });
    }
}

/// The tag as it is kept: one line, without spaces around it.
fn checked(change: MarkChange) -> Result<MarkChange, VaultError> {
    let MarkChange::Tag { name, on } = change else {
        return Ok(change);
    };
    let name: String = name.trim().to_owned();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(VaultError::Rejected("Write a name for the tag.".to_owned()));
    }
    if name.chars().count() > MOST_TAG_CHARS {
        return Err(VaultError::Rejected(format!(
            "A tag has at most {MOST_TAG_CHARS} characters."
        )));
    }
    Ok(MarkChange::Tag { name, on })
}

impl Vault {
    /// The marks of every item that has some.
    pub fn marks(&self) -> Result<BTreeMap<NodeId, Marks>, VaultError> {
        let index: Index = self.snapshot()?.1;
        Ok(Document::merged(self.records(RecordKind::Marks)?)
            .0
            .items
            .into_iter()
            .filter(|(id, _)| index.get(id).is_ok())
            .map(|(id, marks)| (id, marks.shown()))
            .filter(|(_, marks)| *marks != Marks::default())
            .collect())
    }

    /// Marks `new`, which takes the place of `old`, as `old` is.
    pub(super) fn copy_marks(&self, old: &NodeId, new: &NodeId) -> Result<(), VaultError> {
        let Some(marks): Option<Marks> = self.marks()?.remove(old) else {
            return Ok(());
        };
        let ids: &[NodeId] = std::slice::from_ref(new);
        if marks.starred {
            self.mark(ids, MarkChange::Star { on: true })?;
        }
        marks
            .tags
            .into_iter()
            .try_for_each(|name| self.mark(ids, MarkChange::Tag { name, on: true }))
    }

    /// Applies one change to the marks of `ids`.
    pub fn mark(&self, ids: &[NodeId], change: MarkChange) -> Result<(), VaultError> {
        let change: MarkChange = checked(change)?;
        let _changing: MutexGuard<'_, ()> = self.record_change()?;
        let index: Index = self.snapshot()?.1;
        let (mut document, records): (Document, Vec<Record>) =
            Document::merged(self.records(RecordKind::Marks)?);
        // Two devices may have added more together: only one more is refused.
        let adds_tag: bool = matches!(change, MarkChange::Tag { on: true, .. });
        let now: u64 = milliseconds()?;
        for id in ids {
            let node: &Node = index.item(id)?;
            let marks: &mut ItemMarks = document.items.entry(node.id.clone()).or_default();
            marks.apply(&change, now);
            if adds_tag && marks.shown().tags.len() > MOST_TAGS {
                return Err(VaultError::Rejected(format!(
                    "An item has at most {MOST_TAGS} tags."
                )));
            }
        }
        document.forget_deleted(&index, now);
        let json: Zeroizing<Vec<u8>> = Zeroizing::new(serde_json::to_vec(&document)?);
        self.write_record(RecordKind::Marks, &json, &replaceable(&records, now))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{PASSWORD, ScratchDir, TestResult, import, new_vault};

    fn tag(name: &str, on: bool) -> MarkChange {
        MarkChange::Tag {
            name: name.to_owned(),
            on,
        }
    }

    #[test]
    fn marks_are_kept_after_a_lock_and_taken_off() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let id: NodeId = import(&vault, &scratch, "a.txt", b"a")?.id;
        let ids: [NodeId; 1] = [id.clone()];
        vault.mark(&ids, MarkChange::Star { on: true })?;
        vault.mark(&ids, tag("  Taxes ", true))?;
        vault.mark(&ids, tag("Old", true))?;
        vault.mark(&ids, tag("Old", false))?;
        vault.mark(
            &ids,
            MarkChange::Color {
                color: Some(FolderColor::Teal),
            },
        )?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        let expected: Marks = Marks {
            starred: true,
            tags: BTreeSet::from(["Taxes".to_owned()]),
            color: Some(FolderColor::Teal),
        };
        assert_eq!(vault.marks()?, BTreeMap::from([(id, expected)]));
        assert_eq!(vault.records(RecordKind::Marks)?.len(), 2);
        Ok(())
    }

    #[test]
    fn marks_of_an_item_deleted_for_good_are_forgotten() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let gone: [NodeId; 1] = [import(&vault, &scratch, "a.txt", b"a")?.id];
        let kept: [NodeId; 1] = [import(&vault, &scratch, "b.txt", b"b")?.id];
        vault.mark(&gone, tag("Secret", true))?;
        vault.trash(&gone)?;
        vault.purge(&gone)?;
        vault.mark(&kept, MarkChange::Star { on: true })?;
        // The record before stays for a while; the next one no longer has the tag.
        let with_tag: usize = vault
            .records(RecordKind::Marks)?
            .iter()
            .filter(|record| record.plain.windows(6).any(|part| part == b"Secret"))
            .count();
        assert_eq!((vault.records(RecordKind::Marks)?.len(), with_tag), (2, 1));
        assert!(vault.mark(&gone, MarkChange::Star { on: true }).is_err());
        Ok(())
    }

    #[test]
    fn a_tag_that_names_nothing_or_too_much_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let ids: [NodeId; 1] = [import(&vault, &scratch, "a.txt", b"a")?.id];
        for name in ["", "  ", "two\nlines", &"x".repeat(MOST_TAG_CHARS + 1)] {
            assert!(matches!(
                vault.mark(&ids, tag(name, true)),
                Err(VaultError::Rejected(_))
            ));
        }
        for number in 0..MOST_TAGS {
            vault.mark(&ids, tag(&number.to_string(), true))?;
        }
        assert!(vault.mark(&ids, tag("one more", true)).is_err());
        vault.mark(&ids, MarkChange::Star { on: true })?;
        Ok(())
    }

    #[test]
    fn records_of_two_devices_merge_the_same_in_any_order() -> TestResult {
        let record = |json: &str| -> Result<Record, Box<dyn std::error::Error>> {
            Ok(Record {
                id: NodeId::generate()?,
                written: 0,
                plain: Zeroizing::new(json.as_bytes().to_vec()),
            })
        };
        let id: String = "a".repeat(32);
        let one: Record = record(&format!(
            r#"{{"version":1,"items":{{"{id}":{{"star":{{"at":5,"value":true}},"tags":{{"A":{{"at":1,"value":true}}}}}}}}}}"#
        ))?;
        let two: Record = record(&format!(
            r#"{{"version":1,"items":{{"{id}":{{"star":{{"at":9,"value":false}},"tags":{{"B":{{"at":2,"value":true}}}}}}}}}}"#
        ))?;
        let broken: Record = record("not json")?;
        let id: NodeId = NodeId::try_from(id)?;
        let expected: Marks = Marks {
            starred: false,
            tags: BTreeSet::from(["A".to_owned(), "B".to_owned()]),
            color: None,
        };
        let newer: Record = record(r#"{"version":2,"items":{},"more":1}"#)?;
        let understood: [NodeId; 2] = [one.id.clone(), two.id.clone()];
        let (merged, read): (Document, Vec<Record>) =
            Document::merged(vec![one, broken, two, newer]);
        assert_eq!(merged.items[&id].shown(), expected);
        let read: Vec<NodeId> = read.into_iter().map(|record| record.id).collect();
        assert_eq!(read, understood, "the others must never be replaced");
        Ok(())
    }

    #[test]
    fn a_clock_behind_still_changes_what_a_clock_ahead_set() {
        let mut marks: ItemMarks = ItemMarks::default();
        marks.apply(&MarkChange::Star { on: true }, 1_000);
        marks.apply(&MarkChange::Star { on: false }, 10);
        assert!(!marks.shown().starred);
    }
}
