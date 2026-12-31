//! Disk-backed PlayPilot project lifecycle (`scaffold`, `open`, `save`, and atomic batch apply).

use std::fs;
use std::path::{Component, Path, PathBuf};

use pp_base::{EngineError, EngineResult};
use serde::{Deserialize, Serialize};

use crate::studio::{
    AiStudioBatchReceipt, AiStudioCommand, AiStudioCommandBatch, AiStudioSession, ProjectManifest,
    StudioDocument, StudioScriptAttachment,
};

/// Canonical manifest filename inside every PlayPilot project root directory.
pub const PROJECT_MANIFEST_FILENAME: &str = "playpilot.project.json";

/// Default entry scene studio document path created by [`StudioProject::scaffold`].
pub const DEFAULT_ENTRY_SCENE: &str = "scenes/main.studio.json";

/// Default typed Luau starter script path created by [`StudioProject::scaffold`].
pub const DEFAULT_STARTER_SCRIPT: &str = "scripts/main.luau";

const STARTER_LUAU_SOURCE: &str = "\
--!strict
-- PlayPilot starter gameplay script.

local elapsed_ticks: number = 0

function on_init(): ()
    elapsed_ticks = 0
end

function on_tick(dt: number): string
    elapsed_ticks += 1
    return string.format(\"ticks=%d;dt=%.4f\", elapsed_ticks, dt)
end

function on_event(name: string, _value: number): string
    return name
end
";

/// Validates that `rel` is a safe, non-empty relative path contained inside a project root.
pub fn validate_project_relative_path(rel: &str) -> EngineResult<PathBuf> {
    if rel.is_empty() {
        return Err(EngineError::InvalidArgument(
            "project relative path must not be empty".to_owned(),
        ));
    }
    if rel.chars().any(char::is_control) {
        return Err(EngineError::InvalidArgument(format!(
            "project relative path '{rel}' contains control characters"
        )));
    }
    if rel.starts_with('/') || rel.starts_with('\\') {
        return Err(EngineError::InvalidArgument(format!(
            "project relative path '{rel}' must be relative, not absolute"
        )));
    }

    let normalized = rel.replace('\\', "/");
    let mut out = PathBuf::new();
    for segment in normalized.split('/') {
        if segment.is_empty() {
            return Err(EngineError::InvalidArgument(format!(
                "project relative path '{rel}' contains an empty segment"
            )));
        }
        if segment == "." || segment == ".." {
            return Err(EngineError::InvalidArgument(format!(
                "project relative path '{rel}' must not contain '.' or '..'"
            )));
        }
        let seg_path = Path::new(segment);
        for comp in seg_path.components() {
            match comp {
                Component::Normal(part) => out.push(part),
                _ => {
                    return Err(EngineError::InvalidArgument(format!(
                        "project relative path '{rel}' contains an invalid path component"
                    )));
                }
            }
        }
    }

    if out.as_os_str().is_empty() {
        return Err(EngineError::InvalidArgument(format!(
            "project relative path '{rel}' resolves to empty"
        )));
    }
    Ok(out)
}

/// Summary returned by [`StudioProject::stage_for_cook`] after exporting a project
/// into the `pp-cook` directory layout (`assets/`, `scripts/`, optional `worlds/`,
/// and `scene.blueprint.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CookStagingReport {
    /// Destination staging directory path.
    pub staging_dir: String,
    /// Number of asset files copied into `assets/`.
    pub assets_copied: usize,
    /// Number of script files staged into `scripts/`.
    pub scripts_written: usize,
    /// Number of authored world-chunk tables copied from `worlds/` or root `*.world-chunks.json`.
    #[serde(default)]
    pub worlds_copied: usize,
    /// Number of entities written into `scene.blueprint.json`.
    pub blueprint_entities: usize,
}

/// Disk-backed PlayPilot project binding a [`ProjectManifest`], studio scene document,
/// and external `.luau` scripts into a single validated directory layout.
#[derive(Debug, Clone)]
pub struct StudioProject {
    root: PathBuf,
    session: AiStudioSession,
}

impl StudioProject {
    /// Creates a new PlayPilot project directory at `root` with default starter scene and script.
    pub fn scaffold(root: impl AsRef<Path>, project_id: &str, name: &str) -> EngineResult<Self> {
        let root_path = root.as_ref().to_path_buf();
        let manifest_path = root_path.join(PROJECT_MANIFEST_FILENAME);
        if manifest_path.exists() {
            return Err(EngineError::InvalidArgument(format!(
                "project manifest already exists at '{}'",
                manifest_path.display()
            )));
        }

        let mut manifest = ProjectManifest::new(project_id, name, DEFAULT_ENTRY_SCENE);
        manifest.scripts.push(DEFAULT_STARTER_SCRIPT.to_owned());
        manifest.validate()?;

        let mut session = AiStudioSession::new(manifest)?;
        let starter_batch = AiStudioCommandBatch::new(
            "scaffold_starter",
            vec![
                AiStudioCommand::SpawnEntity {
                    id: 1,
                    name: "WorldRoot".to_owned(),
                    parent_id: None,
                    position: [0.0, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
                AiStudioCommand::AttachScript {
                    entity_id: 1,
                    script: StudioScriptAttachment {
                        script_id: DEFAULT_STARTER_SCRIPT.to_owned(),
                        source: STARTER_LUAU_SOURCE.to_owned(),
                        enabled: true,
                    },
                },
            ],
        );
        let _ = session.execute_batch(&starter_batch)?;

        fs::create_dir_all(root_path.join("assets"))
            .map_err(|err| EngineError::Io(format!("failed to create assets directory: {err}")))?;
        fs::create_dir_all(root_path.join("scenes"))
            .map_err(|err| EngineError::Io(format!("failed to create scenes directory: {err}")))?;
        fs::create_dir_all(root_path.join("scripts"))
            .map_err(|err| EngineError::Io(format!("failed to create scripts directory: {err}")))?;

        let project = Self {
            root: root_path,
            session,
        };
        project.save()?;
        Ok(project)
    }

    /// Opens and validates an existing PlayPilot project directory from `root`.
    ///
    /// External `.luau` files on disk referenced by attached scripts refresh their
    /// in-memory `source` fields automatically.
    pub fn open(root: impl AsRef<Path>) -> EngineResult<Self> {
        let root_path = root.as_ref().to_path_buf();
        let manifest_path = root_path.join(PROJECT_MANIFEST_FILENAME);
        let manifest_json = read_utf8(&manifest_path)?;
        let manifest = ProjectManifest::deserialize(&manifest_json)?;

        let entry_rel = validate_project_relative_path(&manifest.entry_scene)?;
        for scene_rel in &manifest.scenes {
            let _ = validate_project_relative_path(scene_rel)?;
        }
        for script_rel in &manifest.scripts {
            let _ = validate_project_relative_path(script_rel)?;
        }

        let scene_path = root_path.join(&entry_rel);
        let scene_json = read_utf8(&scene_path)?;
        let mut document = StudioDocument::from_json(&scene_json)?;

        if document.manifest.project_id != manifest.project_id {
            return Err(EngineError::CorruptData(format!(
                "scene manifest project_id '{}' does not match '{}'",
                document.manifest.project_id, manifest.project_id
            )));
        }
        document.manifest = manifest;

        for attachments in document.scripts.values_mut() {
            for attachment in attachments {
                if let Ok(rel) = validate_project_relative_path(&attachment.script_id) {
                    let disk_path = root_path.join(rel);
                    if disk_path.is_file() {
                        attachment.source = read_utf8(&disk_path)?;
                    }
                }
            }
        }

        document.validate()?;
        let session = AiStudioSession::from_document(document)?;
        Ok(Self {
            root: root_path,
            session,
        })
    }

    /// Validates and persists the manifest, entry scene document, and managed `scripts/` files.
    pub fn save(&self) -> EngineResult<()> {
        let document = self.session.document();
        document.validate()?;

        let manifest_path = self.root.join(PROJECT_MANIFEST_FILENAME);
        let manifest_json = document.manifest.serialize()?;
        write_utf8_lf(&manifest_path, &manifest_json)?;

        let entry_rel = validate_project_relative_path(&document.manifest.entry_scene)?;
        let scene_path = self.root.join(entry_rel);
        let scene_json = document.to_json()?;
        write_utf8_lf(&scene_path, &scene_json)?;

        for attachments in document.scripts.values() {
            for attachment in attachments {
                if attachment.script_id.starts_with("scripts/") {
                    let rel = validate_project_relative_path(&attachment.script_id)?;
                    let script_path = self.root.join(rel);
                    write_utf8_lf(&script_path, &attachment.source)?;
                }
            }
        }
        Ok(())
    }

    /// Saves live scene edits only when existing managed script files still
    /// match the loaded document, using the ordinary save's LF normalization.
    ///
    /// Preflight all script targets before the first project write. Missing
    /// files retain the existing embedded-source fallback. This prevents an
    /// observed external edit from being overwritten, not concurrent changes
    /// between preflight and write or a general filesystem transaction.
    pub(crate) fn save_live_scene(&self) -> EngineResult<()> {
        let document = self.session.document();
        document.validate()?;
        for attachments in document.scripts.values() {
            for attachment in attachments {
                if !attachment.script_id.starts_with("scripts/") {
                    continue;
                }
                let rel = validate_project_relative_path(&attachment.script_id)?;
                let path = self.root.join(rel);
                match fs::symlink_metadata(&path) {
                    Ok(metadata) if !metadata.is_file() => {
                        return Err(EngineError::Io(format!(
                            "live scene save blocked: managed script '{}' is not a regular file",
                            attachment.script_id
                        )));
                    }
                    Ok(_) => {
                        let disk_source = read_utf8(&path)?;
                        if disk_source.replace("\r\n", "\n")
                            != attachment.source.replace("\r\n", "\n")
                        {
                            return Err(EngineError::InvalidArgument(format!(
                                "live scene save blocked: managed script '{}' differs from the loaded document; resolve the external edit and unsaved scene changes before reopening",
                                attachment.script_id
                            )));
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => {
                        return Err(EngineError::Io(format!(
                            "live scene save blocked: could not inspect managed script '{}': {err}",
                            attachment.script_id
                        )));
                    }
                }
            }
        }
        self.save()
    }

    /// Executes `batch` atomically, registers any newly attached script paths under `scripts/`,
    /// and saves the updated project back to disk.
    pub fn execute_batch_and_save(
        &mut self,
        batch: &AiStudioCommandBatch,
    ) -> EngineResult<AiStudioBatchReceipt> {
        let receipt = self.session.execute_batch(batch)?;
        let mut scripts_to_register = Vec::new();
        for attachments in self.session.document().scripts.values() {
            for attachment in attachments {
                if attachment.script_id.starts_with("scripts/")
                    && validate_project_relative_path(&attachment.script_id).is_ok()
                {
                    scripts_to_register.push(attachment.script_id.clone());
                }
            }
        }
        for script_id in scripts_to_register {
            self.session.register_script_path(&script_id)?;
        }
        self.save()?;
        Ok(receipt)
    }

    /// Returns the project root directory path.
    #[inline]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns a read-only reference to the active [`AiStudioSession`].
    #[inline]
    pub const fn session(&self) -> &AiStudioSession {
        &self.session
    }

    /// Returns a mutable reference to the active [`AiStudioSession`].
    #[inline]
    pub fn session_mut(&mut self) -> &mut AiStudioSession {
        &mut self.session
    }

    /// Exports this project into an isolated `pp-cook` input directory containing
    /// `assets/`, `scripts/`, and `scene.blueprint.json` (exact v1 blueprint wire format).
    pub fn stage_for_cook(&self, staging_dir: impl AsRef<Path>) -> EngineResult<CookStagingReport> {
        let dest = staging_dir.as_ref();
        let document = self.session.document();
        document.validate()?;

        if let Ok(canon_root) = self.root.canonicalize()
            && let Some(resolved_dest) = resolve_path_for_containment(dest)
            && resolved_dest.starts_with(&canon_root)
        {
            return Err(EngineError::InvalidArgument(
                "staging directory must not lie inside the project root".to_owned(),
            ));
        }
        if dest.exists() {
            let mut entries = fs::read_dir(dest).map_err(|err| {
                EngineError::Io(format!(
                    "failed to inspect staging directory '{}': {err}",
                    dest.display()
                ))
            })?;
            if entries.next().is_some() {
                return Err(EngineError::InvalidArgument(format!(
                    "staging directory '{}' must be empty or non-existent",
                    dest.display()
                )));
            }
        }

        let assets_dst = dest.join("assets");
        let scripts_dst = dest.join("scripts");
        fs::create_dir_all(&assets_dst).map_err(|err| {
            EngineError::Io(format!("failed to create staging assets dir: {err}"))
        })?;
        fs::create_dir_all(&scripts_dst).map_err(|err| {
            EngineError::Io(format!("failed to create staging scripts dir: {err}"))
        })?;

        let blueprint_json = document.blueprint.serialize()?;
        write_utf8_lf(&dest.join("scene.blueprint.json"), &blueprint_json)?;

        let mut assets_copied = 0usize;
        let assets_src = self.root.join("assets");
        if assets_src.is_dir() {
            assets_copied = copy_regular_tree(&assets_src, &assets_dst)?;
        }

        let mut scripts_written = 0usize;
        let scripts_src = self.root.join("scripts");
        if scripts_src.is_dir() {
            scripts_written = copy_regular_tree(&scripts_src, &scripts_dst)?;
        }

        for attachments in document.scripts.values() {
            for attachment in attachments {
                if attachment.script_id.starts_with("scripts/") {
                    let rel = validate_project_relative_path(&attachment.script_id)?;
                    let target = dest.join(rel);
                    if !target.exists() {
                        scripts_written = scripts_written.saturating_add(1);
                    }
                    write_utf8_lf(&target, &attachment.source)?;
                }
            }
        }

        let mut worlds_copied = 0usize;
        let worlds_src = self.root.join("worlds");
        if worlds_src.is_dir() {
            let worlds_dst = dest.join("worlds");
            fs::create_dir_all(&worlds_dst).map_err(|err| {
                EngineError::Io(format!("failed to create staging worlds dir: {err}"))
            })?;
            worlds_copied = copy_regular_tree(&worlds_src, &worlds_dst)?;
        }

        // Also stage top-level `*.world-chunks.json` authoring tables when present.
        let root_entries = fs::read_dir(&self.root).map_err(|err| {
            EngineError::Io(format!(
                "failed to read project root '{}': {err}",
                self.root.display()
            ))
        })?;
        for entry_res in root_entries {
            let entry = entry_res
                .map_err(|err| EngineError::Io(format!("failed to read root entry: {err}")))?;
            let path = entry.path();
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !file_name
                .to_ascii_lowercase()
                .ends_with(".world-chunks.json")
            {
                continue;
            }
            let meta = fs::symlink_metadata(&path).map_err(|err| {
                EngineError::Io(format!("failed to stat '{}': {err}", path.display()))
            })?;
            if meta.file_type().is_symlink() {
                return Err(EngineError::InvalidArgument(format!(
                    "symlinks are not allowed in project staging: '{}'",
                    path.display()
                )));
            }
            if meta.is_file() {
                let _ = fs::copy(&path, dest.join(file_name)).map_err(|err| {
                    EngineError::Io(format!(
                        "failed to copy world chunk table '{}': {err}",
                        path.display()
                    ))
                })?;
                worlds_copied = worlds_copied.saturating_add(1);
            }
        }

        Ok(CookStagingReport {
            staging_dir: dest.display().to_string(),
            assets_copied,
            scripts_written,
            worlds_copied,
            blueprint_entities: document.blueprint.entities.len(),
        })
    }
}

fn resolve_path_for_containment(path: &Path) -> Option<PathBuf> {
    if let Ok(canon) = path.canonicalize() {
        return Some(canon);
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    let mut existing = abs.as_path();
    let mut suffix = Vec::new();
    while !existing.exists() {
        let name = existing.file_name();
        if let Some(part) = name {
            suffix.push(part.to_os_string());
        } else if matches!(
            existing.components().next_back(),
            Some(Component::ParentDir)
        ) {
            suffix.push(std::ffi::OsString::from(".."));
        } else if !matches!(existing.components().next_back(), Some(Component::CurDir)) {
            break;
        }
        existing = existing.parent()?;
    }
    let mut resolved = existing.canonicalize().ok()?;
    for component in suffix.into_iter().rev() {
        if component == ".." {
            let _ = resolved.pop();
        } else if component != "." {
            resolved.push(component);
        }
    }
    Some(resolved)
}

fn copy_regular_tree(src_root: &Path, dst_root: &Path) -> EngineResult<usize> {
    let mut copied = 0usize;
    let mut stack = vec![src_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|err| {
            EngineError::Io(format!(
                "failed to read directory '{}': {err}",
                dir.display()
            ))
        })?;
        for entry_res in entries {
            let entry = entry_res
                .map_err(|err| EngineError::Io(format!("failed to read dir entry: {err}")))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|err| {
                EngineError::Io(format!("failed to stat '{}': {err}", path.display()))
            })?;
            if meta.file_type().is_symlink() {
                return Err(EngineError::InvalidArgument(format!(
                    "symlinks are not allowed in project staging: '{}'",
                    path.display()
                )));
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let rel = path.strip_prefix(src_root).map_err(|err| {
                    EngineError::Internal(format!(
                        "strip_prefix failed for '{}': {err}",
                        path.display()
                    ))
                })?;
                let target = dst_root.join(rel);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|err| {
                        EngineError::Io(format!(
                            "failed to create directory '{}': {err}",
                            parent.display()
                        ))
                    })?;
                }
                let _ = fs::copy(&path, &target).map_err(|err| {
                    EngineError::Io(format!(
                        "failed to copy '{}' to '{}': {err}",
                        path.display(),
                        target.display()
                    ))
                })?;
                copied = copied.saturating_add(1);
            }
        }
    }
    Ok(copied)
}

fn read_utf8(path: &Path) -> EngineResult<String> {
    fs::read_to_string(path)
        .map_err(|err| EngineError::Io(format!("failed to read '{}': {err}", path.display())))
}

fn write_utf8_lf(path: &Path, content: &str) -> EngineResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            EngineError::Io(format!(
                "failed to create directory '{}': {err}",
                parent.display()
            ))
        })?;
    }
    let normalized = content.replace("\r\n", "\n");
    fs::write(path, normalized)
        .map_err(|err| EngineError::Io(format!("failed to write '{}': {err}", path.display())))
}
