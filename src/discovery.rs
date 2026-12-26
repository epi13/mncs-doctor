//! Repository discovery and source-tree inventory.
//!
//! Doctor owns project-level discovery: locating the workspace root,
//! enumerating MNCS sources and manifests, applying exclusion policy, and
//! producing a deterministic inventory. The host acquires source bytes and
//! filesystem facts; the production MNCS scanner classifies BOM, newline, and
//! shallow header facts, while Rust retains its independent reference scan.
//! Size, content digest, permissions, and paths remain host-acquired facts.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::mncs_runtime::ScanSummary;

type ScannerPolicy<'a> = dyn Fn(&[u8]) -> Result<ScanSummary, String> + 'a;

/// Marker files that identify an MNCS workspace root (first hit wins, in
/// walk-up order from the start directory).
const ROOT_MARKERS: &[&str] = &["mncs-forge.toml", "mncs-workspace.toml", ".mncs-forge"];

/// Symlink target kinds are host-observed facts encoded by the generated
/// language-owned family binding. Names and suffixes cross as raw strings;
/// MNCS performs their semantic classification.
pub use crate::mncs_runtime::doctor_version::SymlinkTargetKind;

/// Facts acquired by the host before MNCS decides whether a directory should
/// be visited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryFacts {
    pub name: String,
    pub extra_excluded: bool,
    pub is_symlink: bool,
    pub follow_symlink: bool,
    pub cycle: bool,
    pub depth: u64,
    pub max_depth: u64,
}

/// MNCS directory policy verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryDecision {
    Descend,
    SkipDepth,
    SkipExcluded,
    SkipCycle,
    SkipSymlink,
}

impl DirectoryDecision {
    fn reason(self) -> &'static str {
        match self {
            Self::Descend => "",
            Self::SkipDepth => "max depth exceeded",
            Self::SkipExcluded => "excluded directory",
            Self::SkipCycle => "symlink cycle",
            Self::SkipSymlink => "symlinked directory (policy=skip)",
        }
    }
}

/// Facts about a symlink after the host has inspected its target metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymlinkFacts {
    pub target: SymlinkTargetKind,
    pub follow_file: bool,
    pub follow_directory: bool,
    pub cycle: bool,
    pub depth: u64,
    pub max_depth: u64,
}

/// MNCS symlink path policy verdict. Rust applies traversal or read effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymlinkDecision {
    FollowFile,
    DescendDirectory,
    SkipDepth,
    SkipCycle,
    SkipDirectory,
    SkipFile,
    SkipUnresolvable,
}

impl SymlinkDecision {
    fn reason(self) -> Option<&'static str> {
        match self {
            Self::FollowFile | Self::DescendDirectory => None,
            Self::SkipDepth => Some("max depth exceeded"),
            Self::SkipCycle => Some("symlink cycle"),
            Self::SkipDirectory => Some("symlinked directory (policy=skip)"),
            Self::SkipFile => Some("symlinked file (policy=skip)"),
            Self::SkipUnresolvable => Some("unresolvable symlink"),
        }
    }
}

/// Facts used to classify one regular file or a followed file symlink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFacts {
    pub name: String,
    pub extension: String,
}

/// MNCS file classification. The host retains path and byte acquisition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileClass {
    Ignore,
    Source,
    ForgeManifest,
    WorkspaceManifest,
    ManifestJson,
    Cargo,
}

#[derive(Debug, Error)]
pub enum DiscoveryError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("workspace root has no file name: {0}")]
    BadRoot(PathBuf),
    #[error("MNCS discovery policy failed: {0}")]
    Policy(String),
}

fn io_err(path: &Path, source: std::io::Error) -> DiscoveryError {
    DiscoveryError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// How directory symlinks are treated during traversal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymlinkPolicy {
    /// Do not descend into symlinked directories; record them as skipped.
    #[default]
    Skip,
    /// Descend into symlinked directories (cycle-guarded by visited set).
    Follow,
}

/// Options controlling discovery.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryOptions {
    /// Extra directory names to exclude (exact match, any depth).
    #[serde(default)]
    pub extra_excluded_dirs: Vec<String>,
    /// Maximum traversal depth relative to the root (0 = root only).
    #[serde(default = "default_max_depth")]
    pub max_depth: usize,
    /// Symlink traversal policy.
    #[serde(default)]
    pub symlink_policy: SymlinkPolicy,
    /// Follow file symlinks and read their targets (default true; the link
    /// itself is still recorded as a symlink).
    #[serde(default = "default_true")]
    pub follow_file_symlinks: bool,
}

fn default_max_depth() -> usize {
    64
}

fn default_true() -> bool {
    true
}

impl Default for DiscoveryOptions {
    fn default() -> Self {
        Self {
            extra_excluded_dirs: Vec::new(),
            max_depth: default_max_depth(),
            symlink_policy: SymlinkPolicy::Skip,
            follow_file_symlinks: true,
        }
    }
}

/// Newline convention observed in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NewlineStyle {
    Lf,
    Crlf,
    Mixed,
    None,
}

impl fmt::Display for NewlineStyle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NewlineStyle::Lf => write!(f, "lf"),
            NewlineStyle::Crlf => write!(f, "crlf"),
            NewlineStyle::Mixed => write!(f, "mixed"),
            NewlineStyle::None => write!(f, "none"),
        }
    }
}

/// Reference newline detector used by non-production discovery and parity
/// tests. Production inventory uses the result of the MNCS source scanner.
pub fn detect_newline(bytes: &[u8]) -> NewlineStyle {
    let mut crlf = 0usize;
    let mut lf = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            crlf += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'\n' {
            lf += 1;
        }
        i += 1;
    }
    match (crlf, lf) {
        (0, 0) => NewlineStyle::None,
        (_, 0) => NewlineStyle::Crlf,
        (0, _) => NewlineStyle::Lf,
        _ => NewlineStyle::Mixed,
    }
}

/// SHA-256 hex fingerprint of content.
pub fn fingerprint(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from_digit(u32::from(b >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(b & 0xf), 16).unwrap_or('0'));
    }
    out
}

/// A single inventoried source file with byte-level facts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceFile {
    /// Absolute path.
    pub path: PathBuf,
    /// Path relative to the workspace root, slash-separated.
    pub relative: String,
    /// Raw content.
    #[serde(skip)]
    pub bytes: Vec<u8>,
    /// UTF-8 text when the file is valid UTF-8.
    #[serde(skip)]
    pub text: Option<String>,
    /// Native scan facts captured during production discovery. The summary is
    /// derived from `bytes`; it is omitted from the inventory cache and is
    /// recomputed when a cached source is explicitly rescanned.
    #[serde(skip)]
    pub native_scan: Option<ScanSummary>,
    /// SHA-256 of `bytes`.
    pub sha256: String,
    /// Byte length.
    pub len: u64,
    /// Observed newline convention.
    pub newline: NewlineStyle,
    /// Whether a UTF-8 BOM is present.
    pub has_bom: bool,
    /// Unix permission bits (preserved across transactions).
    pub mode: Option<u32>,
    /// True when `path` itself is a symlink.
    pub is_symlink: bool,
}

/// A manifest sidecar found during discovery.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManifestHit {
    pub path: PathBuf,
    pub relative: String,
    pub kind: ManifestKind,
}

/// Recognised manifest kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManifestKind {
    Forge,
    Workspace,
    ManifestJson,
    Cargo,
}

/// A directory skipped during traversal, with the reason.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkippedDir {
    pub relative: String,
    pub reason: String,
}

/// A cheap identity for one directory entry set.  The identity contains
/// names and entry kinds (and, for symlinks, the target metadata identity),
/// but never reads file contents.  It is the evidence used to establish that
/// a cached source set is still topologically complete.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DirectoryTopology {
    pub relative: String,
    pub identity: String,
}

/// A source discovered by the topology pass.  The pass intentionally carries
/// only path/classification facts; bytes are acquired separately and can be
/// reused from the previous inventory.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TopologySource {
    pub relative: String,
    pub is_symlink: bool,
}

/// Filesystem topology and policy projection for one inventory acquisition.
/// This is safe to compare without rereading source contents.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct TopologySnapshot {
    pub directories: Vec<DirectoryTopology>,
    pub sources: Vec<TopologySource>,
    pub manifests: Vec<ManifestHit>,
    pub skipped: Vec<SkippedDir>,
    pub extension_counts: BTreeMap<String, u64>,
}

impl TopologySnapshot {
    /// Revalidate the inputs to a previous native classification. Callers bind
    /// policy and options identities before this check. A changed listing or
    /// unreadable path requires a fresh native discovery pass.
    pub fn listings_match(&self, root: &Path) -> bool {
        self.directories
            .first()
            .is_some_and(|dir| dir.relative.is_empty())
            && self.directories.iter().all(|dir| {
                let relative = Path::new(&dir.relative);
                !dir.relative.contains(char::REPLACEMENT_CHARACTER)
                    && relative
                        .components()
                        .all(|part| matches!(part, std::path::Component::Normal(_)))
                    && directory_entry_identity(root, &root.join(relative))
                        .is_ok_and(|current| current == dir.identity)
            })
    }

    pub fn identity(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("topology snapshot is serializable");
        fingerprint(&bytes)
    }
}

/// Deterministic inventory of a workspace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Inventory {
    pub root: PathBuf,
    /// Sources sorted by `relative`.
    pub sources: Vec<SourceFile>,
    /// Manifests sorted by `relative`.
    pub manifests: Vec<ManifestHit>,
    /// Skipped directories sorted by `relative`.
    pub skipped: Vec<SkippedDir>,
    /// Per-extension file counts (includes non-source files seen).
    pub extension_counts: BTreeMap<String, u64>,
    /// Cheap filesystem/policy projection used by the incremental cache.
    pub topology: TopologySnapshot,
    /// Runtime-only accounting for incremental inventory reuse.
    #[serde(skip)]
    pub metrics: InventoryMetrics,
}

/// Evidence accounting for one inventory acquisition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InventoryMetrics {
    pub files_reused: usize,
    pub files_rescanned: usize,
    pub directories_revalidated: usize,
    pub topology_reused: bool,
    pub topology_invalidated: bool,
    pub cache_identity: Option<String>,
    pub topology_identity: Option<String>,
    pub invalidation_reason: Option<String>,
}

impl Inventory {
    /// Summary counts for reports.
    pub fn summary(&self) -> InventorySummary {
        InventorySummary {
            files_checked: self.sources.len(),
            manifests: self.manifests.len(),
            skipped_dirs: self.skipped.len(),
            total_bytes: self.sources.iter().map(|s| s.len).sum(),
            files_reused: self.metrics.files_reused,
            files_rescanned: self.metrics.files_rescanned,
            directories_revalidated: self.metrics.directories_revalidated,
            topology_reused: self.metrics.topology_reused,
            topology_invalidated: self.metrics.topology_invalidated,
            cache_identity: self.metrics.cache_identity.clone(),
            topology_identity: self.metrics.topology_identity.clone(),
            invalidation_reason: self.metrics.invalidation_reason.clone(),
            epoch_reused: false,
            epoch_digest: None,
        }
    }
}

/// Stat fingerprint for one inventoried source. Identical bytes with an
/// unchanged device/inode/size/ctime/mtime tuple validate; anything else
/// forces a fresh read and scan in the incremental inventory cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMetadata {
    pub len: u64,
    pub modified_seconds: Option<u64>,
    pub modified_nanos: Option<u32>,
    #[serde(default)]
    pub device: Option<u64>,
    #[serde(default)]
    pub inode: Option<u64>,
    #[serde(default)]
    pub change_seconds: Option<i64>,
    #[serde(default)]
    pub change_nanos: Option<i64>,
}

/// Stat one source path (symlinks followed, matching byte acquisition).
pub fn source_metadata(path: &Path) -> Result<SourceMetadata, String> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("cannot stat source {}: {error}", path.display()))?;
    let modified = metadata.modified().ok().and_then(|value| {
        value
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|duration| (duration.as_secs(), duration.subsec_nanos()))
    });
    Ok(SourceMetadata {
        len: metadata.len(),
        modified_seconds: modified.map(|value| value.0),
        modified_nanos: modified.map(|value| value.1),
        #[cfg(unix)]
        device: Some(metadata.dev()),
        #[cfg(not(unix))]
        device: None,
        #[cfg(unix)]
        inode: Some(metadata.ino()),
        #[cfg(not(unix))]
        inode: None,
        #[cfg(unix)]
        change_seconds: Some(metadata.ctime()),
        #[cfg(not(unix))]
        change_seconds: None,
        #[cfg(unix)]
        change_nanos: Some(metadata.ctime_nsec()),
        #[cfg(not(unix))]
        change_nanos: None,
    })
}

/// Stat every inventoried source, keyed by slash-separated relative path.
pub fn inventory_source_metadata(
    inventory: &Inventory,
) -> Result<BTreeMap<String, SourceMetadata>, String> {
    inventory
        .sources
        .iter()
        .map(|source| Ok((source.relative.clone(), source_metadata(&source.path)?)))
        .collect()
}

/// Aggregate inventory counts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InventorySummary {
    pub files_checked: usize,
    pub manifests: usize,
    pub skipped_dirs: usize,
    pub total_bytes: u64,
    pub files_reused: usize,
    pub files_rescanned: usize,
    pub directories_revalidated: usize,
    pub topology_reused: bool,
    pub topology_invalidated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_identity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topology_identity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invalidation_reason: Option<String>,
    /// True when this report re-emits a validated health epoch instead of
    /// re-running discovery, diagnosis, and policy. The remaining counts
    /// describe the validating acquisition, so human output stays stable
    /// across the fast path; only this marker and `epoch_digest` differ.
    #[serde(default)]
    pub epoch_reused: bool,
    /// Digest of the validated epoch inputs, present only on a reuse hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch_digest: Option<String>,
}

/// Locate the workspace root by walking up from `start` looking for marker
/// files. Falls back to `start` itself (canonicalized) when no marker is
/// found; the fallback is reported by callers, not hidden.
pub fn find_root(start: &Path) -> Result<PathBuf, DiscoveryError> {
    let mut dir = canonicalize(start)?;
    loop {
        for marker in ROOT_MARKERS {
            if dir.join(marker).exists() {
                return Ok(dir);
            }
        }
        match dir.parent() {
            Some(parent) => dir = parent.to_path_buf(),
            None => return canonicalize(start),
        }
    }
}

fn canonicalize(path: &Path) -> Result<PathBuf, DiscoveryError> {
    std::fs::canonicalize(path).map_err(|e| io_err(path, e))
}

/// Discover sources and manifests under `root`.
///
/// Traversal is deterministic: directory entries are visited in sorted order
/// and all output vectors are sorted by slash-separated relative path.
pub fn discover(root: &Path, options: &DiscoveryOptions) -> Result<Inventory, DiscoveryError> {
    let directory_policy = |facts| Ok(rust_directory_decision(facts));
    let file_policy = |facts| Ok(rust_file_class(facts));
    let symlink_policy = |facts| Ok(rust_symlink_decision(facts));
    discover_with_policy(
        root,
        options,
        &directory_policy,
        &file_policy,
        &symlink_policy,
    )
}

/// Discover using explicit host-facts → policy callbacks. This reference
/// reader keeps the independently implemented Rust byte facts; production
/// Doctor uses `discover_with_policy_and_scan` so native scan results enter
/// the inventory before consumers read it.
pub fn discover_with_policy(
    root: &Path,
    options: &DiscoveryOptions,
    directory_policy: &dyn Fn(DirectoryFacts) -> Result<DirectoryDecision, String>,
    file_policy: &dyn Fn(FileFacts) -> Result<FileClass, String>,
    symlink_policy: &dyn Fn(SymlinkFacts) -> Result<SymlinkDecision, String>,
) -> Result<Inventory, DiscoveryError> {
    discover_with_policy_impl(
        root,
        options,
        directory_policy,
        file_policy,
        symlink_policy,
        None,
    )
}

/// Discover with native source-byte facts returned by the caller's MNCS
/// scanner. Filesystem traversal and byte acquisition remain host effects;
/// scanner failures fail discovery and never fall back to Rust classification.
pub fn discover_with_policy_and_scan(
    root: &Path,
    options: &DiscoveryOptions,
    directory_policy: &dyn Fn(DirectoryFacts) -> Result<DirectoryDecision, String>,
    file_policy: &dyn Fn(FileFacts) -> Result<FileClass, String>,
    symlink_policy: &dyn Fn(SymlinkFacts) -> Result<SymlinkDecision, String>,
    scanner_policy: &dyn Fn(&[u8]) -> Result<ScanSummary, String>,
) -> Result<Inventory, DiscoveryError> {
    discover_with_policy_impl(
        root,
        options,
        directory_policy,
        file_policy,
        symlink_policy,
        Some(scanner_policy),
    )
}

fn discover_with_policy_impl(
    root: &Path,
    options: &DiscoveryOptions,
    directory_policy: &dyn Fn(DirectoryFacts) -> Result<DirectoryDecision, String>,
    file_policy: &dyn Fn(FileFacts) -> Result<FileClass, String>,
    symlink_policy: &dyn Fn(SymlinkFacts) -> Result<SymlinkDecision, String>,
    scanner_policy: Option<&ScannerPolicy<'_>>,
) -> Result<Inventory, DiscoveryError> {
    let topology = discover_topology_with_policy(
        root,
        options,
        directory_policy,
        file_policy,
        symlink_policy,
    )?;
    let mut sources = Vec::new();
    for candidate in &topology.sources {
        let path = root.join(&candidate.relative);
        let source = match scanner_policy {
            Some(scanner) => {
                read_source_file_with_scan(root, &path, candidate.is_symlink, scanner)?
            }
            None => read_source_file(root, &path, candidate.is_symlink)?,
        };
        sources.push(source);
    }
    sources.sort_by(|a: &SourceFile, b: &SourceFile| a.relative.cmp(&b.relative));
    let files_rescanned = sources.len();
    Ok(Inventory {
        root: root.to_path_buf(),
        sources,
        manifests: topology.manifests.clone(),
        skipped: topology.skipped.clone(),
        extension_counts: topology.extension_counts.clone(),
        topology: topology.clone(),
        metrics: InventoryMetrics {
            files_rescanned,
            directories_revalidated: topology.directories.len(),
            topology_identity: Some(topology.identity()),
            ..InventoryMetrics::default()
        },
    })
}

/// Perform only the filesystem/policy topology pass.  It enumerates directory
/// entries and metadata, but never reads source bytes.  Callers use this pass
/// to validate a cache before deciding which files need rescanning.
pub fn discover_topology_with_policy(
    root: &Path,
    options: &DiscoveryOptions,
    directory_policy: &dyn Fn(DirectoryFacts) -> Result<DirectoryDecision, String>,
    file_policy: &dyn Fn(FileFacts) -> Result<FileClass, String>,
    symlink_policy: &dyn Fn(SymlinkFacts) -> Result<SymlinkDecision, String>,
) -> Result<TopologySnapshot, DiscoveryError> {
    let mut topology = TopologySnapshot::default();
    let mut visited: Vec<(u64, u64)> = Vec::new();
    visit_topology_dir(
        root,
        root,
        0,
        options,
        &mut topology,
        &mut visited,
        directory_policy,
        file_policy,
        symlink_policy,
    )?;
    topology
        .directories
        .sort_by(|a, b| a.relative.cmp(&b.relative));
    topology.sources.sort_by(|a, b| a.relative.cmp(&b.relative));
    topology
        .manifests
        .sort_by(|a, b| a.relative.cmp(&b.relative));
    topology.skipped.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(topology)
}

/// Sorted directory listing with Doctor's own derived state excluded.
///
/// This is the single listing primitive behind both discovery and
/// health-epoch validation: the `.mncs` bookkeeping directory at the
/// workspace root never participates in topology, so writing caches or
/// epochs cannot invalidate the world they describe.
fn sorted_dir_entries(root: &Path, dir: &Path) -> Result<Vec<fs::DirEntry>, DiscoveryError> {
    let read_dir = fs::read_dir(dir).map_err(|e| io_err(dir, e))?;
    let mut entries: Vec<_> = read_dir
        .collect::<Result<_, _>>()
        .map_err(|e| io_err(dir, e))?;
    entries.sort_by_key(|e| e.file_name());
    if dir == root {
        entries.retain(|entry| entry.file_name() != ".mncs");
    }
    Ok(entries)
}

/// Fingerprint one directory's entry set: names, entry kinds, and (for
/// symlinks) the target metadata identity. Never reads file contents.
fn entry_identity_for_entries(entries: &[fs::DirEntry]) -> Result<String, DiscoveryError> {
    let entry_identities: Vec<String> = entries
        .iter()
        .map(|entry| {
            let path = entry.path();
            let file_type = entry.file_type().map_err(|e| io_err(&path, e))?;
            let kind = if file_type.is_symlink() {
                "symlink"
            } else if file_type.is_dir() {
                "directory"
            } else if file_type.is_file() {
                "file"
            } else {
                "other"
            };
            let target = if file_type.is_symlink() {
                fs::metadata(&path)
                    .ok()
                    .map(|metadata| metadata_identity(&metadata))
                    .unwrap_or_else(|| "unresolved".to_owned())
            } else {
                String::new()
            };
            Ok(format!(
                "{}\0{}\0{}",
                entry.file_name().to_string_lossy(),
                kind,
                target
            ))
        })
        .collect::<Result<_, DiscoveryError>>()?;
    Ok(fingerprint(entry_identities.join("\n").as_bytes()))
}

/// Recompute one recorded directory's entry identity without any policy
/// callbacks. Health-epoch validation replays this over exactly the
/// directories the validating run visited: identical listings plus
/// unchanged policy/options identities imply an identical projection,
/// so no runtime is needed to prove the topology still holds.
pub fn directory_entry_identity(root: &Path, dir: &Path) -> Result<String, DiscoveryError> {
    let entries = sorted_dir_entries(root, dir)?;
    entry_identity_for_entries(&entries)
}

#[allow(clippy::too_many_arguments)]
fn visit_topology_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    options: &DiscoveryOptions,
    topology: &mut TopologySnapshot,
    visited: &mut Vec<(u64, u64)>,
    directory_policy: &dyn Fn(DirectoryFacts) -> Result<DirectoryDecision, String>,
    file_policy: &dyn Fn(FileFacts) -> Result<FileClass, String>,
    symlink_policy: &dyn Fn(SymlinkFacts) -> Result<SymlinkDecision, String>,
) -> Result<(), DiscoveryError> {
    // Doctor's own cache is a host-owned artifact.  It must not invalidate
    // the project topology merely because the cache was created after the
    // first scan.
    if dir == root.join(".mncs") {
        return Ok(());
    }
    let boundary = directory_policy(DirectoryFacts {
        name: String::new(),
        extra_excluded: false,
        is_symlink: false,
        follow_symlink: false,
        cycle: false,
        depth: depth as u64,
        max_depth: options.max_depth as u64,
    })
    .map_err(DiscoveryError::Policy)?;
    if boundary != DirectoryDecision::Descend {
        topology.skipped.push(SkippedDir {
            relative: rel_string(root, dir),
            reason: boundary.reason().to_owned(),
        });
        return Ok(());
    }
    let entries = sorted_dir_entries(root, dir)?;
    topology.directories.push(DirectoryTopology {
        relative: rel_string(root, dir),
        identity: entry_identity_for_entries(&entries)?,
    });
    for entry in entries {
        let path = entry.path();
        let file_type = entry.file_type().map_err(|e| io_err(&path, e))?;
        if file_type.is_symlink() {
            handle_topology_symlink(
                root,
                &path,
                depth,
                options,
                topology,
                visited,
                directory_policy,
                file_policy,
                symlink_policy,
            )?;
            continue;
        }
        if file_type.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let extra_excluded = options
                .extra_excluded_dirs
                .iter()
                .any(|excluded| excluded == &name);
            let decision = directory_policy(DirectoryFacts {
                name,
                extra_excluded,
                is_symlink: false,
                follow_symlink: false,
                cycle: false,
                depth: (depth + 1) as u64,
                max_depth: options.max_depth as u64,
            })
            .map_err(DiscoveryError::Policy)?;
            if decision != DirectoryDecision::Descend {
                topology.skipped.push(SkippedDir {
                    relative: rel_string(root, &path),
                    reason: decision.reason().to_owned(),
                });
                continue;
            }
            visit_topology_dir(
                root,
                &path,
                depth + 1,
                options,
                topology,
                visited,
                directory_policy,
                file_policy,
                symlink_policy,
            )?;
            continue;
        }
        if file_type.is_file() {
            record_topology_file(root, &path, false, topology, file_policy)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn handle_topology_symlink(
    root: &Path,
    path: &Path,
    depth: usize,
    options: &DiscoveryOptions,
    topology: &mut TopologySnapshot,
    visited: &mut Vec<(u64, u64)>,
    directory_policy: &dyn Fn(DirectoryFacts) -> Result<DirectoryDecision, String>,
    file_policy: &dyn Fn(FileFacts) -> Result<FileClass, String>,
    symlink_policy: &dyn Fn(SymlinkFacts) -> Result<SymlinkDecision, String>,
) -> Result<(), DiscoveryError> {
    let mut target_directory_id = None;
    let target = match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            let id = dir_id(&metadata);
            target_directory_id = Some(id);
            SymlinkTargetKind::Directory
        }
        Ok(metadata) if metadata.is_file() => SymlinkTargetKind::File,
        Ok(_) => SymlinkTargetKind::Other,
        Err(_) => SymlinkTargetKind::Unresolved,
    };
    let decision = symlink_policy(SymlinkFacts {
        target,
        follow_file: options.follow_file_symlinks,
        follow_directory: options.symlink_policy == SymlinkPolicy::Follow,
        cycle: target_directory_id.is_some_and(|id| visited.contains(&id)),
        depth: (depth + 1) as u64,
        max_depth: options.max_depth as u64,
    })
    .map_err(DiscoveryError::Policy)?;

    match decision {
        SymlinkDecision::FollowFile if target == SymlinkTargetKind::File => {
            record_topology_file(root, path, true, topology, file_policy)
        }
        SymlinkDecision::DescendDirectory if target == SymlinkTargetKind::Directory => {
            let id = target_directory_id.ok_or_else(|| {
                DiscoveryError::Policy(
                    "symlink policy requested directory traversal without directory identity".to_owned(),
                )
            })?;
            visited.push(id);
            visit_topology_dir(
                root,
                path,
                depth + 1,
                options,
                topology,
                visited,
                directory_policy,
                file_policy,
                symlink_policy,
            )
        }
        SymlinkDecision::FollowFile | SymlinkDecision::DescendDirectory => {
            Err(DiscoveryError::Policy(format!(
                "symlink policy decision {decision:?} is incompatible with observed target {target:?}"
            )))
        }
        skipped => {
            let reason = skipped.reason().expect("skip decisions have a reason");
            topology.skipped.push(SkippedDir {
                relative: rel_string(root, path),
                reason: reason.to_owned(),
            });
            Ok(())
        }
    }
}

fn record_topology_file(
    root: &Path,
    path: &Path,
    is_symlink: bool,
    topology: &mut TopologySnapshot,
    file_policy: &dyn Fn(FileFacts) -> Result<FileClass, String>,
) -> Result<(), DiscoveryError> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    let extension_key = extension.to_lowercase();
    *topology.extension_counts.entry(extension_key).or_insert(0) += 1;
    let class = file_policy(FileFacts { name, extension }).map_err(DiscoveryError::Policy)?;
    match class {
        FileClass::ForgeManifest
        | FileClass::WorkspaceManifest
        | FileClass::ManifestJson
        | FileClass::Cargo => {
            let kind = match class {
                FileClass::ForgeManifest => ManifestKind::Forge,
                FileClass::WorkspaceManifest => ManifestKind::Workspace,
                FileClass::ManifestJson => ManifestKind::ManifestJson,
                FileClass::Cargo => ManifestKind::Cargo,
                _ => unreachable!(),
            };
            topology.manifests.push(ManifestHit {
                path: path.to_path_buf(),
                relative: rel_string(root, path),
                kind,
            });
        }
        FileClass::Source => topology.sources.push(TopologySource {
            relative: rel_string(root, path),
            is_symlink,
        }),
        FileClass::Ignore => {}
    }
    Ok(())
}

fn metadata_identity(metadata: &fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.ctime(),
            metadata.ctime_nsec()
        )
    }
    #[cfg(not(unix))]
    {
        format!("{}:{}", metadata.len(), metadata.is_dir())
    }
}

#[cfg(unix)]
fn dir_id(md: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (md.dev(), md.ino())
}

#[cfg(not(unix))]
fn dir_id(_md: &fs::Metadata) -> (u64, u64) {
    (0, 0)
}

fn rust_directory_decision(facts: DirectoryFacts) -> DirectoryDecision {
    if facts.depth > facts.max_depth {
        return DirectoryDecision::SkipDepth;
    }
    if !facts.is_symlink && (facts.extra_excluded || rust_excluded_directory_name(&facts.name)) {
        return DirectoryDecision::SkipExcluded;
    }
    if facts.is_symlink && facts.cycle {
        return DirectoryDecision::SkipCycle;
    }
    if facts.is_symlink && !facts.follow_symlink {
        return DirectoryDecision::SkipSymlink;
    }
    DirectoryDecision::Descend
}

fn rust_excluded_directory_name(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | "target"
            | "node_modules"
            | "venv"
            | "__pycache__"
            | ".pytest_cache"
            | ".ruff_cache"
            | ".mypy_cache"
            | "dist"
            | ".worktrees"
            | ".tox"
            | ".idea"
            | ".vscode"
            | ".atlas-joern-baseline"
            | ".venv"
    )
}

fn rust_symlink_decision(facts: SymlinkFacts) -> SymlinkDecision {
    match facts.target {
        SymlinkTargetKind::File => {
            if facts.follow_file {
                SymlinkDecision::FollowFile
            } else {
                SymlinkDecision::SkipFile
            }
        }
        SymlinkTargetKind::Directory => match rust_directory_decision(DirectoryFacts {
            name: String::new(),
            extra_excluded: false,
            is_symlink: true,
            follow_symlink: facts.follow_directory,
            cycle: facts.cycle,
            depth: facts.depth,
            max_depth: facts.max_depth,
        }) {
            DirectoryDecision::Descend => SymlinkDecision::DescendDirectory,
            DirectoryDecision::SkipDepth => SymlinkDecision::SkipDepth,
            DirectoryDecision::SkipCycle => SymlinkDecision::SkipCycle,
            DirectoryDecision::SkipExcluded | DirectoryDecision::SkipSymlink => {
                SymlinkDecision::SkipDirectory
            }
        },
        SymlinkTargetKind::Other | SymlinkTargetKind::Unresolved => {
            SymlinkDecision::SkipUnresolvable
        }
    }
}

fn rust_file_class(facts: FileFacts) -> FileClass {
    if facts.name == "mncs-forge.toml" {
        return FileClass::ForgeManifest;
    }
    if facts.name == "mncs-workspace.toml" {
        return FileClass::WorkspaceManifest;
    }
    if facts.name == "Cargo.toml" {
        return FileClass::Cargo;
    }
    if facts.name.ends_with(".mncs.json") {
        return FileClass::ManifestJson;
    }
    if facts.extension.to_lowercase() == "mncs" {
        return FileClass::Source;
    }
    FileClass::Ignore
}

/// Read one source using the independent host reference scan. Production
/// inventory uses `read_source_file_with_scan`.
pub fn read_source_file(
    root: &Path,
    path: &Path,
    is_symlink: bool,
) -> Result<SourceFile, DiscoveryError> {
    let bytes = fs::read(path).map_err(|e| io_err(path, e))?;
    let newline = detect_newline(&bytes);
    let has_bom = bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
    Ok(source_file_from_bytes(
        root, path, is_symlink, bytes, newline, has_bom, None,
    ))
}

/// Read one identified source and record the native scanner result alongside
/// the host-acquired bytes. A scanner failure is surfaced as a discovery
/// policy error; no host newline or BOM fallback is used.
pub fn read_source_file_with_scan(
    root: &Path,
    path: &Path,
    is_symlink: bool,
    scanner: &dyn Fn(&[u8]) -> Result<ScanSummary, String>,
) -> Result<SourceFile, DiscoveryError> {
    let bytes = fs::read(path).map_err(|e| io_err(path, e))?;
    let scan = scanner(&bytes).map_err(DiscoveryError::Policy)?;
    Ok(source_file_from_bytes(
        root,
        path,
        is_symlink,
        bytes,
        scan.newline,
        scan.has_bom,
        Some(scan),
    ))
}

fn source_file_from_bytes(
    root: &Path,
    path: &Path,
    is_symlink: bool,
    bytes: Vec<u8>,
    newline: NewlineStyle,
    has_bom: bool,
    native_scan: Option<ScanSummary>,
) -> SourceFile {
    let mode = file_mode(path);
    let text = String::from_utf8(bytes.clone()).ok();
    SourceFile {
        relative: rel_string(root, path),
        path: path.to_path_buf(),
        sha256: fingerprint(&bytes),
        len: bytes.len() as u64,
        newline,
        has_bom,
        mode,
        is_symlink,
        bytes,
        text,
        native_scan,
    }
}

fn file_mode(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        fs::metadata(path)
            .ok()
            .map(|md| md.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn rel_string(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .map(|p| {
            p.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    pub fn scratch_root(name: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "mncs-doctor-test-{}-{}-{}",
            name,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn newline_detection_covers_styles() {
        assert_eq!(detect_newline(b"a\nb\n"), NewlineStyle::Lf);
        assert_eq!(detect_newline(b"a\r\nb\r\n"), NewlineStyle::Crlf);
        assert_eq!(detect_newline(b"a\r\nb\n"), NewlineStyle::Mixed);
        assert_eq!(detect_newline(b"no newline"), NewlineStyle::None);
        assert_eq!(detect_newline(b""), NewlineStyle::None);
    }

    #[test]
    fn discovers_sources_with_deterministic_order() {
        let root = scratch_root("discover");
        fs::write(root.join("b.mncs"), "mncs 0.16;\nmodule b;\n").unwrap();
        fs::write(root.join("a.mncs"), "mncs 0.16;\nmodule a;\n").unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/c.mncs"), "mncs 0.16;\nmodule c;\n").unwrap();
        let inv = discover(&root, &DiscoveryOptions::default()).unwrap();
        let rels: Vec<_> = inv.sources.iter().map(|s| s.relative.as_str()).collect();
        assert_eq!(rels, vec!["a.mncs", "b.mncs", "sub/c.mncs"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn excludes_tool_dirs_and_records_them() {
        let root = scratch_root("excluded");
        fs::create_dir_all(root.join("target")).unwrap();
        fs::write(root.join("target/x.mncs"), "mncs 0.16;\n").unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/y.mncs"), "mncs 0.16;\n").unwrap();
        fs::write(root.join("keep.mncs"), "mncs 0.16;\n").unwrap();
        let inv = discover(&root, &DiscoveryOptions::default()).unwrap();
        assert_eq!(inv.sources.len(), 1);
        assert!(inv.skipped.iter().any(|s| s.relative == "target"));
        assert!(inv.skipped.iter().any(|s| s.relative == ".git"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_root_via_forge_marker() {
        let root = scratch_root("rootmark");
        fs::write(root.join("mncs-forge.toml"), "version = 1\n").unwrap();
        let sub = root.join("a/b");
        fs::create_dir_all(&sub).unwrap();
        assert_eq!(find_root(&sub).unwrap(), root);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_manifest_kinds() {
        let root = scratch_root("manifests");
        fs::write(root.join("mncs-forge.toml"), "version = 1\n").unwrap();
        fs::write(root.join("prog.mncs.json"), "{}\n").unwrap();
        fs::write(root.join("x.mncs"), "mncs 0.16;\n").unwrap();
        let inv = discover(&root, &DiscoveryOptions::default()).unwrap();
        assert_eq!(inv.sources.len(), 1);
        assert_eq!(inv.manifests.len(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[cfg(unix)]
    fn skips_symlinked_dirs_by_default() {
        use std::os::unix::fs::symlink;
        let root = scratch_root("symlink");
        fs::create_dir_all(root.join("real")).unwrap();
        fs::write(root.join("real/a.mncs"), "mncs 0.16;\n").unwrap();
        symlink(root.join("real"), root.join("link")).unwrap();
        let inv = discover(&root, &DiscoveryOptions::default()).unwrap();
        assert_eq!(inv.sources.len(), 1);
        assert!(inv.skipped.iter().any(|s| s.relative == "link"));
        let _ = fs::remove_dir_all(&root);
    }
}
