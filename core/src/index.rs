//! The encrypted tree of folders and files: names, sizes and types.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::crypto::{random_bytes, to_hex};
use crate::zone::Zone;

const NODE_ID_LENGTH: usize = 32;
const MAX_NAME_BYTES: usize = 255;
/// Raised whenever the index gains something an older build would drop on its next save.
const INDEX_VERSION: u32 = 2;
/// Indexes saved before the version field existed.
const UNVERSIONED: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NodeId(String);

/// Digits of an id made for someone that are drawn at random; the others tell who made it.
const DRAWN_DIGITS: usize = 16;
const MAKER_CONTEXT: &str = "fortress shared item maker v1";

fn maker_mark(maker: &str, drawn: &str) -> String {
    let hash: [u8; 32] = blake3::derive_key(MAKER_CONTEXT, [maker, drawn].concat().as_bytes());
    to_hex(&hash[..(NODE_ID_LENGTH - DRAWN_DIGITS) / 2])
}

impl NodeId {
    pub fn generate() -> anyhow::Result<Self> {
        Ok(Self(to_hex(&random_bytes::<16>()?)))
    }

    /// An id only the one named `maker` can give to an item (`is_made_by`).
    pub fn generate_for(maker: &str) -> anyhow::Result<Self> {
        let drawn: String = to_hex(&random_bytes::<8>()?);
        let mark: String = maker_mark(maker, &drawn);
        Ok(Self(drawn + &mark))
    }

    /// True for an id `generate_for` gave to `maker`. In a shared folder it keeps anyone from
    /// listing content of their own under the id of someone else's file.
    #[must_use]
    pub fn is_made_by(&self, maker: &str) -> bool {
        self.0
            .split_at_checked(DRAWN_DIGITS)
            .is_some_and(|(drawn, mark)| maker_mark(maker, drawn) == mark)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for NodeId {
    type Error = IndexError;

    /// Ids name files on disk, so only lowercase hex of the exact length is accepted.
    fn try_from(value: String) -> Result<Self, IndexError> {
        let valid: bool = value.len() == NODE_ID_LENGTH
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if valid {
            Ok(Self(value))
        } else {
            Err(IndexError::InvalidId)
        }
    }
}

impl From<NodeId> for String {
    fn from(id: NodeId) -> Self {
        id.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Node {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub name: String,
    pub modified: u64,
    #[serde(flatten)]
    pub kind: NodeKind,
    /// Set on an item moved to the Trash; whatever is inside it follows it there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed: Option<Trashed>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trashed {
    /// Seconds since the Unix epoch.
    pub at: u64,
    /// The folder Put Back returns the item to; `None` is the vault root.
    pub from_parent: Option<NodeId>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum NodeKind {
    Folder,
    File {
        size: u64,
        mime: String,
        /// When a photo was taken, "YYYY-MM-DDTHH:MM:SS" in the camera's local time.
        #[serde(default)]
        taken: Option<String>,
        /// BLAKE3 of the plain content, as hex; files imported before it existed have none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash: Option<String>,
        /// The Mark of the Web the original had (`Zone.Identifier`), written back on export.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zone: Option<Zone>,
    },
}

/// The documents Fortress keeps for itself among the files, told apart by their type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordKind {
    Login,
    Marks,
    /// A shared folder and the secret that opens it.
    Share,
}

impl RecordKind {
    #[must_use]
    pub fn mime(self) -> &'static str {
        match self {
            Self::Login => "application/vnd.fortress.login",
            Self::Marks => "application/vnd.fortress.marks",
            Self::Share => "application/vnd.fortress.share",
        }
    }
}

/// Every type starting like this is Fortress's own, a kind only a newer version knows included.
const RECORD_MIME: &str = "application/vnd.fortress.";

impl NodeKind {
    /// Marks a file as one that came from someone else.
    pub(crate) fn came_from_elsewhere(&mut self) {
        if let Self::File { zone, .. } = self {
            *zone = Some(
                zone.take()
                    .map_or_else(Zone::internet, Zone::from_elsewhere),
            );
        }
    }

    pub(crate) fn is_record(&self) -> bool {
        matches!(self, Self::File { mime, .. } if mime.starts_with(RECORD_MIME))
    }
}

impl Node {
    /// True for a document of Fortress itself, which never shows as an item.
    #[must_use]
    pub fn is_record(&self) -> bool {
        self.kind.is_record()
    }

    /// Bytes of a file; 0 for a folder.
    pub(crate) fn size(&self) -> u64 {
        match self.kind {
            NodeKind::File { size, .. } => size,
            NodeKind::Folder => 0,
        }
    }

    #[must_use]
    pub fn record_kind(&self) -> Option<RecordKind> {
        let NodeKind::File { mime, .. } = &self.kind else {
            return None;
        };
        [RecordKind::Login, RecordKind::Marks, RecordKind::Share]
            .into_iter()
            .find(|kind| kind.mime() == mime)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum IndexError {
    InvalidId,
    DuplicateId,
    InvalidName(String),
    NotFound,
    NotAFolder,
    NameTaken(String),
    IntoItself,
    TooNested,
    NewerFormat,
}

impl fmt::Display for IndexError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId => formatter.write_str("That item id is not valid."),
            Self::DuplicateId => formatter.write_str("That item id is already in use."),
            Self::InvalidName(name) => {
                write!(formatter, "\u{201c}{name}\u{201d} is not a valid name.")
            }
            Self::NotFound => formatter.write_str("That item no longer exists."),
            Self::NotAFolder => formatter.write_str("The destination is not a folder."),
            Self::NameTaken(name) => write!(
                formatter,
                "An item named \u{201c}{name}\u{201d} already exists there."
            ),
            Self::IntoItself => formatter.write_str("A folder cannot be moved into itself."),
            Self::TooNested => {
                formatter.write_str("These folders hold too much at once: choose fewer of them.")
            }
            Self::NewerFormat => {
                formatter.write_str("This vault was saved by a newer Fortress: update the app.")
            }
        }
    }
}

impl std::error::Error for IndexError {}

/// One item to copy out of the vault; a folder is always listed before what it holds.
pub struct ExportItem {
    pub node: Node,
    /// Position of the folder item it goes into; `None` is the destination itself.
    pub parent: Option<usize>,
    /// Its path inside the vault, as failures name it.
    pub path: String,
}

pub fn validate_name(name: &str) -> Result<(), IndexError> {
    let invalid: bool = name.is_empty()
        || name.len() > MAX_NAME_BYTES
        || name == "."
        || name == ".."
        || name.trim() != name
        || name
            .chars()
            .any(|character| character == '/' || character == '\\' || character.is_control());
    if invalid {
        Err(IndexError::InvalidName(name.to_owned()))
    } else {
        Ok(())
    }
}

/// Names compare case-insensitively, so lookups key on the lowercased name.
pub(crate) fn name_key(name: &str) -> String {
    name.to_lowercase()
}

/// Splits "photo.jpg" into ("photo", ".jpg"); a leading dot is part of the stem.
#[must_use]
pub fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(position) if position > 0 => name.split_at(position),
        _ => (name, ""),
    }
}

/// "photo (2).jpg" for "photo.jpg", the stem cut at a character boundary so the name stays
/// within `MAX_NAME_BYTES`; an extension too long to keep is cut along with the stem.
pub(crate) fn numbered_name(name: &str, counter: u64) -> String {
    let suffix: String = format!(" ({counter})");
    let (mut stem, mut extension): (&str, &str) = split_extension(name);
    if suffix.len() + extension.len() >= MAX_NAME_BYTES {
        (stem, extension) = (name, "");
    }
    let mut end: usize = stem
        .len()
        .min(MAX_NAME_BYTES - suffix.len() - extension.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}{extension}", &stem[..end])
}

/// Most bytes the paths of the items listed below one may take together: over a million items.
const MOST_PATH_BYTES: usize = 256 * 1024 * 1024;

/// "report.pdf" for a new version "draft 7.pdf" of "report.docx".
fn named_as(kept: &str, new: &str) -> String {
    let ((stem, old), (_, extension)): ((&str, &str), (&str, &str)) =
        (split_extension(kept), split_extension(new));
    if old.eq_ignore_ascii_case(extension) {
        kept.to_owned()
    } else {
        format!("{stem}{extension}")
    }
}

/// Child ids per parent, grouped by name key; derived from the nodes so name lookups avoid full scans.
/// A set per name keeps loaded data that already holds case-only duplicates exact.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Children(BTreeMap<Option<NodeId>, BTreeMap<String, BTreeSet<NodeId>>>);

impl Children {
    /// A trashed item has left its folder, so its name takes no place there.
    fn link(&mut self, node: &Node) {
        if node.trashed.is_some() {
            return;
        }
        self.0
            .entry(node.parent.clone())
            .or_default()
            .entry(name_key(&node.name))
            .or_default()
            .insert(node.id.clone());
    }

    fn unlink(&mut self, node: &Node) {
        if node.trashed.is_some() {
            return;
        }
        let Some(names): Option<&mut BTreeMap<String, BTreeSet<NodeId>>> =
            self.0.get_mut(&node.parent)
        else {
            return;
        };
        let key: String = name_key(&node.name);
        if let Some(ids) = names.get_mut(&key) {
            ids.remove(&node.id);
            if ids.is_empty() {
                names.remove(&key);
            }
        }
        if names.is_empty() {
            self.0.remove(&node.parent);
        }
    }

    fn of(&self, parent: Option<&NodeId>) -> impl Iterator<Item = &NodeId> {
        self.0
            .get(&parent.cloned())
            .into_iter()
            .flat_map(BTreeMap::values)
            .flatten()
    }

    fn named(&self, parent: Option<&NodeId>, name: &str) -> impl Iterator<Item = &NodeId> {
        self.0
            .get(&parent.cloned())
            .and_then(|names| names.get(&name_key(name)))
            .into_iter()
            .flatten()
    }
}

#[derive(Clone, Debug, Default, Eq, Serialize, Deserialize)]
#[serde(from = "StoredIndex", into = "StoredIndex")]
pub struct Index {
    nodes: BTreeMap<NodeId, Node>,
    children: Children,
    /// Files deleted for good whose blob may still be on disk: the unlock repair wipes them.
    purged: BTreeSet<NodeId>,
    /// Raised by every save of `index.bin`, so a copy put back from earlier shows as older.
    generation: u64,
}

/// What `index.bin` holds; vaults saved before tombstones existed hold a bare list of nodes.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum StoredIndex {
    Full {
        #[serde(default = "unversioned")]
        version: u32,
        nodes: Vec<Node>,
        #[serde(default)]
        purged: BTreeSet<NodeId>,
        /// Absent before generations existed, and in an index an older Fortress saved: 0.
        #[serde(default)]
        generation: u64,
    },
    Nodes(Vec<Node>),
}

impl From<StoredIndex> for Index {
    fn from(stored: StoredIndex) -> Self {
        match stored {
            StoredIndex::Full {
                nodes,
                purged,
                generation,
                ..
            } => Self {
                purged,
                generation,
                ..Self::from(nodes)
            },
            StoredIndex::Nodes(nodes) => Self::from(nodes),
        }
    }
}

impl From<Index> for StoredIndex {
    fn from(index: Index) -> Self {
        Self::Full {
            version: INDEX_VERSION,
            nodes: index.nodes.into_values().collect(),
            purged: index.purged,
            generation: index.generation,
        }
    }
}

fn unversioned() -> u32 {
    UNVERSIONED
}

#[derive(Deserialize)]
struct VersionProbe {
    #[serde(default = "unversioned")]
    version: u32,
}

/// Refuses an index saved by a newer build, which this one would silently cut down on its next
/// save. Read before the index itself, so a newer shape that no longer parses still gets this
/// error rather than being taken for damage.
pub fn check_version(plain: &[u8]) -> Result<(), IndexError> {
    let version: u32 =
        serde_json::from_slice::<VersionProbe>(plain).map_or(UNVERSIONED, |probe| probe.version);
    if version > INDEX_VERSION {
        Err(IndexError::NewerFormat)
    } else {
        Ok(())
    }
}

/// Two indexes are equal when they hold the same nodes and tombstones; the lookup is derived,
/// and the generation only says how often it was saved.
impl PartialEq for Index {
    fn eq(&self, other: &Self) -> bool {
        self.nodes == other.nodes && self.purged == other.purged
    }
}

/// Fortress never saves folders inside each other, but a crafted or damaged index may hold them:
/// each loop is cut by moving the item where the walk up came back to the root, so no walk up
/// the folders runs forever.
fn cut_loops(nodes: &mut BTreeMap<NodeId, Node>) {
    let ids: Vec<NodeId> = nodes.keys().cloned().collect();
    let mut rooted: BTreeSet<NodeId> = BTreeSet::new();
    for start in ids {
        let mut walked: BTreeSet<NodeId> = BTreeSet::new();
        let mut current: Option<NodeId> = Some(start);
        while let Some(id) = current.filter(|id| !rooted.contains(id)) {
            if walked.contains(&id) {
                if let Some(node) = nodes.get_mut(&id) {
                    node.parent = None;
                }
                break;
            }
            current = nodes.get(&id).and_then(|node| node.parent.clone());
            walked.insert(id);
        }
        rooted.extend(walked);
    }
}

impl From<Vec<Node>> for Index {
    fn from(nodes: Vec<Node>) -> Self {
        let mut nodes: BTreeMap<NodeId, Node> = nodes
            .into_iter()
            .map(|node| (node.id.clone(), node))
            .collect();
        cut_loops(&mut nodes);
        let mut children: Children = Children::default();
        for node in nodes.values() {
            children.link(node);
        }
        Self {
            nodes,
            children,
            purged: BTreeSet::new(),
            generation: 0,
        }
    }
}

impl From<Index> for Vec<Node> {
    fn from(index: Index) -> Self {
        index.nodes.into_values().collect()
    }
}

impl Index {
    /// An index of these nodes and tombstones, as the change log rebuilds it.
    pub(crate) fn from_parts(nodes: Vec<Node>, purged: BTreeSet<NodeId>) -> Self {
        Self {
            purged,
            ..Self::from(nodes)
        }
    }
}

impl Index {
    /// How many times `index.bin` was saved, as far as this index knows.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The index, saved as generation `generation`.
    pub(crate) fn set_generation(&mut self, generation: u64) {
        self.generation = generation;
    }
}

impl Index {
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    /// Content hashes of the files outside the Trash.
    #[must_use]
    pub fn content_hashes(&self) -> HashSet<String> {
        self.nodes
            .values()
            .filter_map(|node| match &node.kind {
                NodeKind::File {
                    hash: Some(hash), ..
                } if !node.is_record() && !self.in_trash(&node.id) => Some(hash.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn get(&self, id: &NodeId) -> Result<&Node, IndexError> {
        self.nodes.get(id).ok_or(IndexError::NotFound)
    }

    /// An item of the user: a record is not found.
    pub fn item(&self, id: &NodeId) -> Result<&Node, IndexError> {
        self.get(id).and_then(|node| {
            if node.is_record() {
                Err(IndexError::NotFound)
            } else {
                Ok(node)
            }
        })
    }

    /// Refuses `ids` when one of them is not an item of the user.
    pub fn require_items(&self, ids: &[NodeId]) -> Result<(), IndexError> {
        ids.iter().try_for_each(|id| self.item(id).map(drop))
    }

    fn child_named(
        &self,
        parent: Option<&NodeId>,
        name: &str,
        except: Option<&NodeId>,
    ) -> Option<&Node> {
        self.children
            .named(parent, name)
            .find(|id| Some(*id) != except)
            .and_then(|id| self.nodes.get(id))
    }

    /// True when the item or a folder holding it is in the Trash.
    fn in_trash(&self, id: &NodeId) -> bool {
        let mut current: Option<&Node> = self.nodes.get(id);
        while let Some(node) = current {
            if node.trashed.is_some() {
                return true;
            }
            current = node
                .parent
                .as_ref()
                .and_then(|parent| self.nodes.get(parent));
        }
        false
    }

    /// An item outside the Trash: trashed items can only be put back or deleted.
    fn live(&self, id: &NodeId) -> Result<&Node, IndexError> {
        if self.in_trash(id) {
            return Err(IndexError::NotFound);
        }
        self.get(id)
    }

    fn require_folder(&self, id: Option<&NodeId>) -> Result<(), IndexError> {
        match id.map(|id| self.live(id)).transpose()? {
            Some(Node {
                kind: NodeKind::File { .. },
                ..
            }) => Err(IndexError::NotAFolder),
            _ => Ok(()),
        }
    }

    fn unique_name(&self, parent: Option<&NodeId>, name: &str) -> String {
        if self.child_named(parent, name, None).is_none() {
            return name.to_owned();
        }
        let mut counter: u64 = 2_u64;
        loop {
            let candidate: String = numbered_name(name, counter);
            if self.child_named(parent, &candidate, None).is_none() {
                return candidate;
            }
            counter += 1;
        }
    }

    fn insert(
        &mut self,
        id: NodeId,
        parent: Option<&NodeId>,
        name: &str,
        kind: NodeKind,
        now: u64,
    ) -> Result<Node, IndexError> {
        if self.nodes.contains_key(&id) {
            return Err(IndexError::DuplicateId);
        }
        validate_name(name)?;
        self.require_folder(parent)?;
        let node: Node = Node {
            id: id.clone(),
            parent: parent.cloned(),
            name: self.unique_name(parent, name),
            modified: now,
            kind,
            trashed: None,
        };
        self.children.link(&node);
        self.nodes.insert(id, node.clone());
        Ok(node)
    }

    pub fn create_folder(
        &mut self,
        id: NodeId,
        parent: Option<&NodeId>,
        name: &str,
        now: u64,
    ) -> Result<Node, IndexError> {
        self.insert(id, parent, name, NodeKind::Folder, now)
    }

    pub fn add_file(
        &mut self,
        id: NodeId,
        parent: Option<&NodeId>,
        name: &str,
        file: NodeKind,
        now: u64,
    ) -> Result<Node, IndexError> {
        self.insert(id, parent, name, file, now)
    }

    /// Lists `id` as the new version of the file `old`, which goes to the Trash at `now`. It keeps
    /// that one's folder and name, but the extension, which is that of `name`.
    pub fn replace_file(
        &mut self,
        old: &NodeId,
        id: NodeId,
        name: &str,
        file: NodeKind,
        modified: u64,
        now: u64,
    ) -> Result<Node, IndexError> {
        let (parent, name): (Option<NodeId>, String) = match self.item(old)? {
            Node {
                kind: NodeKind::File { .. },
                parent,
                name: kept,
                ..
            } => (parent.clone(), named_as(kept, name)),
            _ => return Err(IndexError::NotFound),
        };
        validate_name(&name)?;
        self.trash(std::slice::from_ref(old), now)?;
        self.insert(id, parent.as_ref(), &name, file, modified)
    }

    /// Walks `segments` below `parent`, creating missing folders with `fresh_ids`.
    pub fn ensure_folder_path(
        &mut self,
        parent: Option<&NodeId>,
        segments: &[String],
        fresh_ids: Vec<NodeId>,
        now: u64,
    ) -> Result<Option<NodeId>, IndexError> {
        self.require_folder(parent)?;
        let mut current: Option<NodeId> = parent.cloned();
        for (segment, fresh_id) in segments.iter().zip(fresh_ids) {
            validate_name(segment)?;
            let existing: Option<(NodeId, NodeKind)> = self
                .child_named(current.as_ref(), segment, None)
                .map(|node| (node.id.clone(), node.kind.clone()));
            current = Some(match existing {
                Some((id, NodeKind::Folder)) => id,
                Some((_, NodeKind::File { .. })) => {
                    return Err(IndexError::NameTaken(segment.clone()));
                }
                None => {
                    self.create_folder(fresh_id, current.as_ref(), segment, now)?
                        .id
                }
            });
        }
        Ok(current)
    }

    /// Keeps `modified`, as Explorer does: it is the date of the content, which export restores.
    pub fn rename(&mut self, id: &NodeId, name: &str) -> Result<Node, IndexError> {
        validate_name(name)?;
        let parent: Option<NodeId> = self.live(id)?.parent.clone();
        if self.child_named(parent.as_ref(), name, Some(id)).is_some() {
            return Err(IndexError::NameTaken(name.to_owned()));
        }
        let node: &mut Node = self.nodes.get_mut(id).ok_or(IndexError::NotFound)?;
        self.children.unlink(node);
        name.clone_into(&mut node.name);
        self.children.link(node);
        Ok(node.clone())
    }

    fn is_inside(&self, candidate: &NodeId, ancestor: &NodeId) -> bool {
        let mut current: Option<NodeId> = Some(candidate.clone());
        while let Some(id) = current {
            if id == *ancestor {
                return true;
            }
            current = self.nodes.get(&id).and_then(|node| node.parent.clone());
        }
        false
    }

    /// Keeps `modified`, like `rename`.
    pub fn move_node(&mut self, id: &NodeId, parent: Option<&NodeId>) -> Result<(), IndexError> {
        self.require_folder(parent)?;
        let node: &Node = self.live(id)?;
        if parent.is_some_and(|destination| self.is_inside(destination, id)) {
            return Err(IndexError::IntoItself);
        }
        if node.parent.as_ref() == parent {
            return Ok(());
        }
        if self.child_named(parent, &node.name, Some(id)).is_some() {
            return Err(IndexError::NameTaken(node.name.clone()));
        }
        let node: &mut Node = self.nodes.get_mut(id).ok_or(IndexError::NotFound)?;
        self.children.unlink(node);
        node.parent = parent.cloned();
        self.children.link(node);
        Ok(())
    }

    fn has_ancestor_in(&self, id: &NodeId, ids: &BTreeSet<&NodeId>) -> bool {
        let mut current: Option<&NodeId> = self.nodes.get(id).and_then(|node| node.parent.as_ref());
        while let Some(parent) = current {
            if ids.contains(parent) {
                return true;
            }
            current = self.nodes.get(parent).and_then(|node| node.parent.as_ref());
        }
        false
    }

    /// Moves items to the Trash; an item inside another one given follows that one.
    pub fn trash(&mut self, ids: &[NodeId], now: u64) -> Result<(), IndexError> {
        for id in ids {
            self.live(id)?;
        }
        let given: BTreeSet<&NodeId> = ids.iter().collect();
        let tops: BTreeSet<NodeId> = ids
            .iter()
            .filter(|id| !self.has_ancestor_in(id, &given))
            .cloned()
            .collect();
        for id in &tops {
            let node: &mut Node = self.nodes.get_mut(id).ok_or(IndexError::NotFound)?;
            self.children.unlink(node);
            let from_parent: Option<NodeId> = node.parent.take();
            node.trashed = Some(Trashed {
                at: now,
                from_parent,
            });
        }
        Ok(())
    }

    /// The trash record of an item moved to the Trash itself, not just inside a trashed folder.
    fn trashed_top(&self, id: &NodeId) -> Result<&Trashed, IndexError> {
        self.get(id)?.trashed.as_ref().ok_or(IndexError::NotFound)
    }

    /// Puts trashed items back in their folder, or at the root when that folder is gone or
    /// trashed; a taken name gets a number. The latest trashed go first, so a folder put back
    /// with an item that was inside it takes that item back in.
    pub fn restore(&mut self, ids: &[NodeId]) -> Result<(), IndexError> {
        let mut order: Vec<(u64, &NodeId)> = ids
            .iter()
            .map(|id| Ok((self.trashed_top(id)?.at, id)))
            .collect::<Result<Vec<_>, IndexError>>()?;
        order.sort_by(|left, right| right.cmp(left));
        order.dedup();
        for (_, id) in order {
            self.restore_one(id)?;
        }
        Ok(())
    }

    fn restore_one(&mut self, id: &NodeId) -> Result<(), IndexError> {
        let parent: Option<NodeId> = self
            .trashed_top(id)?
            .from_parent
            .clone()
            .filter(|parent| self.require_folder(Some(parent)).is_ok());
        let name: String = self.unique_name(parent.as_ref(), &self.get(id)?.name);
        let node: &mut Node = self.nodes.get_mut(id).ok_or(IndexError::NotFound)?;
        node.trashed = None;
        node.parent = parent;
        node.name = name;
        self.children.link(node);
        Ok(())
    }

    /// Deletes trashed items and everything inside them; returns the removed file ids.
    /// The ids are kept as tombstones until `forget_purged` drops them.
    pub fn purge(&mut self, ids: &[NodeId]) -> Result<Vec<NodeId>, IndexError> {
        for id in ids {
            self.trashed_top(id)?;
        }
        let removed: Vec<NodeId> = self.remove(ids)?;
        self.purged.extend(removed.iter().cloned());
        Ok(removed)
    }

    /// Deletes records for good, wherever another device moved them to.
    pub(crate) fn purge_records(&mut self, ids: &[NodeId]) -> Result<Vec<NodeId>, IndexError> {
        let removed: Vec<NodeId> = self.remove(ids)?;
        self.purged.extend(removed.iter().cloned());
        Ok(removed)
    }

    /// Removes files whose blob was never saved under its final name, with no tombstone: their
    /// staged blob is wiped like any unlisted one.
    pub fn unlist(&mut self, ids: &[NodeId]) -> Result<(), IndexError> {
        self.remove(ids).map(drop)
    }

    /// Ids of the items deleted for good whose tombstone is kept.
    pub(crate) fn purged(&self) -> impl Iterator<Item = &NodeId> {
        self.purged.iter()
    }

    #[must_use]
    pub fn is_purged(&self, id: &NodeId) -> bool {
        self.purged.contains(id)
    }

    /// Drops the tombstones `keep` says are no longer needed, such as those whose blob is gone.
    pub fn forget_purged(&mut self, keep: impl Fn(&NodeId) -> bool) {
        self.purged.retain(|id| keep(id));
    }

    /// The items outside the Trash with everything inside them, for an export; an item inside
    /// another one given is listed once.
    pub fn export_plan(&self, ids: &[NodeId]) -> Result<Vec<ExportItem>, IndexError> {
        for id in ids {
            self.live(id)?;
        }
        let given: BTreeSet<&NodeId> = ids.iter().collect();
        let mut items: Vec<ExportItem> = Vec::new();
        for id in &given {
            if !self.has_ancestor_in(id, &given) {
                self.push_tree(&mut items, id)?;
            }
        }
        Ok(items)
    }

    /// Lists `top` and everything inside it; trashed items are not linked, so they stay out.
    fn push_tree(&self, items: &mut Vec<ExportItem>, top: &NodeId) -> Result<(), IndexError> {
        let mut pending: Vec<(NodeId, Option<usize>, String)> =
            vec![(top.clone(), None, self.get(top)?.name.clone())];
        let mut path_bytes: usize = 0;
        while let Some((id, parent, path)) = pending.pop() {
            path_bytes += path.len();
            if path_bytes > MOST_PATH_BYTES {
                return Err(IndexError::TooNested);
            }
            let position: usize = items.len();
            for child in self
                .children
                .of(Some(&id))
                .filter_map(|id| self.nodes.get(id))
                .filter(|child| !child.is_record())
            {
                pending.push((
                    child.id.clone(),
                    Some(position),
                    format!("{path}/{}", child.name),
                ));
            }
            items.push(ExportItem {
                node: self.get(&id)?.clone(),
                parent,
                path,
            });
        }
        Ok(())
    }

    fn move_to_root(&mut self, id: &NodeId) {
        if let Some(node) = self.nodes.get_mut(id) {
            self.children.unlink(node);
            node.parent = None;
            self.children.link(node);
        }
    }

    /// Removes the items and everything inside them; returns the removed file ids. A record that
    /// ended up in one of the folders goes to the root: the user never saw it there.
    fn remove(&mut self, ids: &[NodeId]) -> Result<Vec<NodeId>, IndexError> {
        for id in ids {
            self.get(id)?;
        }
        let mut doomed: BTreeSet<NodeId> = ids.iter().cloned().collect();
        let mut records: Vec<NodeId> = Vec::new();
        let mut frontier: Vec<NodeId> = ids.to_vec();
        while let Some(current) = frontier.pop() {
            for child in self.children.of(Some(&current)) {
                if self.nodes.get(child).is_some_and(Node::is_record) {
                    records.push(child.clone());
                } else if doomed.insert(child.clone()) {
                    frontier.push(child.clone());
                }
            }
        }
        for id in records.iter().filter(|id| !doomed.contains(id)) {
            self.move_to_root(id);
        }
        let removed: Vec<Node> = doomed
            .iter()
            .filter_map(|id| self.nodes.remove(id))
            .collect();
        for node in &removed {
            self.children.unlink(node);
        }
        Ok(removed
            .into_iter()
            .filter(|node| matches!(node.kind, NodeKind::File { .. }))
            .map(|node| node.id)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn id() -> Result<NodeId, Box<dyn std::error::Error>> {
        Ok(NodeId::generate()?)
    }

    fn file(size: u64) -> NodeKind {
        NodeKind::File {
            size,
            mime: "image/jpeg".to_owned(),
            taken: None,
            hash: None,
            zone: None,
        }
    }

    macro_rules! invalid_name_tests {
        ($($test:ident: $name:expr,)*) => {$(
            #[test]
            fn $test() {
                assert_eq!(validate_name($name), Err(IndexError::InvalidName($name.to_owned())));
            }
        )*};
    }

    invalid_name_tests! {
        validate_name_rejects_empty: "",
        validate_name_rejects_dot: ".",
        validate_name_rejects_dot_dot: "..",
        validate_name_rejects_slash: "a/b",
        validate_name_rejects_backslash: "a\\b",
        validate_name_rejects_control_character: "a\u{7}b",
        validate_name_rejects_surrounding_space: " name",
        validate_name_rejects_256_bytes: &"x".repeat(256),
    }

    #[test]
    fn validate_name_accepts_255_bytes() {
        assert_eq!(validate_name(&"x".repeat(255)), Ok(()));
    }

    #[test]
    fn node_id_rejects_path_traversal() {
        assert_eq!(
            NodeId::try_from("../../etc/passwd".to_owned()),
            Err(IndexError::InvalidId)
        );
    }

    #[test]
    fn create_folder_with_a_taken_name_appends_a_number() -> TestResult {
        let mut index: Index = Index::default();
        index.create_folder(id()?, None, "untitled folder", 1)?;
        let second: Node = index.create_folder(id()?, None, "Untitled Folder", 1)?;
        assert_eq!(second.name, "Untitled Folder (2)");
        Ok(())
    }

    #[test]
    fn add_file_with_a_taken_name_keeps_the_extension() -> TestResult {
        let mut index: Index = Index::default();
        index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        let second: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        assert_eq!(second.name, "photo (2).jpg");
        Ok(())
    }

    #[test]
    fn numbered_name_keeps_short_names_whole() {
        assert_eq!(numbered_name("photo.jpg", 12), "photo (12).jpg");
    }

    #[test]
    fn numbered_name_shortens_a_255_byte_name_to_255_bytes_keeping_the_extension() {
        let name: String = format!("{}.jpg", "x".repeat(251));
        let numbered: String = numbered_name(&name, 2);
        assert_eq!(
            (numbered.len(), numbered.ends_with("x (2).jpg")),
            (255, true)
        );
    }

    #[test]
    fn numbered_name_cuts_at_a_character_boundary() {
        let name: String = format!("{}.jpg", "é".repeat(125));
        let numbered: String = numbered_name(&name, 2);
        assert_eq!(
            (numbered.len(), numbered.ends_with("é (2).jpg")),
            (254, true)
        );
    }

    #[test]
    fn numbered_name_with_a_huge_extension_cuts_the_whole_name() {
        let name: String = format!("a.{}", "x".repeat(253));
        let numbered: String = numbered_name(&name, 2);
        assert_eq!((numbered.len(), numbered.starts_with("a.x")), (255, true));
        assert_eq!(validate_name(&numbered), Ok(()));
    }

    #[test]
    fn add_file_with_a_taken_255_byte_name_stores_a_valid_name() -> TestResult {
        let mut index: Index = Index::default();
        let name: String = format!("{}.jpg", "x".repeat(251));
        index.add_file(id()?, None, &name, file(1), 1)?;
        let second: Node = index.add_file(id()?, None, &name, file(1), 1)?;
        assert_eq!(validate_name(&second.name), Ok(()));
        Ok(())
    }

    #[test]
    fn add_file_with_a_taken_numbered_name_takes_the_next_number() -> TestResult {
        let mut index: Index = Index::default();
        index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        let third: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        assert_eq!(third.name, "photo (3).jpg");
        Ok(())
    }

    #[test]
    fn add_file_with_an_id_already_in_use_fails() -> TestResult {
        let mut index: Index = Index::default();
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        assert_eq!(
            index.add_file(photo.id, None, "other.jpg", file(1), 1),
            Err(IndexError::DuplicateId)
        );
        Ok(())
    }

    #[test]
    fn add_file_inside_a_file_fails() -> TestResult {
        let mut index: Index = Index::default();
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        assert_eq!(
            index.add_file(id()?, Some(&photo.id), "x.jpg", file(1), 1),
            Err(IndexError::NotAFolder)
        );
        Ok(())
    }

    #[test]
    fn ensure_folder_path_reuses_existing_folders() -> TestResult {
        let mut index: Index = Index::default();
        let japan: Node = index.create_folder(id()?, None, "Japan", 1)?;
        let path: Vec<String> = vec!["Japan".to_owned(), "Kyoto".to_owned()];
        let kyoto: Option<NodeId> = index.ensure_folder_path(None, &path, vec![id()?, id()?], 1)?;
        assert_eq!(
            index.get(&kyoto.ok_or("no folder")?)?.parent,
            Some(japan.id)
        );
        assert_eq!(index.nodes().count(), 2);
        Ok(())
    }

    #[test]
    fn ensure_folder_path_through_a_file_fails() -> TestResult {
        let mut index: Index = Index::default();
        index.add_file(id()?, None, "Japan", file(1), 1)?;
        let result: Result<Option<NodeId>, IndexError> =
            index.ensure_folder_path(None, &["Japan".to_owned()], vec![id()?], 1);
        assert_eq!(result, Err(IndexError::NameTaken("Japan".to_owned())));
        Ok(())
    }

    #[test]
    fn rename_to_a_sibling_name_fails() -> TestResult {
        let mut index: Index = Index::default();
        index.add_file(id()?, None, "a.jpg", file(1), 1)?;
        let b: Node = index.add_file(id()?, None, "b.jpg", file(1), 1)?;
        assert_eq!(
            index.rename(&b.id, "A.jpg"),
            Err(IndexError::NameTaken("A.jpg".to_owned()))
        );
        Ok(())
    }

    #[test]
    fn rename_changing_only_case_succeeds() -> TestResult {
        let mut index: Index = Index::default();
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        assert_eq!(index.rename(&photo.id, "Photo.jpg")?.name, "Photo.jpg");
        Ok(())
    }

    #[test]
    fn move_folder_into_its_descendant_fails() -> TestResult {
        let mut index: Index = Index::default();
        let outer: Node = index.create_folder(id()?, None, "outer", 1)?;
        let inner: Node = index.create_folder(id()?, Some(&outer.id), "inner", 1)?;
        assert_eq!(
            index.move_node(&outer.id, Some(&inner.id)),
            Err(IndexError::IntoItself)
        );
        Ok(())
    }

    #[test]
    fn move_file_into_folder_changes_its_parent() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        index.move_node(&photo.id, Some(&folder.id))?;
        assert_eq!(index.get(&photo.id)?.parent, Some(folder.id));
        Ok(())
    }

    #[test]
    fn rename_and_move_keep_the_modified_date() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 7)?;
        index.rename(&photo.id, "renamed.jpg")?;
        index.move_node(&photo.id, Some(&folder.id))?;
        assert_eq!(index.get(&photo.id)?.modified, 7);
        Ok(())
    }

    #[test]
    fn move_onto_a_taken_name_fails() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 1)?;
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        assert_eq!(
            index.move_node(&photo.id, Some(&folder.id)),
            Err(IndexError::NameTaken("photo.jpg".to_owned()))
        );
        Ok(())
    }

    #[test]
    fn remove_folder_removes_its_contents_and_returns_file_ids() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let nested: Node = index.create_folder(id()?, Some(&folder.id), "nested", 1)?;
        let photo: Node = index.add_file(id()?, Some(&nested.id), "photo.jpg", file(1), 1)?;
        let kept: Node = index.add_file(id()?, None, "kept.jpg", file(1), 1)?;
        assert_eq!(
            index.remove(std::slice::from_ref(&folder.id))?,
            vec![photo.id]
        );
        assert_eq!(
            index
                .nodes()
                .map(|node| node.id.clone())
                .collect::<Vec<_>>(),
            vec![kept.id]
        );
        Ok(())
    }

    #[test]
    fn remove_unknown_id_fails_without_removing_anything() -> TestResult {
        let mut index: Index = Index::default();
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        assert_eq!(index.remove(&[photo.id, id()?]), Err(IndexError::NotFound));
        assert_eq!(index.nodes().count(), 1);
        Ok(())
    }

    type Fixture = Result<Index, Box<dyn std::error::Error>>;

    /// The same nodes run through the `Vec<Node>` conversion, which rebuilds the lookup from scratch.
    fn rebuilt(index: &Index) -> Index {
        Index::from(Vec::<Node>::from(index.clone()))
    }

    fn after_insert() -> Fixture {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 1)?;
        index.add_file(id()?, Some(&folder.id), "Photo.jpg", file(1), 1)?;
        Ok(index)
    }

    fn after_rename() -> Fixture {
        let mut index: Index = after_insert()?;
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        index.rename(&photo.id, "renamed.jpg")?;
        Ok(index)
    }

    fn after_move() -> Fixture {
        let mut index: Index = after_insert()?;
        let target: Node = index.create_folder(id()?, None, "target", 1)?;
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        index.move_node(&photo.id, Some(&target.id))?;
        Ok(index)
    }

    fn after_remove() -> Fixture {
        let mut index: Index = after_insert()?;
        let kept: Node = index.create_folder(id()?, None, "kept", 1)?;
        index.add_file(id()?, Some(&kept.id), "photo.jpg", file(1), 1)?;
        let doomed: NodeId = index
            .child_named(None, "folder", None)
            .ok_or("no folder")?
            .id
            .clone();
        index.remove(std::slice::from_ref(&doomed))?;
        Ok(index)
    }

    fn after_trash_and_restore() -> Fixture {
        let mut index: Index = after_insert()?;
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        let folder: NodeId = index
            .child_named(None, "folder", None)
            .ok_or("no folder")?
            .id
            .clone();
        index.trash(&[photo.id.clone(), folder], 2)?;
        index.add_file(id()?, None, "photo.jpg", file(1), 3)?;
        index.restore(&[photo.id])?;
        Ok(index)
    }

    fn after_deserialize() -> Fixture {
        let json: String = serde_json::to_string(&after_move()?)?;
        Ok(serde_json::from_str(&json)?)
    }

    macro_rules! lookup_consistency_tests {
        ($($test:ident: $fixture:expr,)*) => {$(
            #[test]
            fn $test() -> TestResult {
                let index: Index = $fixture()?;
                assert_eq!(index.children, rebuilt(&index).children);
                Ok(())
            }
        )*};
    }

    lookup_consistency_tests! {
        lookup_matches_the_nodes_after_insert: after_insert,
        lookup_matches_the_nodes_after_rename: after_rename,
        lookup_matches_the_nodes_after_move: after_move,
        lookup_matches_the_nodes_after_remove: after_remove,
        lookup_matches_the_nodes_after_trash_and_restore: after_trash_and_restore,
        lookup_matches_the_nodes_after_deserialize: after_deserialize,
    }

    #[test]
    fn add_file_is_found_by_name_in_any_case() -> TestResult {
        let mut index: Index = Index::default();
        let photo: Node = index.add_file(id()?, None, "Photo.JPG", file(1), 1)?;
        assert_eq!(index.child_named(None, "photo.jpg", None), Some(&photo));
        Ok(())
    }

    #[test]
    fn rename_frees_the_old_name() -> TestResult {
        let mut index: Index = Index::default();
        let photo: Node = index.add_file(id()?, None, "a.jpg", file(1), 1)?;
        index.rename(&photo.id, "b.jpg")?;
        assert_eq!(
            index.add_file(id()?, None, "a.jpg", file(1), 3)?.name,
            "a.jpg"
        );
        assert_eq!(
            index.add_file(id()?, None, "b.jpg", file(1), 3)?.name,
            "b (2).jpg"
        );
        Ok(())
    }

    #[test]
    fn move_frees_the_old_parent_and_takes_the_new_one() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        index.move_node(&photo.id, Some(&folder.id))?;
        let at_root: Node = index.add_file(id()?, None, "photo.jpg", file(1), 3)?;
        let in_folder: Node = index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 3)?;
        assert_eq!(
            (at_root.name.as_str(), in_folder.name.as_str()),
            ("photo.jpg", "photo (2).jpg")
        );
        Ok(())
    }

    #[test]
    fn remove_clears_the_children_of_removed_folders() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let nested: Node = index.create_folder(id()?, Some(&folder.id), "nested", 1)?;
        index.add_file(id()?, Some(&nested.id), "photo.jpg", file(1), 1)?;
        index.remove(std::slice::from_ref(&folder.id))?;
        assert_eq!(index.children, Children::default());
        Ok(())
    }

    #[test]
    fn deserialize_rebuilds_the_lookup() -> TestResult {
        let index: Index = after_deserialize()?;
        let target: &Node = index.child_named(None, "TARGET", None).ok_or("no target")?;
        assert!(
            index
                .child_named(Some(&target.id), "photo.jpg", None)
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn equality_ignores_the_lookup() -> TestResult {
        let index: Index = after_move()?;
        let without_lookup: Index = Index {
            children: Children::default(),
            ..index.clone()
        };
        assert_eq!(index, without_lookup);
        Ok(())
    }

    #[test]
    fn trash_takes_the_item_out_of_its_folder_and_frees_its_name() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 1)?;
        index.trash(std::slice::from_ref(&photo.id), 5)?;
        let trashed: &Node = index.get(&photo.id)?;
        assert_eq!(trashed.parent, None);
        assert_eq!(
            trashed.trashed,
            Some(Trashed {
                at: 5,
                from_parent: Some(folder.id.clone())
            })
        );
        let again: Node = index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 6)?;
        assert_eq!(again.name, "photo.jpg");
        Ok(())
    }

    #[test]
    fn trash_of_a_folder_with_an_item_inside_it_trashes_only_the_folder() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 1)?;
        index.trash(&[photo.id.clone(), folder.id.clone()], 2)?;
        let inside: &Node = index.get(&photo.id)?;
        assert_eq!(
            (inside.parent.as_ref(), &inside.trashed),
            (Some(&folder.id), &None)
        );
        assert!(index.in_trash(&photo.id));
        Ok(())
    }

    #[test]
    fn trash_of_an_item_already_in_the_trash_fails() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 1)?;
        index.trash(std::slice::from_ref(&folder.id), 2)?;
        assert_eq!(index.trash(&[photo.id], 3), Err(IndexError::NotFound));
        Ok(())
    }

    #[test]
    fn changes_to_or_into_trashed_items_fail() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        index.trash(std::slice::from_ref(&folder.id), 2)?;
        assert_eq!(
            (
                index.move_node(&photo.id, Some(&folder.id)),
                index.rename(&folder.id, "renamed").map(|_| ()),
                index.move_node(&folder.id, None),
            ),
            (
                Err(IndexError::NotFound),
                Err(IndexError::NotFound),
                Err(IndexError::NotFound)
            )
        );
        Ok(())
    }

    #[test]
    fn restore_puts_the_item_back_in_its_folder() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 1)?;
        index.trash(std::slice::from_ref(&photo.id), 2)?;
        index.restore(std::slice::from_ref(&photo.id))?;
        let back: &Node = index.get(&photo.id)?;
        assert_eq!(
            (back.parent.as_ref(), &back.trashed),
            (Some(&folder.id), &None)
        );
        Ok(())
    }

    #[test]
    fn restore_onto_a_taken_name_appends_a_number() -> TestResult {
        let mut index: Index = Index::default();
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        index.trash(std::slice::from_ref(&photo.id), 2)?;
        index.add_file(id()?, None, "photo.jpg", file(1), 3)?;
        index.restore(std::slice::from_ref(&photo.id))?;
        assert_eq!(index.get(&photo.id)?.name, "photo (2).jpg");
        Ok(())
    }

    #[test]
    fn restore_when_the_folder_was_deleted_puts_the_item_at_the_root() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 1)?;
        index.trash(std::slice::from_ref(&photo.id), 2)?;
        index.trash(std::slice::from_ref(&folder.id), 3)?;
        index.purge(std::slice::from_ref(&folder.id))?;
        index.restore(std::slice::from_ref(&photo.id))?;
        assert_eq!(index.get(&photo.id)?.parent, None);
        Ok(())
    }

    #[test]
    fn restore_when_the_folder_is_in_the_trash_puts_the_item_at_the_root() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 1)?;
        index.trash(std::slice::from_ref(&photo.id), 2)?;
        index.trash(std::slice::from_ref(&folder.id), 3)?;
        index.restore(std::slice::from_ref(&photo.id))?;
        assert_eq!(index.get(&photo.id)?.parent, None);
        Ok(())
    }

    #[test]
    fn restore_of_a_folder_with_an_item_trashed_from_it_puts_the_item_back_inside() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 1)?;
        index.trash(std::slice::from_ref(&photo.id), 2)?;
        index.trash(std::slice::from_ref(&folder.id), 3)?;
        index.restore(&[photo.id.clone(), folder.id.clone()])?;
        assert_eq!(index.get(&photo.id)?.parent, Some(folder.id));
        Ok(())
    }

    #[test]
    fn restore_of_an_item_not_in_the_trash_fails() -> TestResult {
        let mut index: Index = Index::default();
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        assert_eq!(index.restore(&[photo.id]), Err(IndexError::NotFound));
        Ok(())
    }

    #[test]
    fn purge_removes_a_trashed_folder_with_its_contents_and_returns_file_ids() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 1)?;
        index.trash(std::slice::from_ref(&folder.id), 2)?;
        assert_eq!(
            index.purge(std::slice::from_ref(&folder.id))?,
            vec![photo.id]
        );
        assert_eq!(index.nodes().count(), 0);
        Ok(())
    }

    #[test]
    fn purge_of_an_item_not_in_the_trash_fails_and_removes_nothing() -> TestResult {
        let mut index: Index = Index::default();
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        assert_eq!(index.purge(&[photo.id]), Err(IndexError::NotFound));
        assert_eq!(index.nodes().count(), 1);
        Ok(())
    }

    #[test]
    fn index_saved_before_the_trash_existed_loads_with_nothing_trashed() -> TestResult {
        let json: &str = r#"[{"id":"0123456789abcdef0123456789abcdef","parent":null,"name":"a.jpg","modified":1,"kind":"file","size":3,"mime":"image/jpeg"}]"#;
        let index: Index = serde_json::from_str(json)?;
        let trashed: Vec<&Option<Trashed>> = index.nodes().map(|node| &node.trashed).collect();
        assert_eq!(trashed, [&None]);
        Ok(())
    }

    /// A crafted index (a vault folder opened with "Open Existing Vault") puts two folders
    /// inside each other: every walk up the folders, such as "is it in the Trash?", would spin.
    #[test]
    fn index_read_with_folders_inside_each_other_moves_one_to_the_root() -> TestResult {
        let json: &str = r#"[
            {"id":"0123456789abcdef0123456789abcdef","parent":"fedcba9876543210fedcba9876543210","name":"A","modified":1,"kind":"folder"},
            {"id":"fedcba9876543210fedcba9876543210","parent":"0123456789abcdef0123456789abcdef","name":"B","modified":1,"kind":"folder"},
            {"id":"00000000000000000000000000000000","parent":"0123456789abcdef0123456789abcdef","name":"c.txt","modified":1,"kind":"file","size":1,"mime":"text/plain"}
        ]"#;
        let index: Index = serde_json::from_str(json)?;
        let parents: Vec<Option<&str>> = index
            .nodes()
            .map(|node| node.parent.as_ref().map(NodeId::as_str))
            .collect();
        assert_eq!(
            parents,
            [
                Some("0123456789abcdef0123456789abcdef"),
                None,
                Some("0123456789abcdef0123456789abcdef"),
            ]
        );
        Ok(())
    }

    #[test]
    fn purge_keeps_a_tombstone_that_survives_a_save() -> TestResult {
        let mut index: Index = Index::default();
        let photo: Node = index.add_file(id()?, None, "photo.jpg", file(1), 1)?;
        index.trash(std::slice::from_ref(&photo.id), 2)?;
        index.purge(std::slice::from_ref(&photo.id))?;
        let saved: Index = serde_json::from_str(&serde_json::to_string(&index)?)?;
        assert!(saved.is_purged(&photo.id));
        assert_eq!(saved, index);
        Ok(())
    }

    #[test]
    fn forget_purged_drops_only_the_tombstones_not_kept() -> TestResult {
        let mut index: Index = Index::default();
        let kept: Node = index.add_file(id()?, None, "kept.jpg", file(1), 1)?;
        let gone: Node = index.add_file(id()?, None, "gone.jpg", file(1), 1)?;
        let both: [NodeId; 2] = [kept.id.clone(), gone.id.clone()];
        index.trash(&both, 2)?;
        index.purge(&both)?;
        index.forget_purged(|purged| *purged == kept.id);
        assert_eq!(
            (index.is_purged(&kept.id), index.is_purged(&gone.id)),
            (true, false)
        );
        Ok(())
    }

    #[test]
    fn export_plan_of_a_trashed_item_or_one_inside_a_trashed_folder_fails() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        let photo: Node = index.add_file(id()?, Some(&folder.id), "photo.jpg", file(1), 1)?;
        index.trash(std::slice::from_ref(&folder.id), 2)?;
        assert!(matches!(
            index.export_plan(&[folder.id]),
            Err(IndexError::NotFound)
        ));
        assert!(matches!(
            index.export_plan(&[photo.id]),
            Err(IndexError::NotFound)
        ));
        Ok(())
    }

    #[test]
    fn export_plan_of_a_folder_leaves_out_an_item_trashed_from_it() -> TestResult {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "folder", 1)?;
        index.add_file(id()?, Some(&folder.id), "kept.jpg", file(1), 1)?;
        let gone: Node = index.add_file(id()?, Some(&folder.id), "gone.jpg", file(1), 1)?;
        index.trash(&[gone.id], 2)?;
        let paths: Vec<String> = index
            .export_plan(&[folder.id])?
            .into_iter()
            .map(|item| item.path)
            .collect();
        assert_eq!(paths, ["folder", "folder/kept.jpg"]);
        Ok(())
    }

    fn folder_with_files(count: usize) -> Result<(Index, NodeId), Box<dyn std::error::Error>> {
        let mut index: Index = Index::default();
        let folder: Node = index.create_folder(id()?, None, "big", 1)?;
        for number in 0..count {
            let name: String = format!("file {number}.jpg");
            index.add_file(id()?, Some(&folder.id), &name, file(1), 1)?;
        }
        Ok((index, folder.id))
    }

    /// Finishing at all is the check: a full scan per insert made this fixture quadratic.
    #[test]
    fn add_file_into_a_folder_of_20000_files_finishes() -> TestResult {
        let (mut index, folder): (Index, NodeId) = folder_with_files(20_000)?;
        let added: Node = index.add_file(id()?, Some(&folder), "file 0.jpg", file(1), 2)?;
        assert_eq!(added.name, "file 0 (2).jpg");
        assert_eq!(index.nodes().count(), 20_002);
        Ok(())
    }

    fn hashed(hash: &str) -> NodeKind {
        NodeKind::File {
            size: 1,
            mime: "image/jpeg".to_owned(),
            taken: Some("2021-07-04T09:30:15".to_owned()),
            hash: Some(hash.to_owned()),
            zone: None,
        }
    }

    #[test]
    fn check_version_refuses_only_a_newer_index() {
        let results: [Result<(), IndexError>; 5] = [
            &br#"{"version":3,"nodes":[]}"#[..],
            br#"{"version":2,"nodes":[]}"#,
            br#"{"nodes":[]}"#,
            b"[]",
            b"not json",
        ]
        .map(check_version);
        assert_eq!(
            results,
            [Err(IndexError::NewerFormat), Ok(()), Ok(()), Ok(()), Ok(())]
        );
    }

    #[test]
    fn saved_index_carries_its_version_and_keeps_taken_and_hash() -> TestResult {
        let mut index: Index = Index::default();
        index.add_file(id()?, None, "photo.jpg", hashed("ab"), 1)?;
        let json: serde_json::Value = serde_json::to_value(&index)?;
        let saved: Index = serde_json::from_value(json.clone())?;
        assert_eq!(json["version"], INDEX_VERSION);
        assert_eq!(saved, index);
        Ok(())
    }

    #[test]
    fn file_saved_before_taken_existed_serializes_taken_as_null() -> TestResult {
        let json: &str = r#"[{"id":"0123456789abcdef0123456789abcdef","parent":null,"name":"a.jpg","modified":1,"kind":"file","size":3,"mime":"image/jpeg"}]"#;
        let index: Index = serde_json::from_str(json)?;
        let node: serde_json::Value = serde_json::to_value(index.nodes().next())?;
        assert_eq!((node["taken"].is_null(), node.get("hash")), (true, None));
        Ok(())
    }

    #[test]
    fn content_hashes_skip_trashed_and_unhashed_files() -> TestResult {
        let mut index: Index = Index::default();
        index.add_file(id()?, None, "kept.jpg", hashed("aa"), 1)?;
        index.add_file(id()?, None, "old.jpg", file(1), 1)?;
        let folder: Node = index.create_folder(id()?, None, "Trip", 1)?;
        index.add_file(id()?, Some(&folder.id), "gone.jpg", hashed("bb"), 1)?;
        index.trash(std::slice::from_ref(&folder.id), 2)?;
        assert_eq!(index.content_hashes(), HashSet::from(["aa".to_owned()]));
        Ok(())
    }

    #[test]
    fn a_record_in_a_folder_deleted_for_good_goes_to_the_root() -> TestResult {
        let mut index: Index = Index::default();
        let folder: NodeId = index.create_folder(id()?, None, "Recovered", 1)?.id;
        let kind: NodeKind = NodeKind::File {
            size: 1,
            taken: None,
            mime: RecordKind::Login.mime().to_owned(),
            hash: None,
            zone: None,
        };
        let record: Node = index.add_file(id()?, Some(&folder), "login", kind, 1)?;
        index.trash(std::slice::from_ref(&folder), 2)?;
        assert_eq!(index.purge(std::slice::from_ref(&folder))?, []);
        assert_eq!(index.get(&record.id)?.parent, None);
        let removed: Vec<NodeId> = index.purge_records(std::slice::from_ref(&record.id))?;
        assert_eq!(removed, [record.id]);
        Ok(())
    }
}
