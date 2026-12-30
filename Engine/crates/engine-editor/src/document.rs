use engine_core::{EntityId, SceneId, ScriptId};
use engine_play::{
    ApplyRuntimeChangesTransaction, MapChangeStore, RuntimeChangeSet, RuntimeChangeTarget,
    RuntimeValue,
};
use engine_project::{Project, ProjectError, VirtualDirectory};
use engine_world::{
    EntitySnapshot, LocalTransform, PartAttributes, Primitive, RecoverySource, SceneDiagnostic,
    SceneDocument, SceneEdit, SceneError, SceneLoad, SceneWorld, ScriptComponent, ScriptReference,
    UndoStack, WorldError, load_scene_recovering, load_scene_recovering_for_editing,
    save_scene_atomic,
};
use num_traits::ToPrimitive as _;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use thiserror::Error;

mod effects;
mod scene_files;

#[derive(Debug, Error)]
pub enum AuthoringError {
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(transparent)]
    Scene(#[from] SceneError),
    #[error(transparent)]
    World(#[from] WorldError),
    #[error("authoring document is read-only")]
    ReadOnly,
    #[error("runtime changes could not be applied: {0}")]
    RuntimeChanges(String),
    #[error("scene I/O failed at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("scene path must stay inside the project scenes folder")]
    UnsafeScenePath,
    #[error("scene file operation failed: {0}")]
    SceneFileOperation(String),
}

/// One source scene and its centralized, checkpoint-aware edit history.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "project access, scene recovery, and unsaved script links are independent states"
)]
pub struct AuthoringDocument {
    project: Project,
    scene_path: PathBuf,
    scene_id: SceneId,
    scene_name: String,
    scene_startup_scripts: Vec<ScriptReference>,
    world: SceneWorld,
    undo: UndoStack,
    selected: Option<EntityId>,
    read_only: bool,
    project_read_only: bool,
    recovered_from_backup: bool,
    scene_diagnostics: Vec<SceneDiagnostic>,
    removed_scripts: BTreeSet<ScriptId>,
    script_links_modified: bool,
    checksum_refresh_pending: bool,
}

impl AuthoringDocument {
    /// Opens the project's start scene, including backup recovery when required.
    ///
    /// # Errors
    ///
    /// Returns an error when project paths, scene recovery, migration, or world construction fails.
    pub fn open(project: Project, read_only: bool) -> Result<Self, AuthoringError> {
        if let Some(relative) = project.descriptor().start_scene.clone() {
            return Self::open_scene(project, relative, read_only);
        }
        let scene_path = project.start_scene_path()?;
        let loaded = if scene_path.is_file() {
            Some(load_scene_recovering_for_editing(&scene_path)?)
        } else {
            None
        };
        Self::from_scene(project, scene_path, read_only, loaded)
    }

    /// Opens an existing `.scene` or legacy `.rscene` relative to the project's scenes folder.
    /// Backup recovery and scene environment settings are loaded with the objects.
    ///
    /// # Errors
    /// Returns an error for paths outside the scenes folder, unsupported extensions,
    /// missing files, invalid scene data, or failed world construction.
    pub fn open_scene(
        project: Project,
        relative_path: impl AsRef<Path>,
        read_only: bool,
    ) -> Result<Self, AuthoringError> {
        let relative_path = relative_path.as_ref();
        if relative_path.is_absolute()
            || relative_path.components().any(|part| {
                !matches!(
                    part,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )
            })
            || !relative_path
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|value| {
                    value.eq_ignore_ascii_case("scene") || value.eq_ignore_ascii_case("rscene")
                })
        {
            return Err(AuthoringError::UnsafeScenePath);
        }
        let scenes = project.directory(VirtualDirectory::Scenes)?;
        let scene_path = scenes.join(relative_path);
        let canonical = |path: &Path| {
            path.canonicalize().map_err(|source| AuthoringError::Io {
                path: path.to_path_buf(),
                source,
            })
        };
        if !canonical(&scene_path)?.starts_with(canonical(&scenes)?) {
            return Err(AuthoringError::UnsafeScenePath);
        }
        let loaded = load_scene_recovering_for_editing(&scene_path)?;
        Self::from_scene(project, scene_path, read_only, Some(loaded))
    }

    /// Loads another scene, saving local edits before replacing the current document.
    /// Selection and undo history belong to the newly loaded scene.
    ///
    /// # Errors
    /// Returns an error without replacing the current document if loading or saving fails.
    pub fn switch_scene(&mut self, relative_path: impl AsRef<Path>) -> Result<(), AuthoringError> {
        let next = Self::open_scene(self.project.clone(), relative_path, self.project_read_only)?;
        let same_file = self.scene_path.canonicalize().is_ok_and(|current| {
            next.scene_path
                .canonicalize()
                .is_ok_and(|path| path == current)
        });
        if next.scene_path == self.scene_path || same_file {
            return Ok(());
        }
        if self.is_modified() {
            self.save()?;
        }
        *self = next;
        Ok(())
    }

    fn from_scene(
        project: Project,
        scene_path: PathBuf,
        read_only: bool,
        loaded: Option<SceneLoad>,
    ) -> Result<Self, AuthoringError> {
        let (
            document,
            recovery_read_only,
            recovered_from_backup,
            mut scene_diagnostics,
            checksum_refresh_pending,
        ) = if let Some(loaded) = loaded {
            let checksum_refresh_pending = loaded.needs_checksum_refresh();
            (
                loaded.document,
                loaded.read_only,
                loaded.source == RecoverySource::Backup,
                loaded.diagnostics,
                checksum_refresh_pending,
            )
        } else {
            (SceneDocument::new("Main"), false, false, Vec::new(), false)
        };
        let mut world = document.create_world()?;
        scene_diagnostics.extend(effects::refresh_sources(&mut world, project.root()));
        let mut undo = UndoStack::new();
        undo.mark_saved();
        Ok(Self {
            project,
            scene_path,
            scene_id: document.id,
            scene_name: document.name,
            scene_startup_scripts: document.startup_scripts,
            world,
            undo,
            selected: None,
            read_only: read_only || recovery_read_only,
            project_read_only: read_only,
            recovered_from_backup,
            scene_diagnostics,
            removed_scripts: BTreeSet::new(),
            script_links_modified: false,
            checksum_refresh_pending,
        })
    }

    /// Applies an undoable scene environment edit.
    /// # Errors
    /// Returns an error for read-only documents or invalid environment settings.
    pub fn set_environment(
        &mut self,
        value: engine_world::SceneEnvironment,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.environment().clone();
        if before != value {
            self.undo.execute(
                &mut self.world,
                SceneEdit::Environment {
                    before,
                    after: value,
                },
            )?;
        }
        Ok(())
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Returns the project for metadata edits when the document is writable.
    /// # Errors
    /// Returns `AuthoringError::ReadOnly` when the document is read-only.
    pub fn project_mut(&mut self) -> Result<&mut Project, AuthoringError> {
        if self.read_only {
            return Err(AuthoringError::ReadOnly);
        }
        Ok(&mut self.project)
    }

    pub fn scene_path(&self) -> &Path {
        &self.scene_path
    }

    pub fn world(&self) -> &SceneWorld {
        &self.world
    }

    /// Apply one validated undoable batch from an authoring integration.
    /// # Errors
    /// Rejects read-only documents or invalid world commands without partial edits.
    pub fn edit_transaction(
        &mut self,
        label: &str,
        edits: Vec<SceneEdit>,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        self.undo.execute(
            &mut self.world,
            SceneEdit::Transaction {
                label: label.into(),
                edits,
            },
        )?;
        Ok(())
    }

    pub fn selected(&self) -> Option<EntityId> {
        self.selected
    }

    pub fn scene_startup_scripts(&self) -> &[ScriptReference] {
        &self.scene_startup_scripts
    }

    /// # Errors
    /// Returns `AuthoringError::ReadOnly` when the document is read-only.
    pub fn set_scene_startup_scripts(
        &mut self,
        scripts: Vec<ScriptReference>,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        self.script_links_modified |= self.scene_startup_scripts != scripts;
        self.scene_startup_scripts = scripts;
        Ok(())
    }

    pub fn select(&mut self, entity: Option<EntityId>) {
        self.selected = entity.filter(|value| self.world.contains(*value));
    }

    pub const fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn scene_diagnostics(&self) -> &[SceneDiagnostic] {
        &self.scene_diagnostics
    }

    pub const fn recovered_from_backup(&self) -> bool {
        self.recovered_from_backup
    }

    pub fn is_modified(&self) -> bool {
        self.undo.is_modified() || self.script_links_modified || self.needs_checksum_refresh()
    }

    /// Whether saving is needed to refresh a valid externally edited scene's checksum.
    /// Read-only projects leave the source file untouched and can still snapshot it.
    pub const fn needs_checksum_refresh(&self) -> bool {
        self.checksum_refresh_pending && !self.read_only
    }

    /// Removes links to deleted source assets, including links restored by later undo/redo.
    /// Unrelated scene edits and their history remain available.
    ///
    /// # Errors
    /// Returns an error for read-only access or invalid world data.
    pub fn remove_script_links(&mut self, ids: &BTreeSet<ScriptId>) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        self.removed_scripts.extend(ids);
        self.prune_removed_script_links()
    }

    fn prune_removed_script_links(&mut self) -> Result<(), AuthoringError> {
        if self.removed_scripts.is_empty() {
            return Ok(());
        }
        let mut commands = Vec::new();
        for entity in self.entity_snapshots()? {
            let mut scripts = entity.scripts;
            let before = scripts.len();
            scripts.retain(|script| !self.removed_scripts.contains(&script.script_id));
            if scripts.len() != before {
                commands.push(engine_world::WorldCommand::SetScripts {
                    entity: entity.id,
                    value: scripts,
                });
            }
        }
        self.world.apply_commands(&commands)?;
        let before = self.scene_startup_scripts.len();
        self.scene_startup_scripts
            .retain(|script| !self.removed_scripts.contains(&script.asset_id));
        self.script_links_modified |=
            !commands.is_empty() || before != self.scene_startup_scripts.len();
        Ok(())
    }

    /// Returns stable snapshots for all entities.
    ///
    /// # Errors
    ///
    /// Returns an error when an entity cannot be snapshotted consistently.
    pub fn entity_snapshots(&self) -> Result<Vec<EntitySnapshot>, AuthoringError> {
        self.world
            .entity_ids()
            .map(|id| self.world.snapshot(id).map_err(AuthoringError::from))
            .collect()
    }

    /// Builds an isolated cosmetic preview world with the same source assets.
    /// Gameplay systems and scripts do not run in this world.
    /// # Errors
    /// Returns an error if the current authored scene cannot be copied safely.
    pub fn effect_preview_world(&self) -> Result<SceneWorld, AuthoringError> {
        let scene = SceneDocument::from_world(self.scene_id, &self.scene_name, &self.world)?;
        let mut world = scene.create_world()?;
        let _ = effects::refresh_sources(&mut world, self.project.root());
        Ok(world)
    }

    /// Creates a primitive through the centralized undo stack.
    ///
    /// # Errors
    ///
    /// Returns an error for a read-only document, invalid primitive, or failed world edit.
    pub fn add_primitive(
        &mut self,
        name: impl Into<String>,
        primitive: Primitive,
        parent: Option<EntityId>,
    ) -> Result<EntityId, AuthoringError> {
        self.ensure_writable()?;
        primitive
            .validate()
            .map_err(|error| WorldError::InvalidPrimitive {
                entity: EntityId::new(),
                message: error.to_string(),
            })?;
        let snapshot = EntitySnapshot {
            name: Some(name.into()),
            primitive: Some(primitive),
            parent,
            ..EntitySnapshot::default()
        };
        let id = snapshot.id;
        self.undo
            .execute(&mut self.world, SceneEdit::Create { snapshot })?;
        self.selected = Some(id);
        Ok(id)
    }

    /// Creates a model instance through the centralized undo stack.
    ///
    /// # Errors
    ///
    /// Returns an error for a read-only document or failed world edit.
    pub fn add_model(
        &mut self,
        name: impl Into<String>,
        asset: engine_core::AssetId,
        parent: Option<EntityId>,
        local_transform: LocalTransform,
    ) -> Result<EntityId, AuthoringError> {
        self.ensure_writable()?;
        let snapshot = EntitySnapshot {
            name: Some(name.into()),
            mesh: Some(engine_world::Mesh { asset }),
            parent,
            local_transform,
            ..EntitySnapshot::default()
        };
        let id = snapshot.id;
        self.undo
            .execute(&mut self.world, SceneEdit::Create { snapshot })?;
        self.selected = Some(id);
        Ok(id)
    }

    /// Updates one local transform through the centralized undo stack.
    ///
    /// # Errors
    ///
    /// Returns an error for a read-only document, unknown entity, or invalid edit.
    pub fn set_transform(
        &mut self,
        entity: EntityId,
        after: LocalTransform,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.local_transform(entity)?;
        self.undo.execute(
            &mut self.world,
            SceneEdit::Transform {
                entity,
                before,
                after,
            },
        )?;
        Ok(())
    }

    /// Applies a transient transform during an interactive drag without adding history.
    /// The caller must finish with [`Self::commit_transform_drag`] or restore `before`.
    ///
    /// # Errors
    ///
    /// Returns an error for read-only state, an unknown entity, or an invalid transform.
    pub fn preview_transform(
        &mut self,
        entity: EntityId,
        after: LocalTransform,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        self.world
            .apply_commands(&[engine_world::WorldCommand::SetLocalTransform {
                entity,
                value: after,
            }])?;
        self.world.propagate_transforms();
        Ok(())
    }

    /// Applies a validated interactive effect preview; finish by recording a `SceneEdit` with the drag's original value.
    /// # Errors
    /// Rejects read-only documents, absent entities and invalid effect configuration.
    pub fn preview_effect(
        &mut self,
        entity: EntityId,
        effect: engine_world::effects::EffectComponent,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        self.world
            .apply_commands(&[engine_world::WorldCommand::SetEffect {
                entity,
                value: Some(Box::new(effect)),
            }])?;
        Ok(())
    }

    /// Records one complete interactive transform drag as exactly one undo entry.
    ///
    /// # Errors
    ///
    /// Returns an error for read-only state, an unknown entity, or an invalid transaction.
    pub fn commit_transform_drag(
        &mut self,
        entity: EntityId,
        before: LocalTransform,
        after: LocalTransform,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        if before == after {
            return Ok(());
        }
        self.undo.execute(
            &mut self.world,
            SceneEdit::Transaction {
                label: "Transform gizmo drag".to_owned(),
                edits: vec![SceneEdit::Transform {
                    entity,
                    before,
                    after,
                }],
            },
        )?;
        Ok(())
    }

    /// Updates one primitive through the centralized undo stack.
    ///
    /// # Errors
    ///
    /// Returns an error for a read-only document, unknown entity, or invalid primitive edit.
    pub fn set_primitive(
        &mut self,
        entity: EntityId,
        after: Primitive,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.snapshot(entity)?.primitive;
        self.undo.execute(
            &mut self.world,
            SceneEdit::Primitive {
                entity,
                before,
                after: Some(after),
            },
        )?;
        Ok(())
    }

    /// # Errors
    /// Returns an error for read-only state or an invalid parent or transform.
    pub fn add_camera_or_light(
        &mut self,
        camera: bool,
        transform: LocalTransform,
        parent: Option<EntityId>,
    ) -> Result<EntityId, AuthoringError> {
        self.ensure_writable()?;
        let snapshot = EntitySnapshot {
            name: Some(if camera { "Camera" } else { "Light" }.into()),
            local_transform: transform,
            camera: camera.then(engine_world::Camera::default),
            light: (!camera).then(engine_world::Light::default),
            parent,
            ..EntitySnapshot::default()
        };
        let id = snapshot.id;
        self.undo
            .execute(&mut self.world, SceneEdit::Create { snapshot })?;
        self.selected = Some(id);
        Ok(id)
    }

    /// Creates an organizational folder in the scene hierarchy.
    /// # Errors
    /// Returns an error for read-only state or an invalid parent.
    pub fn add_folder(&mut self, parent: Option<EntityId>) -> Result<EntityId, AuthoringError> {
        self.ensure_writable()?;
        let snapshot = EntitySnapshot {
            name: Some("New Folder".into()),
            folder: true,
            parent,
            ..EntitySnapshot::default()
        };
        let id = snapshot.id;
        self.undo
            .execute(&mut self.world, SceneEdit::Create { snapshot })?;
        self.selected = Some(id);
        Ok(id)
    }

    /// Moves an entity within the scene hierarchy as one undoable edit.
    /// # Errors
    /// Returns an error for read-only state, absent entities, or an invalid hierarchy.
    pub fn reparent(
        &mut self,
        entity: EntityId,
        parent: Option<EntityId>,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.parent(entity)?;
        if before != parent {
            self.undo.execute(
                &mut self.world,
                SceneEdit::Reparent {
                    entity,
                    before,
                    after: parent,
                },
            )?;
        }
        Ok(())
    }

    /// # Errors
    /// Returns an error for read-only state or an absent entity.
    pub fn set_camera(
        &mut self,
        entity: EntityId,
        after: engine_world::Camera,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.camera(entity)?;
        self.undo.execute(
            &mut self.world,
            SceneEdit::Camera {
                entity,
                before,
                after: Some(after),
            },
        )?;
        Ok(())
    }

    /// # Errors
    /// Returns an error for read-only state or an absent entity.
    pub fn set_light(
        &mut self,
        entity: EntityId,
        after: engine_world::Light,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.light(entity)?;
        self.undo.execute(
            &mut self.world,
            SceneEdit::Light {
                entity,
                before,
                after: Some(after),
            },
        )?;
        Ok(())
    }

    /// Replaces an entity's effect as one validated, undoable authoring edit.
    /// Preview simulation is intentionally kept outside the saved document.
    ///
    /// # Errors
    /// Returns an error for read-only documents, missing entities, or invalid effects.
    pub fn set_effect(
        &mut self,
        entity: EntityId,
        after: Option<engine_world::effects::EffectComponent>,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.snapshot(entity)?.effect;
        if before != after {
            self.undo.execute(
                &mut self.world,
                SceneEdit::Effect {
                    entity,
                    before,
                    after,
                },
            )?;
        }
        Ok(())
    }

    /// Reassigns the shared material source without disturbing surface overrides.
    /// # Errors
    /// Returns an error for a read-only document or missing entity.
    pub fn set_material(
        &mut self,
        entity: EntityId,
        after: Option<engine_core::AssetId>,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.material(entity)?.map(|material| material.asset);
        if before != after {
            self.undo.execute(
                &mut self.world,
                SceneEdit::Material {
                    entity,
                    before,
                    after,
                },
            )?;
        }
        Ok(())
    }

    /// Edits the persistent composite timeline and audio cues as one transaction.
    /// # Errors
    /// Returns an error for a read-only document, invalid timeline or missing entity.
    pub fn set_effect_group(
        &mut self,
        entity: EntityId,
        after: Option<engine_world::effects::EffectGroup>,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.snapshot(entity)?.effect_group;
        if before != after {
            self.undo.execute(
                &mut self.world,
                SceneEdit::EffectGroup {
                    entity,
                    before,
                    after,
                },
            )?;
        }
        Ok(())
    }

    /// Instantiates an effect asset as a selectable group of timed child entities.
    /// All children are created or removed together by undo/redo.
    ///
    /// # Errors
    /// Rejects invalid assets, read-only documents, and invalid parent references.
    pub fn add_effect_asset(
        &mut self,
        asset: &engine_world::effects::EffectAsset,
        parent: Option<EntityId>,
    ) -> Result<EntityId, AuthoringError> {
        self.ensure_writable()?;
        asset
            .validate()
            .map_err(AuthoringError::SceneFileOperation)?;
        if asset
            .sound_cues
            .iter()
            .any(|cue| cue.asset == engine_world::effects::explosion_sound_asset())
        {
            engine_assets::install_builtin_effect_resources(self.project.root())
                .map_err(|error| AuthoringError::SceneFileOperation(error.to_string()))?;
        }
        let children = asset.instances_with_ids(None);
        let group = EntitySnapshot {
            name: Some(asset.name.clone()),
            parent,
            effect_group: Some(
                engine_world::effects::EffectGroup::from_asset_with_children(
                    asset
                        .effects
                        .iter()
                        .find_map(|effect| effect.source.as_ref().map(|source| source.asset)),
                    asset,
                    &children,
                ),
            ),
            ..EntitySnapshot::default()
        };
        let id = group.id;
        let mut edits = vec![SceneEdit::Create { snapshot: group }];
        for mut snapshot in children {
            snapshot.parent = Some(id);
            edits.push(SceneEdit::Create { snapshot });
        }
        self.undo.execute(
            &mut self.world,
            SceneEdit::Transaction {
                label: format!("Instantiate {}", asset.name),
                edits,
            },
        )?;
        self.selected = Some(id);
        Ok(id)
    }

    /// Adds one effect entity through the usual hierarchy and undo workflow.
    /// # Errors
    /// Returns an error for read-only access or an invalid effect or parent.
    pub fn add_effect(
        &mut self,
        kind: engine_world::effects::EffectKind,
        parent: Option<EntityId>,
    ) -> Result<EntityId, AuthoringError> {
        self.ensure_writable()?;
        let snapshot = EntitySnapshot {
            name: Some(kind.name().into()),
            effect: Some(engine_world::effects::EffectComponent::new(kind)),
            parent,
            ..EntitySnapshot::default()
        };
        let id = snapshot.id;
        self.undo
            .execute(&mut self.world, SceneEdit::Create { snapshot })?;
        self.selected = Some(id);
        Ok(id)
    }

    /// # Errors
    /// Returns an error for read-only state or an absent entity.
    pub fn set_textures(
        &mut self,
        entity: EntityId,
        after: Option<engine_world::SurfaceTextures>,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.surface_textures(entity)?;
        if before != after {
            self.undo.execute(
                &mut self.world,
                SceneEdit::Textures {
                    entity,
                    before,
                    after,
                },
            )?;
        }
        Ok(())
    }

    /// Change only the built-in surface, preserving maps and child overrides.
    ///
    /// # Errors
    /// Rejects read-only documents and targets without renderable geometry.
    pub fn set_texture_preset(
        &mut self,
        entity: EntityId,
        preset: engine_world::TexturePreset,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        if self.world.mesh(entity)?.is_none() && self.world.primitive(entity)?.is_none() {
            return Err(WorldError::InvalidArgument(
                "Select a mesh or primitive for a texture preset".into(),
            )
            .into());
        }
        let mut textures = self.world.surface_textures(entity)?.unwrap_or_default();
        if textures.preset == preset {
            return Ok(());
        }
        textures.preset = preset;
        self.set_textures(entity, Some(textures))
    }

    /// Creates a Highlight child on a mesh or primitive.
    ///
    /// # Errors
    /// Rejects read-only documents, missing parents and non-renderable parents.
    pub fn add_highlight_child(&mut self, parent: EntityId) -> Result<EntityId, AuthoringError> {
        self.ensure_writable()?;
        let owner = self.world.snapshot(parent)?;
        if owner.mesh.is_none() && owner.primitive.is_none() {
            return Err(WorldError::InvalidArgument(
                "Select a mesh or primitive to add a Highlight child".into(),
            )
            .into());
        }
        let snapshot = EntitySnapshot {
            name: Some("Highlight".into()),
            parent: Some(parent),
            highlight: Some(engine_world::Highlight::default()),
            ..EntitySnapshot::default()
        };
        let id = snapshot.id;
        self.undo
            .execute(&mut self.world, SceneEdit::Create { snapshot })?;
        self.selected = Some(id);
        Ok(id)
    }

    /// Adds a mechanical object using the selected parent as the first endpoint.
    /// # Errors
    /// Rejects missing parents and read-only documents.
    pub fn add_mechanical(
        &mut self,
        kind: engine_world::MechanicalKind,
        parent: Option<EntityId>,
    ) -> Result<EntityId, AuthoringError> {
        self.ensure_writable()?;
        let snapshot = EntitySnapshot {
            name: Some(kind.label()),
            parent,
            mechanical: Some(engine_world::Mechanical::new(kind)),
            ..Default::default()
        };
        let id = snapshot.id;
        self.undo
            .execute(&mut self.world, SceneEdit::Create { snapshot })?;
        self.selected = Some(id);
        Ok(id)
    }

    /// Edits a Mechanical using the authoring undo history.
    ///
    /// # Errors
    /// Rejects invalid properties, missing Mechanicals and read-only documents.
    pub fn set_mechanical(
        &mut self,
        entity: EntityId,
        after: engine_world::Mechanical,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.snapshot(entity)?.mechanical.ok_or_else(|| {
            WorldError::InvalidArgument("Select a mechanical object to edit its settings".into())
        })?;
        if before != after {
            self.undo.execute(
                &mut self.world,
                SceneEdit::Mechanical {
                    entity,
                    before: Some(before),
                    after: Some(after),
                },
            )?;
        }
        Ok(())
    }

    /// Edits a Highlight using the authoring undo history.
    ///
    /// # Errors
    /// Rejects invalid properties, missing Highlights and read-only documents.
    pub fn set_highlight(
        &mut self,
        entity: EntityId,
        after: engine_world::Highlight,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.snapshot(entity)?.highlight.ok_or_else(|| {
            WorldError::InvalidArgument("Select a Highlight to edit its appearance".into())
        })?;
        if before != after {
            self.undo.execute(
                &mut self.world,
                SceneEdit::Highlight {
                    entity,
                    before: Some(before),
                    after: Some(after),
                },
            )?;
        }
        Ok(())
    }

    /// Adds an isolated height map without migrating the parent's material.
    ///
    /// # Errors
    /// Returns an error for a read-only document, an invalid parent or a failed spawn.
    pub fn add_displacement_child(&mut self, parent: EntityId) -> Result<EntityId, AuthoringError> {
        self.ensure_writable()?;
        let owner = self.world.snapshot(parent)?;
        if owner.mesh.is_none() && owner.primitive.is_none() {
            return Err(WorldError::InvalidArgument("Select a mesh or primitive".into()).into());
        }
        let snapshot = EntitySnapshot {
            name: Some("Displacement Map".into()),
            parent: Some(parent),
            textures: Some(engine_world::SurfaceTextures {
                displacement_only: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let id = snapshot.id;
        self.undo
            .execute(&mut self.world, SceneEdit::Create { snapshot })?;
        self.selected = Some(id);
        Ok(id)
    }

    /// Creates a Material or Texture child attached to a renderable object.
    ///
    /// # Errors
    /// Rejects read-only documents, missing parents and non-renderable parents.
    pub fn add_surface_child(
        &mut self,
        parent: EntityId,
        image_texture: bool,
    ) -> Result<EntityId, AuthoringError> {
        self.ensure_writable()?;
        let name = if image_texture { "Texture" } else { "Material" };
        let owner = self.world.snapshot(parent)?;
        if owner.mesh.is_none() && owner.primitive.is_none() {
            return Err(WorldError::InvalidArgument(format!(
                "Select a mesh or primitive to add a {name} child"
            ))
            .into());
        }
        // Expose legacy direct settings in the new inspector without duplicating
        // their effect. Undo restores both the original owner and its components.
        let mut edits = Vec::new();
        let mut remaining = owner.textures.clone().unwrap_or_default();
        let mut surface = engine_world::SurfaceTextures::default();
        if image_texture {
            surface.image_texture = Some(remaining.image_texture.take().unwrap_or_default());
        } else {
            std::mem::swap(&mut remaining, &mut surface);
            remaining.image_texture = surface.image_texture.take();
            remaining.preset = std::mem::take(&mut surface.preset);
            if let Some(material) = owner.material {
                surface.material = surface.material.or(Some(material.asset));
                edits.push(SceneEdit::Material {
                    entity: parent,
                    before: Some(material.asset),
                    after: None,
                });
            }
        }
        if owner.textures.as_ref().is_some_and(|old| old != &remaining) {
            edits.push(SceneEdit::Textures {
                entity: parent,
                before: owner.textures,
                after: (remaining != engine_world::SurfaceTextures::default()).then_some(remaining),
            });
        }
        let snapshot = EntitySnapshot {
            name: Some(name.into()),
            parent: Some(parent),
            textures: Some(surface),
            ..EntitySnapshot::default()
        };
        let id = snapshot.id;
        edits.push(SceneEdit::Create { snapshot });
        self.edit_transaction("Add surface child", edits)?;
        self.selected = Some(id);
        Ok(id)
    }

    /// # Errors
    /// Rejects read-only documents and missing entities.
    pub fn set_part_attributes(
        &mut self,
        entity: EntityId,
        after: PartAttributes,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.part_attributes(entity)?;
        if before != after {
            self.undo.execute(
                &mut self.world,
                SceneEdit::PartAttributes {
                    entity,
                    before,
                    after,
                },
            )?;
        }
        Ok(())
    }

    /// # Errors
    /// Returns an error for read-only state or an absent entity.
    pub fn set_name(&mut self, entity: EntityId, after: String) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.snapshot(entity)?.name;
        self.undo.execute(
            &mut self.world,
            SceneEdit::Transaction {
                label: "Rename entity".into(),
                edits: vec![SceneEdit::Name {
                    entity,
                    before,
                    after: Some(after),
                }],
            },
        )?;
        Ok(())
    }

    /// Captures an object and its descendants in parent-first order.
    /// # Errors
    /// Returns an error if the entity is absent.
    pub fn snapshot_tree(&self, entity: EntityId) -> Result<Vec<EntitySnapshot>, AuthoringError> {
        let snapshots = self.entity_snapshots()?;
        let mut result = vec![self.world.snapshot(entity)?];
        let mut index = 0;
        while index < result.len() {
            let parent = result[index].id;
            result.extend(
                snapshots
                    .iter()
                    .filter(|snapshot| snapshot.parent == Some(parent))
                    .cloned(),
            );
            index += 1;
        }
        Ok(result)
    }

    /// Deletes an object and its descendants as one undoable edit.
    /// # Errors
    /// Returns an error for read-only access or an absent entity.
    pub fn delete_tree(&mut self, entity: EntityId) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let snapshots = self.snapshot_tree(entity)?;
        let mut edits = Vec::new();
        for survivor in self
            .world
            .entity_ids()
            .filter(|id| !snapshots.iter().any(|snapshot| snapshot.id == *id))
        {
            if let Some(before) = self.world.snapshot(survivor)?.effect_group {
                let mut after = before.clone();
                let removed = snapshots.iter().map(|snapshot| snapshot.id).collect();
                after.remove_children(&removed);
                if before != after {
                    edits.push(SceneEdit::EffectGroup {
                        entity: survivor,
                        before: Some(before),
                        after: Some(after),
                    });
                }
            }
        }
        edits.extend(
            snapshots
                .iter()
                .rev()
                .map(|snapshot| SceneEdit::capture_delete(&self.world, snapshot.id))
                .collect::<Result<Vec<_>, _>>()?,
        );
        self.undo.execute(
            &mut self.world,
            SceneEdit::Transaction {
                label: "Delete object tree".into(),
                edits,
            },
        )?;
        if self
            .selected
            .is_some_and(|selected| snapshots.iter().any(|snapshot| snapshot.id == selected))
        {
            self.selected = None;
        }
        Ok(())
    }

    /// Pastes copied objects with fresh IDs and preserved internal parent links.
    /// # Errors
    /// Returns an error for read-only access or invalid hierarchy/component data.
    pub fn paste_tree(
        &mut self,
        snapshots: &[EntitySnapshot],
        parent: Option<EntityId>,
    ) -> Result<Option<EntityId>, AuthoringError> {
        self.ensure_writable()?;
        let ids: BTreeMap<_, _> = snapshots
            .iter()
            .map(|snapshot| (snapshot.id, EntityId::new()))
            .collect();
        let edits = snapshots
            .iter()
            .map(|snapshot| {
                let mut copy = snapshot.clone();
                copy.id = ids[&snapshot.id];
                if let Some(m) = &mut copy.mechanical {
                    m.remap_entities(&ids);
                }
                if let Some(effect) = &mut copy.effect {
                    effect.remap_entities(&ids);
                }
                if let Some(group) = &mut copy.effect_group {
                    group.remap_entities(&ids);
                }
                copy.parent = snapshot
                    .parent
                    .and_then(|id| ids.get(&id).copied())
                    .or(parent);
                SceneEdit::Create { snapshot: copy }
            })
            .collect();
        let root = snapshots.first().map(|snapshot| ids[&snapshot.id]);
        self.undo.execute(
            &mut self.world,
            SceneEdit::Transaction {
                label: "Paste object tree".into(),
                edits,
            },
        )?;
        self.selected = root;
        Ok(root)
    }

    /// Inserts a `.rscene` from the project's `scenes` folder as an additive instance.
    /// # Errors
    /// Returns an error for read-only state, an unsafe path, or invalid scene data.
    pub fn insert_scene(
        &mut self,
        relative_path: impl AsRef<Path>,
        parent: Option<EntityId>,
    ) -> Result<Vec<EntityId>, AuthoringError> {
        self.ensure_writable()?;
        let relative_path = relative_path.as_ref();
        if relative_path.is_absolute()
            || relative_path.components().any(|part| {
                matches!(
                    part,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            return Err(AuthoringError::UnsafeScenePath);
        }
        let scenes = self.project.directory(VirtualDirectory::Scenes)?;
        let path = scenes.join(relative_path);
        let loaded = load_scene_recovering(&path)?;
        let instance = self.world.instantiate_scene(
            &loaded.document,
            engine_world::SceneInstanceId::new(),
            parent,
        )?;
        Ok(instance.entity_map.values().copied().collect())
    }

    /// Replaces the ordered script list as one undoable authoring operation.
    ///
    /// # Errors
    /// Returns an error for read-only access, a missing entity, or invalid script data.
    pub fn set_scripts(
        &mut self,
        entity: EntityId,
        after: Vec<ScriptComponent>,
    ) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let before = self.world.snapshot(entity)?.scripts;
        self.undo.execute(
            &mut self.world,
            SceneEdit::Scripts {
                entity,
                before,
                after,
            },
        )?;
        Ok(())
    }

    /// Reverts the most recent edit.
    ///
    /// # Errors
    ///
    /// Returns an error when the document is read-only or the inverse world edit fails.
    pub fn undo(&mut self) -> Result<bool, AuthoringError> {
        self.ensure_writable()?;
        let changed = self.undo.undo(&mut self.world)?;
        self.prune_removed_script_links()?;
        Ok(changed)
    }

    /// Reapplies the most recently reverted edit.
    ///
    /// # Errors
    ///
    /// Returns an error when the document is read-only or the world edit fails.
    pub fn redo(&mut self) -> Result<bool, AuthoringError> {
        self.ensure_writable()?;
        let changed = self.undo.redo(&mut self.world)?;
        self.prune_removed_script_links()?;
        Ok(changed)
    }

    /// Saves the current scene transactionally and advances the undo checkpoint.
    ///
    /// # Errors
    ///
    /// Returns an error for read-only state, invalid scene data, or failed persistence.
    pub fn save(&mut self) -> Result<(), AuthoringError> {
        self.ensure_writable()?;
        let mut document = SceneDocument::from_world(self.scene_id, &self.scene_name, &self.world)?;
        document
            .startup_scripts
            .clone_from(&self.scene_startup_scripts);
        // Recompute load diagnostics for the saved representation, retaining warnings
        // about opaque components while dropping resolved checksum/recovery warnings.
        let diagnostics = engine_world::load_scene(&document.to_bytes()?)?.diagnostics;
        save_scene_atomic(&self.scene_path, &document)?;
        self.scene_diagnostics = diagnostics;
        self.checksum_refresh_pending = false;
        self.recovered_from_backup = false;
        self.undo.mark_saved();
        self.script_links_modified = false;
        Ok(())
    }

    /// Serializes the current in-memory scene exactly as a play snapshot consumes it.
    ///
    /// # Errors
    ///
    /// Returns an error when the world cannot be converted to a valid scene document.
    pub fn snapshot_bytes(&self) -> Result<Vec<u8>, AuthoringError> {
        let mut document = SceneDocument::from_world(self.scene_id, &self.scene_name, &self.world)?;
        document
            .startup_scripts
            .clone_from(&self.scene_startup_scripts);
        Ok(document.to_bytes()?)
    }

    /// Computes the source-scene hash used to detect play-session authoring conflicts.
    ///
    /// # Errors
    ///
    /// Returns an error when the saved source cannot be read or the in-memory scene cannot be
    /// serialized.
    pub fn source_sha256(&self) -> Result<String, AuthoringError> {
        let bytes = self.snapshot_bytes()?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    /// Applies a reviewed runtime proposal as one centralized, undoable scene transaction.
    ///
    /// Currently the authoring adapter accepts whole-vector `translation`, `rotation`, and
    /// `scale` properties from the `transform.v1` component schema. Unknown schemas/properties
    /// are rejected without mutating the scene.
    ///
    /// # Errors
    ///
    /// Returns an error for read-only state, a changed source hash or property, unsupported
    /// targets/values, or an invalid world transaction.
    pub fn apply_runtime_changes(
        &mut self,
        change_set: &RuntimeChangeSet,
    ) -> Result<usize, AuthoringError> {
        self.ensure_writable()?;
        let source_hash = self.source_sha256()?;
        let mut review_store = MapChangeStore::new(source_hash);
        for change in &change_set.changes {
            review_store.insert(change.target.clone(), self.runtime_value(&change.target)?);
        }
        let mut transaction = ApplyRuntimeChangesTransaction::new(change_set.clone())
            .map_err(|error| AuthoringError::RuntimeChanges(error.to_string()))?;
        transaction
            .apply(&mut review_store)
            .map_err(|error| AuthoringError::RuntimeChanges(error.to_string()))?;

        let mut transforms = BTreeMap::new();
        for change in &change_set.changes {
            let entity = change
                .target
                .entity_id
                .parse::<EntityId>()
                .map_err(|error| AuthoringError::RuntimeChanges(error.to_string()))?;
            let current = self.world.local_transform(entity)?;
            let (_, after) = transforms.entry(entity).or_insert((current, current));
            let value = review_store.get(&change.target).cloned().ok_or_else(|| {
                AuthoringError::RuntimeChanges("reviewed runtime value disappeared".to_owned())
            })?;
            apply_transform_value(after, &change.target, value)?;
        }
        let edits = transforms
            .into_iter()
            .filter_map(|(entity, (before, after))| {
                (before != after).then_some(SceneEdit::Transform {
                    entity,
                    before,
                    after,
                })
            })
            .collect::<Vec<_>>();
        let changed = edits.len();
        if changed > 0 {
            self.undo.execute(
                &mut self.world,
                SceneEdit::Transaction {
                    label: "Apply runtime changes".to_owned(),
                    edits,
                },
            )?;
        }
        Ok(changed)
    }

    fn runtime_value(&self, target: &RuntimeChangeTarget) -> Result<RuntimeValue, AuthoringError> {
        let entity = target
            .entity_id
            .parse::<EntityId>()
            .map_err(|error| AuthoringError::RuntimeChanges(error.to_string()))?;
        if target.component_schema != "transform.v1" {
            return Err(AuthoringError::RuntimeChanges(format!(
                "unsupported component schema {}",
                target.component_schema
            )));
        }
        let transform = self.world.local_transform(entity)?;
        match target.property.as_str() {
            "translation" => Ok(RuntimeValue::Vector3(
                transform.translation.to_array().map(f64::from),
            )),
            "rotation" => Ok(RuntimeValue::Vector4(
                transform.rotation.to_array().map(f64::from),
            )),
            "scale" => Ok(RuntimeValue::Vector3(
                transform.scale.to_array().map(f64::from),
            )),
            property => Err(AuthoringError::RuntimeChanges(format!(
                "unsupported transform property {property}"
            ))),
        }
    }

    fn ensure_writable(&self) -> Result<(), AuthoringError> {
        if self.read_only {
            Err(AuthoringError::ReadOnly)
        } else {
            Ok(())
        }
    }
}

fn apply_transform_value(
    transform: &mut LocalTransform,
    target: &RuntimeChangeTarget,
    value: RuntimeValue,
) -> Result<(), AuthoringError> {
    if target.component_schema != "transform.v1" {
        return Err(AuthoringError::RuntimeChanges(format!(
            "unsupported component schema {}",
            target.component_schema
        )));
    }
    match (target.property.as_str(), value) {
        ("translation", RuntimeValue::Vector3(value)) => {
            transform.translation = glam::Vec3::from_array(f64_vector3_to_f32(value)?);
        }
        ("rotation", RuntimeValue::Vector4(value)) => {
            transform.rotation = glam::Quat::from_array(f64_vector4_to_f32(value)?).normalize();
        }
        ("scale", RuntimeValue::Vector3(value)) => {
            transform.scale = glam::Vec3::from_array(f64_vector3_to_f32(value)?);
        }
        (property, _) => {
            return Err(AuthoringError::RuntimeChanges(format!(
                "invalid value for transform property {property}"
            )));
        }
    }
    Ok(())
}

fn f64_vector3_to_f32(value: [f64; 3]) -> Result<[f32; 3], AuthoringError> {
    Ok([
        finite_f32(value[0])?,
        finite_f32(value[1])?,
        finite_f32(value[2])?,
    ])
}

fn f64_vector4_to_f32(value: [f64; 4]) -> Result<[f32; 4], AuthoringError> {
    Ok([
        finite_f32(value[0])?,
        finite_f32(value[1])?,
        finite_f32(value[2])?,
        finite_f32(value[3])?,
    ])
}

fn finite_f32(value: f64) -> Result<f32, AuthoringError> {
    value
        .is_finite()
        .then(|| value.to_f32())
        .flatten()
        .ok_or_else(|| AuthoringError::RuntimeChanges("non-finite/out-of-range number".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_play::{RuntimeChange, RuntimeChangeTarget};
    use engine_project::ProjectTemplate;
    use glam::Vec3;
    use tempfile::tempdir;

    #[test]
    fn switching_to_externally_edited_scene_keeps_it_writable_and_uses_primary() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("external"),
            "External",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let scenes = project.directory(VirtualDirectory::Scenes).unwrap();
        let mut document = AuthoringDocument::open(project.clone(), false).unwrap();
        document.save().unwrap();
        for (name, has_backup) in [("other.scene", false), ("nested/legacy.rscene", true)] {
            let path = scenes.join(name);
            if has_backup {
                save_scene_atomic(&path, &SceneDocument::new("Old backup")).unwrap();
            }
            save_scene_atomic(&path, &SceneDocument::new("Other")).unwrap();
            let edited = std::fs::read_to_string(&path)
                .unwrap()
                .replace("\"Other\"", "\"External name\"");
            std::fs::write(&path, &edited).unwrap();
            document.switch_scene(name).unwrap();
            assert!(!document.is_read_only(), "{name} must remain editable");
            assert!(
                document
                    .scene_diagnostics()
                    .iter()
                    .any(|item| item.message.contains("checksum mismatch"))
            );
            assert_eq!(
                document.scene_name, "External name",
                "must not load an older backup"
            );
            document.add_folder(None).unwrap();
            document.save().unwrap();
            let backup = engine_platform::AtomicFileService::backup_path(&path);
            assert_eq!(std::fs::read_to_string(backup).unwrap(), edited);
            assert!(!load_scene_recovering(&path).unwrap().read_only);
            document.switch_scene("main.scene").unwrap();
        }
        let future = String::from_utf8(SceneDocument::new("Future").to_bytes().unwrap())
            .unwrap()
            .replace(
                &format!("schema_version: {}", engine_world::CURRENT_SCENE_VERSION),
                &format!(
                    "schema_version: {}",
                    engine_world::CURRENT_SCENE_VERSION + 1
                ),
            );
        std::fs::write(scenes.join("future.scene"), future).unwrap();
        document.switch_scene("future.scene").unwrap();
        assert!(document.is_read_only());
        assert!(!document.scene_diagnostics().is_empty());
        document.switch_scene("main.scene").unwrap();
        assert!(!document.is_read_only());
        assert!(document.scene_diagnostics().is_empty());
    }

    #[test]
    fn stale_checksum_is_pending_until_save_and_play_snapshot_has_fresh_integrity() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("playtest"),
            "Playtest",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project.clone(), false).unwrap();
        document.save().unwrap();
        let path = document.scene_path().to_path_buf();
        let edited = std::fs::read_to_string(&path)
            .unwrap()
            .replace("\"Main\"", "\"Edited for playtest\"");
        std::fs::write(&path, &edited).unwrap();

        let read_only = AuthoringDocument::open(project.clone(), true).unwrap();
        assert!(!read_only.needs_checksum_refresh());
        assert!(!read_only.is_modified());
        assert!(
            !engine_world::load_scene(&read_only.snapshot_bytes().unwrap())
                .unwrap()
                .read_only
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);

        let mut document = AuthoringDocument::open(project.clone(), false).unwrap();
        assert!(document.needs_checksum_refresh());
        assert!(
            document.is_modified(),
            "autosave must see the pending repair"
        );
        assert!(
            !engine_world::load_scene(&document.snapshot_bytes().unwrap())
                .unwrap()
                .read_only
        );

        // A failed save must retain both the diagnostic and pending repair.
        let backup = engine_platform::AtomicFileService::backup_path(&path);
        if backup.exists() {
            std::fs::remove_file(&backup).unwrap();
        }
        std::fs::create_dir(&backup).unwrap();
        assert!(document.save().is_err());
        assert!(document.needs_checksum_refresh());
        assert!(!document.scene_diagnostics().is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
        std::fs::remove_dir(&backup).unwrap();

        document.save().unwrap();
        assert!(!document.needs_checksum_refresh());
        assert!(!document.is_modified());
        assert!(document.scene_diagnostics().is_empty());
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), edited);
        let strict = engine_world::load_scene(&std::fs::read(&path).unwrap()).unwrap();
        assert!(!strict.read_only);
        assert_eq!(strict.document.name, "Edited for playtest");
        assert!(strict.diagnostics.is_empty());
        assert!(
            !AuthoringDocument::open(project, false)
                .unwrap()
                .is_modified()
        );
    }

    #[test]
    fn opening_without_main_uses_top_scene_and_remains_editable() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("fallback"),
            "Fallback",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let scenes = project.directory(VirtualDirectory::Scenes).unwrap();
        let mut first = SceneDocument::new("First");
        first.entities.push(engine_world::EntitySnapshot::default());
        save_scene_atomic(scenes.join("a.scene"), &first).unwrap();
        save_scene_atomic(scenes.join("z.rscene"), &SceneDocument::new("Last")).unwrap();
        let mut document =
            AuthoringDocument::open(Project::open(project.root()).unwrap(), false).unwrap();
        assert_eq!(document.scene_path(), scenes.join("a.scene"));
        assert_eq!(document.entity_snapshots().unwrap(), first.entities);
        assert!(!document.is_read_only());
        document.add_folder(None).unwrap();
        document.save().unwrap();
        assert_eq!(
            load_scene_recovering(scenes.join("a.scene"))
                .unwrap()
                .document
                .entities
                .len(),
            2
        );
        assert!(!scenes.join("main.scene").exists());
    }

    #[test]
    fn switching_scenes_saves_edits_and_replaces_objects_environment_and_history() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("switch"),
            "Switch",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project.clone(), false).unwrap();
        let scenes = project.directory(VirtualDirectory::Scenes).unwrap();
        std::fs::create_dir_all(scenes.join("levels")).unwrap();
        let mut other = SceneDocument::new("Night");
        other.environment.enabled = true;
        other.environment.sky_image = "assets/sky/night.hdr".into();
        other.environment.sun_intensity = 0.4;
        other.environment.haze_density = 0.02;
        let entity = engine_world::EntitySnapshot {
            name: Some("Night object".into()),
            camera: Some(engine_world::Camera::default()),
            light: Some(engine_world::Light::default()),
            scripts: vec![ScriptComponent::new(ScriptId::new())],
            ..Default::default()
        };
        other.entities.push(entity.clone());
        other
            .startup_scripts
            .push(ScriptReference::new(ScriptId::new()));
        save_scene_atomic(scenes.join("levels/night.scene"), &other).unwrap();

        let original = document
            .add_primitive("Day object", Primitive::Cube { size: 1.0 }, None)
            .unwrap();
        let day_environment = engine_world::SceneEnvironment {
            enabled: true,
            sun_intensity: 2.0,
            ..Default::default()
        };
        document.set_environment(day_environment.clone()).unwrap();
        let main_path = document.scene_path().to_path_buf();
        document.switch_scene("levels/night.scene").unwrap();
        assert_eq!(document.scene_path(), scenes.join("levels/night.scene"));
        assert_eq!(document.entity_snapshots().unwrap(), vec![entity.clone()]);
        assert_eq!(document.world().environment(), &other.environment);
        assert_eq!(document.scene_startup_scripts(), &other.startup_scripts);
        assert_eq!(document.selected(), None);
        assert!(!document.is_modified());
        document.undo().unwrap();
        assert_eq!(document.entity_snapshots().unwrap(), vec![entity]);
        assert_eq!(
            load_scene_recovering(&main_path)
                .unwrap()
                .document
                .environment,
            day_environment
        );

        document
            .switch_scene(main_path.file_name().unwrap())
            .unwrap();
        assert!(document.world().contains(original));
        assert_eq!(document.world().environment(), &day_environment);
        // External reload must reopen the active scene rather than the main scene.
        let reopened = AuthoringDocument::open_scene(project, "levels/night.scene", false).unwrap();
        assert_eq!(reopened.world().environment(), &other.environment);
    }

    #[test]
    fn selecting_the_current_scene_through_an_alias_keeps_unsaved_edits() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("same-scene"),
            "Same scene",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        document.save().unwrap();
        let entity = document.add_folder(None).unwrap();
        document.switch_scene("./main.scene").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                "main.scene",
                document.scene_path().with_file_name("alias.scene"),
            )
            .unwrap();
            document.switch_scene("alias.scene").unwrap();
        }
        #[cfg(windows)]
        document.switch_scene("MAIN.scene").unwrap();
        assert_eq!(document.selected(), Some(entity));
        assert!(document.is_modified());
        assert!(document.world().contains(entity));
    }

    #[test]
    fn failed_scene_load_keeps_unsaved_edits_and_history() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("failure"),
            "Failure",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        document.save().unwrap();
        let entity = document.add_folder(None).unwrap();
        let before = document.snapshot_bytes().unwrap();
        let saved = std::fs::read(document.scene_path()).unwrap();
        let broken = document.scene_path().with_file_name("broken.scene");
        std::fs::write(broken, "invalid scene").unwrap();
        for path in [
            "missing.scene",
            "broken.scene",
            "../main.scene",
            "/outside.scene",
            "main.txt",
        ] {
            assert!(document.switch_scene(path).is_err(), "accepted {path}");
            assert_eq!(document.snapshot_bytes().unwrap(), before);
            assert_eq!(document.selected(), Some(entity));
            assert!(document.is_modified());
            assert_eq!(std::fs::read(document.scene_path()).unwrap(), saved);
        }
        document.undo().unwrap();
        assert!(!document.world().contains(entity));
    }

    #[test]
    fn failed_scene_save_does_not_switch() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("save-failure"),
            "Failure",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        document.save().unwrap();
        let path = document.scene_path().to_path_buf();
        save_scene_atomic(
            path.with_file_name("other.scene"),
            &SceneDocument::new("Other"),
        )
        .unwrap();
        let entity = document.add_folder(None).unwrap();
        // A file where the destination's parent directory is expected forces
        // a persistence failure on both Windows and Linux, even when run as root.
        document.scene_path = path.join("blocked.scene");
        let blocked = document.scene_path().to_path_buf();
        assert!(document.switch_scene("other.scene").is_err());
        assert_eq!(document.scene_path(), blocked);
        assert_eq!(document.selected(), Some(entity));
        assert!(document.is_modified());
    }

    #[test]
    fn read_only_scene_switch_supports_legacy_scenes_and_keeps_project_read_only() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("read-only"),
            "Read only",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let scenes = project.directory(VirtualDirectory::Scenes).unwrap();
        save_scene_atomic(scenes.join("legacy.rscene"), &SceneDocument::new("Legacy")).unwrap();
        let mut document = AuthoringDocument::open(project, true).unwrap();
        document.switch_scene("legacy.rscene").unwrap();
        assert!(document.is_read_only());
        assert!(document.save().is_err());
        assert_eq!(document.scene_path(), scenes.join("legacy.rscene"));
    }

    #[cfg(unix)]
    #[test]
    fn scene_open_rejects_symlinks_outside_scenes() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("symlink"),
            "Symlink",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let outside = temporary.path().join("outside.scene");
        save_scene_atomic(&outside, &SceneDocument::new("Outside")).unwrap();
        let scenes = project.directory(VirtualDirectory::Scenes).unwrap();
        std::os::unix::fs::symlink(outside, scenes.join("link.scene")).unwrap();
        assert!(matches!(
            AuthoringDocument::open_scene(project, "link.scene", false),
            Err(AuthoringError::UnsafeScenePath)
        ));
    }

    #[test]
    fn explorer_tree_copy_delete_are_atomic_and_undoable() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("trees"),
            "Trees",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let folder = document.add_folder(None).unwrap();
        let child = document
            .add_primitive("Child", Primitive::Cube { size: 1.0 }, Some(folder))
            .unwrap();
        let snapshots = document.snapshot_tree(folder).unwrap();
        assert_eq!(snapshots.len(), 2);
        let copied = document.paste_tree(&snapshots, None).unwrap().unwrap();
        assert_ne!(copied, folder);
        let copied_tree = document.snapshot_tree(copied).unwrap();
        assert_ne!(copied_tree[1].id, child);
        assert_eq!(copied_tree[1].parent, Some(copied));
        document.undo().unwrap();
        assert!(document.snapshot_tree(copied).is_err());
        document.redo().unwrap();
        assert_eq!(document.snapshot_tree(copied).unwrap(), copied_tree);
        document.delete_tree(folder).unwrap();
        assert!(document.snapshot_tree(folder).is_err());
        assert!(document.world().snapshot(child).is_err());
        document.undo().unwrap();
        assert_eq!(document.snapshot_tree(folder).unwrap(), snapshots);
        document.redo().unwrap();
        assert!(document.snapshot_tree(folder).is_err());
    }

    #[test]
    fn explorer_paste_rejects_missing_parent_without_partial_objects() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("paste"),
            "Paste",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let folder = document.add_folder(None).unwrap();
        let snapshots = document.snapshot_tree(folder).unwrap();
        let before = document.entity_snapshots().unwrap();
        assert!(
            document
                .paste_tree(&snapshots, Some(EntityId::new()))
                .is_err()
        );
        assert_eq!(document.entity_snapshots().unwrap(), before);
        document.read_only = true;
        assert!(matches!(
            document.delete_tree(folder),
            Err(AuthoringError::ReadOnly)
        ));
        assert!(matches!(
            document.paste_tree(&snapshots, None),
            Err(AuthoringError::ReadOnly)
        ));
    }

    #[test]
    fn gizmo_preview_drag_commits_exactly_one_undo_entry_and_read_only_rejects() {
        let temporary = tempdir().unwrap();
        let project = engine_project::Project::create(
            temporary.path().join("gizmo"),
            "Gizmo",
            ProjectTemplate::Empty3d,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let entity = document
            .entity_snapshots()
            .unwrap()
            .into_iter()
            .find(|snapshot| snapshot.primitive.is_some())
            .unwrap()
            .id;
        let before = document.world().local_transform(entity).unwrap();
        let mid = LocalTransform {
            translation: Vec3::X,
            ..before
        };
        let after = LocalTransform {
            translation: Vec3::new(2.0, 0.0, 0.0),
            ..before
        };
        document.preview_transform(entity, mid).unwrap();
        document.preview_transform(entity, after).unwrap();
        document
            .commit_transform_drag(entity, before, after)
            .unwrap();
        assert!(document.undo().unwrap());
        assert_eq!(document.world().local_transform(entity).unwrap(), before);
        assert!(!document.undo().unwrap());

        let project = engine_project::Project::open(temporary.path().join("gizmo")).unwrap();
        let mut read_only = AuthoringDocument::open(project, true).unwrap();
        assert!(matches!(
            read_only.preview_transform(entity, after),
            Err(AuthoringError::ReadOnly)
        ));
    }

    #[test]
    fn create_edit_undo_redo_save_close_reopen_is_lossless() {
        let temporary = tempdir().unwrap();
        let root = temporary.path().join("authoring");
        let project = Project::create(&root, "Authoring", ProjectTemplate::Blank).unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let id = document
            .add_primitive("Cube", Primitive::Cube { size: 2.0 }, None)
            .unwrap();
        document
            .set_transform(
                id,
                LocalTransform {
                    translation: Vec3::new(1.0, 2.0, 3.0),
                    ..LocalTransform::IDENTITY
                },
            )
            .unwrap();
        assert!(document.undo().unwrap());
        assert_eq!(
            document.world().local_transform(id).unwrap(),
            LocalTransform::IDENTITY
        );
        assert!(document.redo().unwrap());
        document.save().unwrap();
        assert!(!document.is_modified());
        drop(document);

        let project = Project::open(&root).unwrap();
        let reopened = AuthoringDocument::open(project, false).unwrap();
        let snapshot = reopened.world().snapshot(id).unwrap();
        assert_eq!(snapshot.name.as_deref(), Some("Cube"));
        assert_eq!(
            snapshot.local_transform.translation,
            Vec3::new(1.0, 2.0, 3.0)
        );
        assert_eq!(snapshot.primitive, Some(Primitive::Cube { size: 2.0 }));
    }

    #[test]
    fn double_sided_is_undoable_and_persists() {
        let temporary = tempdir().unwrap();
        let root = temporary.path().join("double-sided");
        let project = Project::create(&root, "DoubleSided", ProjectTemplate::Blank).unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let id = document
            .add_primitive("Cube", Primitive::Cube { size: 2.0 }, None)
            .unwrap();
        let mut attributes = document.world().part_attributes(id).unwrap();
        assert!(!attributes.double_sided);
        attributes.double_sided = true;
        document.set_part_attributes(id, attributes).unwrap();
        assert!(document.world().part_attributes(id).unwrap().double_sided);
        document.undo().unwrap();
        assert!(!document.world().part_attributes(id).unwrap().double_sided);
        document.redo().unwrap();
        assert!(document.world().part_attributes(id).unwrap().double_sided);
        document.save().unwrap();
        drop(document);
        let reopened = AuthoringDocument::open(Project::open(&root).unwrap(), false).unwrap();
        assert!(reopened.world().part_attributes(id).unwrap().double_sided);
    }

    #[test]
    fn folders_persist_and_accept_new_scene_objects() {
        let temporary = tempdir().unwrap();
        let root = temporary.path().join("folders");
        let project = Project::create(&root, "Folders", ProjectTemplate::Blank).unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let folder = document.add_folder(None).unwrap();
        document.set_name(folder, "Environment".into()).unwrap();
        let child = document
            .add_primitive("Tree", Primitive::Cube { size: 1.0 }, Some(folder))
            .unwrap();
        document.save().unwrap();
        drop(document);

        let project = Project::open(&root).unwrap();
        let reopened = AuthoringDocument::open(project, false).unwrap();
        let folder_snapshot = reopened.world().snapshot(folder).unwrap();
        assert!(folder_snapshot.folder);
        assert_eq!(folder_snapshot.name.as_deref(), Some("Environment"));
        assert_eq!(reopened.world().parent(child).unwrap(), Some(folder));
    }

    #[test]
    fn model_instance_is_created_at_drop_transform_and_is_undoable() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("model-instance"),
            "Model Instance",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let asset = engine_core::AssetId::new();
        let transform = LocalTransform {
            translation: Vec3::new(2.0, 0.0, -3.0),
            ..LocalTransform::IDENTITY
        };

        let entity = document.add_model("Chair", asset, None, transform).unwrap();

        assert_eq!(document.world().mesh(entity).unwrap().unwrap().asset, asset);
        assert_eq!(document.world().local_transform(entity).unwrap(), transform);
        assert!(document.undo().unwrap());
        assert!(!document.world().contains(entity));
    }

    #[test]
    fn scene_environment_is_dirty_undoable_saved_and_read_only_guarded() {
        let temporary = tempdir().unwrap();
        let root = temporary.path().join("environment");
        let project = Project::create(&root, "Environment", ProjectTemplate::Blank).unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let env = engine_world::SceneEnvironment {
            enabled: true,
            sky_image: "assets/sky.hdr".into(),
            haze_density: 0.02,
            ..engine_world::SceneEnvironment::default()
        };
        document.set_environment(env.clone()).unwrap();
        assert!(document.is_modified());
        assert_eq!(
            engine_world::load_scene(&document.snapshot_bytes().unwrap())
                .unwrap()
                .document
                .environment,
            env
        );
        assert!(document.undo().unwrap());
        assert!(!document.is_modified());
        assert!(!document.world().environment().enabled);
        assert!(document.redo().unwrap());
        document.save().unwrap();
        assert!(!document.is_modified());
        let project = Project::open(&root).unwrap();
        let mut reopened = AuthoringDocument::open(project, true).unwrap();
        assert_eq!(reopened.world().environment(), &env);
        assert!(matches!(
            reopened.set_environment(engine_world::SceneEnvironment::default()),
            Err(AuthoringError::ReadOnly)
        ));
        assert_eq!(reopened.world().environment(), &env);
    }

    #[test]
    fn hierarchy_reparent_is_undoable() {
        let temporary = tempdir().unwrap();
        let root = temporary.path().join("reparent");
        let project = Project::create(&root, "Reparent", ProjectTemplate::Blank).unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let folder = document.add_folder(None).unwrap();
        let child = document
            .add_primitive("Cube", Primitive::Cube { size: 1.0 }, None)
            .unwrap();

        document.reparent(child, Some(folder)).unwrap();
        assert_eq!(document.world().parent(child).unwrap(), Some(folder));
        assert!(document.undo().unwrap());
        assert_eq!(document.world().parent(child).unwrap(), None);
    }

    #[test]
    fn read_only_session_refuses_all_writes() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("read-only"),
            "RO",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, true).unwrap();
        assert!(matches!(document.save(), Err(AuthoringError::ReadOnly)));
        assert!(matches!(
            document.add_primitive("Cube", Primitive::Cube { size: 1.0 }, None),
            Err(AuthoringError::ReadOnly)
        ));
    }

    #[test]
    fn reviewed_runtime_changes_apply_as_one_undoable_authoring_transaction() {
        let temporary = tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("runtime-apply"),
            "Runtime Apply",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let entity = document
            .add_primitive("Cube", Primitive::Cube { size: 1.0 }, None)
            .unwrap();
        document.save().unwrap();
        let base_hash = document.source_sha256().unwrap();
        let target = RuntimeChangeTarget {
            entity_id: entity.to_string(),
            component_schema: "transform.v1".to_owned(),
            property: "translation".to_owned(),
        };
        let changes = RuntimeChangeSet::new(
            base_hash,
            vec![RuntimeChange {
                target,
                before: RuntimeValue::Vector3([0.0, 0.0, 0.0]),
                after: RuntimeValue::Vector3([4.0, 5.0, 6.0]),
            }],
        );
        assert_eq!(document.apply_runtime_changes(&changes).unwrap(), 1);
        assert_eq!(
            document
                .world()
                .local_transform(entity)
                .unwrap()
                .translation,
            Vec3::new(4.0, 5.0, 6.0)
        );
        assert!(document.undo().unwrap());
        assert_eq!(
            document
                .world()
                .local_transform(entity)
                .unwrap()
                .translation,
            Vec3::ZERO
        );
    }
}

#[cfg(test)]
mod agent_authoring_tests {
    use super::*;
    use engine_project::ProjectTemplate;
    #[test]
    fn creates_switches_and_persists_scene_and_scoped_scripts() {
        let temp = tempfile::tempdir().unwrap();
        let project = Project::create(
            temp.path().join("game"),
            "Agent game",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        document
            .create_scene(Path::new("levels/forest.scene"), "Forest")
            .unwrap();
        assert!(
            document
                .create_scene(Path::new("levels/forest.scene"), "Overwrite")
                .is_err()
        );
        assert!(
            document
                .create_scene(Path::new("../escape.scene"), "Escape")
                .is_err()
        );
        document.switch_scene("levels/forest.scene").unwrap();
        let object = EntitySnapshot {
            name: Some("Tree".into()),
            ..Default::default()
        };
        let id = object.id;
        document
            .edit_transaction("Agent model", vec![SceneEdit::Create { snapshot: object }])
            .unwrap();
        let before = document.world().snapshot(id).unwrap().local_transform;
        let after = LocalTransform {
            translation: glam::Vec3::new(2.0, 0.0, 0.0),
            ..before
        };
        document
            .edit_transaction(
                "Agent transform",
                vec![SceneEdit::Transform {
                    entity: id,
                    before,
                    after,
                }],
            )
            .unwrap();
        assert_eq!(
            document.world().snapshot(id).unwrap().local_transform,
            after
        );
        assert!(document.undo().unwrap());
        assert_eq!(
            document.world().snapshot(id).unwrap().local_transform,
            before
        );
        let invalid = LocalTransform {
            scale: glam::Vec3::ZERO,
            ..before
        };
        assert!(
            document
                .edit_transaction(
                    "Invalid batch",
                    vec![
                        SceneEdit::Name {
                            entity: id,
                            before: Some("Tree".into()),
                            after: Some("Lost".into())
                        },
                        SceneEdit::Transform {
                            entity: id,
                            before,
                            after: invalid
                        }
                    ]
                )
                .is_err()
        );
        assert_eq!(
            document.world().snapshot(id).unwrap().name.as_deref(),
            Some("Tree")
        );
        document.save().unwrap();
        document
            .set_scene_startup_scripts(vec![ScriptReference::new(ScriptId::new())])
            .unwrap();
        assert!(document.is_modified());
        document
            .create_scene(Path::new("other.scene"), "Other")
            .unwrap();
        document.switch_scene("other.scene").unwrap();
        document.switch_scene("levels/forest.scene").unwrap();
        assert_eq!(document.scene_startup_scripts().len(), 1);
        assert!(document.world().contains(id));
    }
    #[test]
    fn mechanical_catalog_round_trips_and_paste_relinks_internal_targets() {
        use engine_world::{Mechanical, MechanicalKind};
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("machines"),
            "Machines",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut doc = AuthoringDocument::open(project.clone(), false).unwrap();
        let root = doc.add_folder(None).unwrap();
        let mut objects = Vec::new();
        for &(_, kinds) in MechanicalKind::GROUPS {
            for &kind in kinds {
                let id = doc.add_mechanical(kind, Some(root)).unwrap();
                objects.push((id, kind));
            }
        }
        let target = objects[0].0;
        let rod = doc
            .add_mechanical(MechanicalKind::RodConstraint, Some(root))
            .unwrap();
        let mut settings = Mechanical::new(MechanicalKind::RodConstraint);
        settings.target = Some(target);
        settings.length = 6.;
        doc.set_mechanical(rod, settings).unwrap();
        assert!(doc.undo().unwrap());
        assert_eq!(doc.world().mechanical(rod).unwrap().target, None);
        assert!(doc.redo().unwrap());
        let source = doc.snapshot_tree(root).unwrap();
        let copy = doc.paste_tree(&source, None).unwrap().unwrap();
        let copied = doc.snapshot_tree(copy).unwrap();
        let new_target = copied.iter().find_map(|s| s.mechanical?.target).unwrap();
        assert_ne!(new_target, target);
        assert_eq!(doc.world().parent(new_target).unwrap(), Some(copy));
        doc.save().unwrap();
        let reopened = AuthoringDocument::open(project, true).unwrap();
        for (id, kind) in objects {
            assert_eq!(reopened.world().mechanical(id), Some(Mechanical::new(kind)));
        }
        assert_eq!(reopened.world().mechanical(rod), Some(settings));
    }

    #[test]
    fn highlight_child_round_trips_through_undo_and_scene_reload() {
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("highlights"),
            "Highlights",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project.clone(), false).unwrap();
        let owner = document
            .add_primitive("Target", Primitive::Cube { size: 1.0 }, None)
            .unwrap();
        let child = document.add_highlight_child(owner).unwrap();
        assert_eq!(document.selected(), Some(child));
        let highlight = engine_world::Highlight {
            outline_color: [0.0, 0.5, 1.0],
            outline_thickness: 6.0,
            fill_transparency: 0.75,
            always_on_top: true,
            ..Default::default()
        };
        document.set_highlight(child, highlight).unwrap();
        assert!(document.undo().unwrap());
        assert_eq!(
            document.world().resolved_highlight(owner),
            Some(engine_world::Highlight::default())
        );
        assert!(document.undo().unwrap());
        assert_eq!(document.world().resolved_highlight(owner), None);
        assert!(document.redo().unwrap());
        assert!(document.redo().unwrap());
        document.save().unwrap();
        let reopened = AuthoringDocument::open(project, true).unwrap();
        assert_eq!(reopened.world().resolved_highlight(owner), Some(highlight));
        assert_eq!(reopened.world().parent(child).unwrap(), Some(owner));
    }

    fn migrate_brick_material(
        document: &mut AuthoringDocument,
        owner: EntityId,
    ) -> (EntityId, engine_world::SurfaceTextures) {
        use engine_world::TexturePreset;
        let legacy = engine_world::SurfaceTextures {
            roughness: Some(0.25),
            ..Default::default()
        };
        document.set_textures(owner, Some(legacy.clone())).unwrap();
        assert_eq!(
            document.world().resolved_textures(owner).preset,
            TexturePreset::Plastic
        );
        document
            .set_texture_preset(owner, TexturePreset::Brick)
            .unwrap();
        document.undo().unwrap();
        assert_eq!(
            document.world().resolved_textures(owner).preset,
            TexturePreset::Plastic
        );
        document.redo().unwrap();
        let brick = engine_world::SurfaceTextures {
            preset: TexturePreset::Brick,
            ..legacy
        };
        assert_eq!(document.world().resolved_textures(owner), brick);
        let child = document.add_surface_child(owner, false).unwrap();
        assert_eq!(document.world().resolved_textures(owner), brick);
        assert_eq!(
            document.world().surface_textures(owner).unwrap(),
            Some(engine_world::SurfaceTextures {
                preset: TexturePreset::Brick,
                ..Default::default()
            })
        );
        document.undo().unwrap();
        assert_eq!(
            document.world().surface_textures(owner).unwrap(),
            Some(brick.clone())
        );
        document.redo().unwrap();
        (child, brick)
    }

    #[test]
    fn displacement_and_terrain_do_not_override_material_or_color() {
        use engine_world::{TextureMap, TexturePreset};
        let dir = tempfile::tempdir().unwrap();
        let project =
            Project::create(dir.path().join("lake"), "Lake", ProjectTemplate::Blank).unwrap();
        let mut d = AuthoringDocument::open(project.clone(), false).unwrap();
        let owner = d
            .add_primitive("Cube", Primitive::Cube { size: 1. }, None)
            .unwrap();
        let color = d.world().part_attributes(owner).unwrap().color;
        d.set_texture_preset(owner, TexturePreset::Metal).unwrap();
        let child = d.add_displacement_child(owner).unwrap();
        let mut map = d.world().surface_textures(child).unwrap().unwrap();
        map.maps
            .insert(TextureMap::Height, "assets/height.png".into());
        map.height_scale = 0.35;
        d.set_textures(child, Some(map)).unwrap();
        let mut env = d.world().environment().clone();
        env.terrain = Some(engine_world::terrain::Terrain::default());
        env.hdri_intensity = 1.;
        env.scattering = 0.03;
        d.set_environment(env.clone()).unwrap();
        d.undo().unwrap();
        assert!(d.world().environment().terrain.is_none());
        d.redo().unwrap();
        d.save().unwrap();
        drop(d);
        let d = AuthoringDocument::open(project, false).unwrap();
        assert_eq!(d.world().environment(), &env);
        let resolved = d.world().resolved_textures(owner);
        assert_eq!(resolved.preset, TexturePreset::Metal);
        assert_eq!(resolved.maps[&TextureMap::Height], "assets/height.png");
        assert_eq!(resolved.height_scale.to_bits(), 0.35_f32.to_bits());
        assert_eq!(
            d.world()
                .part_attributes(owner)
                .unwrap()
                .color
                .map(f32::to_bits),
            color.map(f32::to_bits)
        );
    }
    #[test]
    fn texture_child_authoring_saves_and_respects_undo_and_read_only() {
        use engine_world::TexturePreset;
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("textures"),
            "Textures",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project.clone(), false).unwrap();
        let owner = document
            .add_primitive("Cube", Primitive::Cube { size: 1.0 }, None)
            .unwrap();
        let (child, brick) = migrate_brick_material(&mut document, owner);
        document.select(Some(child));
        assert_eq!(document.selected(), Some(child));
        let mut textures = document.world().surface_textures(child).unwrap().unwrap();
        assert_eq!(textures.preset, TexturePreset::Plastic);
        assert_eq!(textures.roughness, brick.roughness);
        textures
            .maps
            .insert(engine_world::TextureMap::Normal, "assets/normal.png".into());
        document
            .set_textures(child, Some(textures.clone()))
            .unwrap();
        document.undo().unwrap();
        assert_eq!(document.world().resolved_textures(owner), brick);
        document.redo().unwrap();
        document
            .set_texture_preset(owner, TexturePreset::Gold)
            .unwrap();
        assert_eq!(
            document.world().resolved_textures(owner).preset,
            TexturePreset::Gold
        );
        assert_eq!(
            document.world().resolved_textures(owner).maps,
            textures.maps
        );
        document.undo().unwrap();
        // Legacy scenes used Texture as the default name for map children.
        document.set_name(child, "Texture".into()).unwrap();
        let image = document.add_surface_child(owner, true).unwrap();
        let mut surface = document.world().surface_textures(image).unwrap().unwrap();
        let overlay = engine_world::ImageTexture {
            image: Some("assets/sticker.png".into()),
            color: [0.8, 0.6, 0.4],
            transparency: 0.25,
            uv_scale: [2.0, 3.0],
            uv_offset: [0.1, 0.2],
        };
        surface.image_texture = Some(overlay.clone());
        document.set_textures(image, Some(surface)).unwrap();
        document.undo().unwrap();
        textures.preset = TexturePreset::Brick;
        assert_eq!(document.world().resolved_textures(owner), textures);
        document.redo().unwrap();
        textures.image_texture = Some(overlay);
        document.save().unwrap();
        let mut reopened = AuthoringDocument::open(project, true).unwrap();
        assert_eq!(reopened.world().resolved_textures(owner), textures);
        assert_eq!(
            reopened.world().snapshot(child).unwrap().name.as_deref(),
            Some("Material")
        );
        assert_eq!(
            reopened.world().snapshot(image).unwrap().name.as_deref(),
            Some("Texture")
        );
        assert!(reopened.add_surface_child(owner, false).is_err());
        assert!(reopened.set_textures(child, None).is_err());
        assert!(
            reopened
                .set_texture_preset(owner, TexturePreset::Gold)
                .is_err()
        );
        assert!(
            document
                .set_texture_preset(child, TexturePreset::Gold)
                .is_err()
        );
        let folder = document.add_folder(None).unwrap();
        assert!(document.add_surface_child(folder, false).is_err());
    }
}

#[cfg(test)]
mod effect_authoring_tests {
    use super::*;
    use engine_project::ProjectTemplate;
    use engine_world::effects::*;

    #[test]
    fn all_effect_types_persist_and_edits_undo_without_changing_other_components() {
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("game"),
            "Game",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project.clone(), false).unwrap();
        let mut expected = Vec::new();
        for kind in EffectKind::all_defaults() {
            let id = document.add_effect(kind, None).unwrap();
            let before = document.world().snapshot(id).unwrap();
            let mut effect = before.effect.clone().unwrap();
            effect.common.random_seed = 12345;
            document.set_effect(id, Some(effect.clone())).unwrap();
            document.undo().unwrap();
            assert_eq!(document.world().snapshot(id).unwrap(), before);
            document.redo().unwrap();
            expected.push((id, effect));
        }
        document.save().unwrap();
        let mut reopened = AuthoringDocument::open(project, true).unwrap();
        for (id, effect) in expected {
            assert_eq!(reopened.world().effect(id).unwrap(), Some(effect));
            assert!(reopened.set_effect(id, None).is_err());
        }
    }

    #[test]
    fn previewed_effect_handle_commits_and_undoes_as_one_edit() {
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("game"),
            "Game",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let id = document
            .add_effect(EffectKind::Beam(BeamRenderer::default()), None)
            .unwrap();
        document.save().unwrap();
        let before = document.world().effect(id).unwrap().unwrap();
        let mut after = before.clone();
        if let EffectKind::Beam(beam) = &mut after.kind {
            beam.end = [3.0, 2.0, 1.0];
        }
        document.preview_effect(id, after.clone()).unwrap();
        assert!(!document.is_modified());
        document
            .edit_transaction(
                "Edit effect handle",
                vec![SceneEdit::Effect {
                    entity: id,
                    before: Some(before.clone()),
                    after: Some(after.clone()),
                }],
            )
            .unwrap();
        assert!(document.is_modified());
        document.undo().unwrap();
        assert_eq!(document.world().effect(id).unwrap(), Some(before));
        document.redo().unwrap();
        assert_eq!(document.world().effect(id).unwrap(), Some(after));
    }

    #[test]
    fn group_metadata_material_and_child_binding_delete_restore_through_undo_and_save() {
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("game"),
            "Game",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project.clone(), false).unwrap();
        let mut asset = EffectAsset::new(
            "Bound",
            vec![EffectComponent::new(EffectKind::Particle(
                ParticleEmitter::default(),
            ))],
        );
        asset
            .parameters
            .insert("power".into(), EffectParameter::Scalar(2.0));
        asset.bindings.push(GroupParameterBinding::default());
        let id = document.add_effect_asset(&asset, None).unwrap();
        let group = document.world().snapshot(id).unwrap().effect_group.unwrap();
        assert_eq!(group.child_entities.len(), 1);
        document.delete_tree(group.child_entities[0]).unwrap();
        assert!(
            document
                .world()
                .snapshot(id)
                .unwrap()
                .effect_group
                .unwrap()
                .bindings
                .is_empty()
        );
        document.undo().unwrap();
        assert_eq!(
            document.world().snapshot(id).unwrap().effect_group,
            Some(group.clone())
        );
        let material = engine_core::AssetId::new();
        document
            .set_material(group.child_entities[0], Some(material))
            .unwrap();
        document.undo().unwrap();
        assert!(
            document
                .world()
                .snapshot(group.child_entities[0])
                .unwrap()
                .material
                .is_none()
        );
        document.redo().unwrap();
        let copy = document
            .paste_tree(&document.snapshot_tree(id).unwrap(), None)
            .unwrap()
            .unwrap();
        let copied = document
            .world()
            .snapshot(copy)
            .unwrap()
            .effect_group
            .unwrap();
        assert_ne!(copied.child_entities, group.child_entities);
        assert_eq!(
            document.world().parent(copied.child_entities[0]).unwrap(),
            Some(copy)
        );
        document.save().unwrap();
        let reopened = AuthoringDocument::open(project, true).unwrap();
        assert_eq!(
            reopened.world().snapshot(id).unwrap().effect_group,
            Some(group)
        );
        assert_eq!(
            reopened
                .world()
                .snapshot(copied.child_entities[0])
                .unwrap()
                .material
                .unwrap()
                .asset,
            material
        );
    }

    #[test]
    fn composite_create_undo_redo_and_duplicate_remap_internal_effect_targets() {
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("game"),
            "Game",
            ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let asset = EffectAsset::new(
            "Composite",
            vec![
                EffectComponent::new(EffectKind::Particle(ParticleEmitter::default())),
                EffectComponent::new(EffectKind::Beam(BeamRenderer::default())),
            ],
        );
        let group = document.add_effect_asset(&asset, None).unwrap();
        let children = document.world().children(group).unwrap().to_vec();
        assert_eq!(children.len(), 2);
        document.undo().unwrap();
        assert!(!document.world().contains(group));
        for child in &children {
            assert!(!document.world().contains(*child));
        }
        document.redo().unwrap();
        let particle = children
            .iter()
            .copied()
            .find(|id| {
                matches!(
                    document.world().effect(*id).unwrap().unwrap().kind,
                    EffectKind::Particle(_)
                )
            })
            .unwrap();
        let beam = children.iter().copied().find(|id| *id != particle).unwrap();
        let mut effect = document.world().effect(beam).unwrap().unwrap();
        if let EffectKind::Beam(config) = &mut effect.kind {
            config.end_target = Some(particle);
        }
        document.set_effect(beam, Some(effect)).unwrap();
        let tree = document.snapshot_tree(group).unwrap();
        let duplicate = document.paste_tree(&tree, None).unwrap().unwrap();
        let copied = document.world().children(duplicate).unwrap();
        let copied_particle = copied
            .iter()
            .copied()
            .find(|id| {
                matches!(
                    document.world().effect(*id).unwrap().unwrap().kind,
                    EffectKind::Particle(_)
                )
            })
            .unwrap();
        let copied_beam = copied
            .iter()
            .copied()
            .find(|id| *id != copied_particle)
            .unwrap();
        match document.world().effect(copied_beam).unwrap().unwrap().kind {
            EffectKind::Beam(config) => assert_eq!(config.end_target, Some(copied_particle)),
            _ => panic!("copied beam type changed"),
        }
        assert_ne!(copied_particle, particle);
    }
}

#[cfg(test)]
mod shared_effect_source_tests {
    use super::*;
    use engine_world::effects::*;
    #[test]
    fn reopening_scene_refreshes_shared_defaults_preserving_saved_overrides() {
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("game"),
            "Game",
            engine_project::ProjectTemplate::Blank,
        )
        .unwrap();
        let path = project.root().join("assets/shared.effect");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let meta = engine_assets::AssetMeta::new("rustic.effect", 1);
        engine_assets::save_meta(&engine_assets::sidecar_path(&path), &meta).unwrap();
        let mut asset = EffectAsset::new("Shared", vec![EffectComponent::default()]);
        std::fs::write(&path, asset.to_bytes().unwrap()).unwrap();
        let mut document = AuthoringDocument::open(project.clone(), false).unwrap();
        let id = document.add_effect(EffectKind::default(), None).unwrap();
        let mut instance = asset.instantiate_from(meta.asset_id).remove(0);
        instance.common.duration = 7.0;
        document.set_effect(id, Some(instance)).unwrap();
        document.save().unwrap();
        asset.effects[0].common.duration = 10.0;
        asset.effects[0].common.render_distance = 200.0;
        std::fs::write(&path, asset.to_bytes().unwrap()).unwrap();
        let reopened = AuthoringDocument::open(project.clone(), false).unwrap();
        let instance = reopened.world().effect(id).unwrap().unwrap();
        assert!((instance.common.duration - 7.0).abs() < f32::EPSILON);
        assert!((instance.common.render_distance - 200.0).abs() < f32::EPSILON);
        assert!(reopened.scene_diagnostics().is_empty());
        std::fs::remove_file(path).unwrap();
        let missing = AuthoringDocument::open(project, false).unwrap();
        assert!(missing.world().effect(id).unwrap().is_some());
        assert!(!missing.is_read_only());
        assert!(
            missing
                .scene_diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.component.as_deref() == Some("Effect"))
        );
    }
}
