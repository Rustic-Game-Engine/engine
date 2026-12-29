//! Backend-independent world, scene graph, scene persistence, and render extraction.

#![forbid(unsafe_code)]

mod components;
pub mod effects;
mod environment;
pub use effects::EffectComponent;
mod foundations;
pub use environment::{SceneEnvironment, SceneTimeSettings, SceneWind};
mod mechanical;
pub use mechanical::{Mechanical, MechanicalKind};
mod ids;
mod primitive;
mod render;
mod scene;
mod scene_manager;
pub mod terrain;
mod texture;
pub use texture::{ImageTexture, SurfaceTextures, TextureMap, TexturePreset};
mod undo;
mod world;

pub use components::{
    Camera, CameraProjection, Children, Folder, Highlight, Light, LightKind, LocalTransform,
    Material, Mesh, Name, Parent, PartAttributes, ScriptComponent, ScriptComponents,
    ScriptReference, StableEntity, WorldTransform,
};
pub use ids::{AssetId, EntityId, RuntimeEntityRef, SceneId, SceneInstanceId, WorldId};
pub use primitive::{Primitive, PrimitiveError, PrimitiveMesh};
pub use render::{
    RenderCamera, RenderLight, RenderMesh, RenderPrimitive, RenderWorld, RenderWorldBuffer,
};
pub use scene::{
    CURRENT_SCENE_VERSION, EntitySnapshot, RawComponent, RecoverySource, SceneDiagnostic,
    SceneDiagnosticSeverity, SceneDocument, SceneError, SceneInstance, SceneLoad, load_scene,
    load_scene_recovering, load_scene_recovering_for_editing, save_scene_atomic,
};
pub use scene_manager::{SceneManager, SceneManagerError};
pub use undo::{SceneEdit, UndoStack};
pub use world::{EngineSystem, SceneWorld, SchedulePhase, WorldCommand, WorldError, WorldSystem};
