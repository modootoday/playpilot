//! Disk-backed PlayPilot project lifecycle (`scaffold`, `open`, `save`, and atomic batch apply).

use std::fs;
use std::path::{Component, Path, PathBuf};

use pp_base::{EngineError, EngineResult};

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
