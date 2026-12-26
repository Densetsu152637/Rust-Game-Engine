//! Portable authoring shell. Simulation and play ownership stay in the controller.
use crate::{EditorController, EditorError, PlayHost};
use eframe::egui;
use engine_core::Result;
use engine_desktop::{OffscreenSprites, RenderLimits, WgpuBackends};
use engine_project::{EditOperation, Runtime, SceneEntity, rendering3d::*};
use glam::{Mat4, Vec3};
use std::path::Path;

pub fn run(manifest: &Path, host: Box<dyn PlayHost>) -> Result<()> {
    let mut controller = EditorController::new(host);
    controller.open(manifest, false)?;
    run_window(move || PortableEditor::new(controller))
}

/// Runs the editor window with the application `create` builds once the window exists.
fn run_window<A: eframe::App + 'static>(create: impl FnOnce() -> A + 'static) -> Result<()> {
    eframe::run_native(
        "Rust Game Engine",
        window_options(),
        Box::new(move |_| Ok(Box::new(create()))),
    )
    .map_err(|error| EditorError::Window(error.to_string()).into())
}

/// Options of the editor window. egui makes its own wgpu instance from them, and wgpu's
/// default DX12 compiler would load `dxcompiler.dll` from the working directory or `PATH`,
/// so FXC is named. egui's own shader is small, so the slow compiler does not matter here.
fn window_options() -> eframe::NativeOptions {
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        setup
            .instance_descriptor
            .backend_options
            .dx12
            .shader_compiler = eframe::wgpu::Dx12Compiler::Fxc;
    }
    options
}

mod disk;
mod gizmo;
mod graph;
mod launcher;
mod lightmap;
mod panels;
mod picking;
mod recent;
mod selection;
mod viewport;
use engine_editor_settings::EditorSettings;
pub use launcher::run as run_launcher;
use viewport::Interaction;
pub use viewport::ViewNavigation;

struct PortableEditor {
    controller: EditorController,
    graph: Option<graph::GraphTab>,
    graph_view: bool,
    graph_name: String,
    navigation: ViewNavigation,
    runtime: Option<Runtime>,
    preview_camera: Option<engine_core::bevy_ecs::entity::Entity>,
    revision: String,
    frame: Option<SceneRenderFrame>,
    renderer: Option<OffscreenSprites>,
    image: Option<egui::TextureHandle>,
    dirty_preview: bool,
    error: String,
    inspected: String,
    entity_json: String,
    interaction: Interaction,
    hover_handle: Option<gizmo::Handle>,
    settings: EditorSettings,
    settings_dirty: bool,
    settings_valid: bool,
    bookmark_name: String,
    picker: picking::Picker,
    lightmaps: lightmap::LightmapPanel,
    disk_question: Option<disk::Question>,
    confirm_close: bool,
    close_approved: bool,
    viewport_rect: Option<egui::Rect>,
    /// The window without the toolbar, where questions are placed.
    question_area: egui::Rect,
    /// The button that opened the question on screen. No answer may lie there.
    asked_from: Option<egui::Rect>,
    #[cfg(test)]
    play_control_rects: Option<[egui::Rect; 2]>,
}
impl PortableEditor {
    fn new(controller: EditorController) -> Self {
        let loaded = controller
            .document()
            .map(|d| EditorSettings::load(&d.project().root));
        let (settings, error, settings_valid) = match loaded {
            Some(Ok(settings)) => (settings, String::new(), true),
            Some(Err(error)) => (EditorSettings::default(), error.to_string(), false),
            None => (EditorSettings::default(), String::new(), true),
        };
        Self {
            controller,
            graph: None,
            graph_view: false,
            graph_name: String::new(),
            navigation: Default::default(),
            runtime: None,
            preview_camera: None,
            revision: String::new(),
            frame: None,
            renderer: None,
            image: None,
            dirty_preview: true,
            error,
            inspected: String::new(),
            entity_json: String::new(),
            interaction: Interaction::None,
            hover_handle: None,
            settings,
            settings_dirty: false,
            settings_valid,
            bookmark_name: String::new(),
            picker: Default::default(),
            lightmaps: Default::default(),
            disk_question: None,
            confirm_close: false,
            close_approved: false,
            viewport_rect: None,
            question_area: egui::Rect::EVERYTHING,
            asked_from: None,
            #[cfg(test)]
            play_control_rects: None,
        }
    }
    fn report(&mut self, result: Result<()>) {
        match result {
            Ok(()) => {
                self.error.clear();
                self.dirty_preview = true;
            }
            Err(error) => {
                self.error = format!("{error:#}");
                if let Some(EditorError::ChangedOnDisk { file }) = error.downcast_ref() {
                    self.disk_question = Some(disk::Question::Choose(file.clone()));
                    // One question at a time; the window can be closed after the answer.
                    self.confirm_close = false;
                }
            }
        }
    }
    fn selected(&self) -> Option<SceneEntity> {
        let id = self.controller.selected()?;
        self.controller
            .document()?
            .snapshot()
            .entities
            .iter()
            .find(|e| e.id == id)
            .cloned()
    }
    fn apply_entity(&mut self, entity: SceneEntity) {
        let revision = self
            .controller
            .document()
            .map(|d| d.revision().to_owned())
            .unwrap_or_default();
        let result = self
            .controller
            .apply(EditOperation::ReplaceEntity { entity }, &revision);
        self.report(result);
    }
    fn rebuild(&mut self, ctx: &egui::Context) -> Result<()> {
        let document = self
            .controller
            .document()
            .ok_or(EditorError::Unavailable("No scene open"))?;
        let revision = document.revision().to_owned();
        if self.revision != revision || self.runtime.is_none() {
            let mut project = document.project().clone();
            project.scene = document.snapshot().clone();
            self.runtime = Some(Runtime::new(project)?);
            self.preview_camera = None;
            self.revision = revision;
        }
        let runtime = self
            .runtime
            .as_mut()
            .ok_or(EditorError::Unavailable("No preview runtime"))?;
        if let Some(entity) = self.preview_camera.take() {
            runtime.app_mut().world_mut().despawn(entity);
        }
        // Preview cameras are transient ECS state and are never written into the document.
        let cameras: Vec<_> = runtime
            .app()
            .world()
            .iter_entities()
            .filter(|e| e.contains::<Camera3D>())
            .map(|e| e.id())
            .collect();
        for entity in cameras {
            runtime
                .app_mut()
                .world_mut()
                .entity_mut(entity)
                .remove::<Camera3D>();
        }
        let camera = preview_camera(document.snapshot());
        if self.navigation.three_dimensional {
            self.preview_camera = Some(
                runtime
                    .app_mut()
                    .world_mut()
                    .spawn((camera.clone(), engine_project::Transform::default()))
                    .id(),
            );
        }
        // The preview draws the frame from the editor's navigation camera, not the scene's.
        runtime.set_frustum_culling(false);
        let mut frame = runtime.extract_scene_frame()?;
        frame.sprites.camera.logical_size = [640, 360];
        frame.sprites.camera.center = [self.navigation.center[0], self.navigation.center[1]];
        frame.sprites.camera.pixels_per_unit = self.navigation.pixels_per_unit;
        frame.sprites.camera.pixel_snap = false;
        if self.navigation.three_dimensional {
            frame.camera3d = Some(CameraInstance3D {
                camera,
                world: self.navigation.camera_world().to_cols_array_2d(),
            });
            if frame.lights.is_empty() && frame.indirect.is_none() {
                // Unlit scenes preview with a default directional light.
                frame
                    .lights
                    .push(engine_project::lights::LightInstance3D::directional_toward(
                        "editor:preview-light",
                        [0.4, 0.7, 1.0],
                        Default::default(),
                    )?);
            }
        }
        if self.renderer.is_none() {
            self.renderer = Some(OffscreenSprites::wgpu(
                WgpuBackends::Primary,
                640,
                360,
                RenderLimits::default(),
            )?);
        }
        let renderer = self
            .renderer
            .as_mut()
            .ok_or(EditorError::Unavailable("No preview renderer"))?;
        renderer.render_scene(&frame)?;
        let image = egui::ColorImage::from_rgba_unmultiplied([640, 360], &renderer.read_rgba()?);
        if let Some(texture) = &mut self.image {
            texture.set(image, egui::TextureOptions::LINEAR);
        } else {
            self.image =
                Some(ctx.load_texture("scene preview", image, egui::TextureOptions::LINEAR));
        }
        self.picker = Default::default();
        self.picker = picking::Picker::build(&frame, &self.navigation)?;
        self.frame = Some(frame);
        self.dirty_preview = false;
        Ok(())
    }
    /// Answers a request to close the window. Nothing here waits for a running bake.
    fn handle_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) || self.close_approved {
            return;
        }
        if self.defer_close(ctx) {
            return;
        }
        if self.controller.is_dirty() || self.graph_is_dirty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close = true;
        } else if let Err(error) = self.controller.close(false) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.error = error.to_string();
        }
    }
    /// A window with a question. It never covers the toolbar, where egui would put it by itself.
    fn question_window(&self, title: &'static str) -> egui::Window<'static> {
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .constrain_to(self.question_area)
    }
    /// The answers to a question in one row. They leave the place of the button free that opened the
    /// question, so that pressing it twice answers nothing. Returns which answer was pressed.
    fn answers(&mut self, ui: &mut egui::Ui, answers: &[&str]) -> Option<usize> {
        let mut pressed = None;
        let row = egui::Rect::from_min_size(ui.cursor().min, row_size(ui, answers));
        let opener = self.asked_from.map(|rect| rect.expand(8.0));
        let taken = opener.filter(|opener| opener.intersects(row));
        // Beside the opener, or below it in a window that is too narrow for that.
        let fits = |opener: &egui::Rect| {
            opener.right() + row.width() < self.question_area.right() - row.height()
        };
        let beside = taken.filter(fits);
        if let Some(opener) = taken.filter(|opener| !fits(opener)) {
            ui.add_space(opener.bottom() - row.top());
        }
        ui.horizontal(|ui| {
            if let Some(opener) = beside {
                ui.add_space(opener.right() - row.left());
            }
            for (index, answer) in answers.iter().enumerate() {
                let button = ui.button(*answer);
                if button.clicked() {
                    pressed = Some(index);
                    // This answer can open the next question.
                    self.asked_from = Some(button.rect);
                }
            }
        });
        pressed
    }
    /// The question about unsaved changes, while it is open.
    fn close_prompt(&mut self, ctx: &egui::Context) {
        if !self.confirm_close {
            return;
        }
        self.question_window("Unsaved changes").show(ctx, |ui| {
            ui.label("Save scene and graph changes before closing?");
            let answers = ["Save and close", "Discard and close", "Cancel"];
            let result = match self.answers(ui, &answers) {
                Some(0) => self
                    .save_all_documents()
                    .and_then(|()| self.controller.close(false)),
                Some(1) => self.controller.close(true),
                Some(_) => {
                    self.confirm_close = false;
                    self.asked_from = None;
                    return;
                }
                None => return,
            };
            let success = result.is_ok();
            self.report(result);
            if success {
                self.close_approved = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                self.confirm_close = false;
            }
        });
    }
    fn world_position(&self, entity: &SceneEntity) -> Option<[f32; 3]> {
        let world = self.runtime.as_ref()?.app().world();
        let id = engine_project::runtime::find_entity(world, &entity.id)?;
        engine_project::world_transform(world, id)
            .ok()
            .map(|transform| transform.position())
    }
}

/// The size of a row of buttons with these texts.
fn row_size(ui: &egui::Ui, texts: &[&str]) -> egui::Vec2 {
    let spacing = ui.spacing();
    let widths = texts.iter().map(|text| {
        let text = egui::WidgetText::from(*text);
        let galley = text.into_galley(ui, None, f32::INFINITY, egui::TextStyle::Button);
        galley.size().x + 2.0 * spacing.button_padding.x + spacing.item_spacing.x
    });
    egui::vec2(widths.sum(), spacing.interact_size.y)
}

/// The camera of the 3D preview. A scene with lightmaps is drawn with the lighting of its own camera:
/// the maps belong to that camera's `indirect` asset and hold its exposure.
fn preview_camera(scene: &engine_project::Scene) -> Camera3D {
    let entities = scene.entities.iter();
    let has_lightmaps = |e: &SceneEntity| e.components.mesh_lightmap.is_some();
    if !entities.clone().any(has_lightmaps) {
        return Camera3D::default();
    }
    let cameras = entities.filter_map(|e| Some((&e.id, e.components.camera3d.as_ref()?)));
    // The active camera first, and the first one by ID, as in a bake.
    let shown = cameras
        .filter(|(_, camera)| camera.lighting.indirect.is_some())
        .min_by_key(|(id, camera)| (!camera.active, *id));
    Camera3D {
        lighting: shown.map_or_else(Default::default, |(_, camera)| camera.lighting.clone()),
        ..Camera3D::default()
    }
}

impl eframe::App for PortableEditor {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let was_reloading = self.controller.is_reloading_play();
        if let Err(error) = self.controller.poll() {
            self.error = error.to_string();
        } else if was_reloading
            && !self.controller.is_reloading_play()
            && self.controller.diagnostics().is_empty()
        {
            self.error.clear();
        }
        if self
            .controller
            .document()
            .is_some_and(|d| d.revision() != self.revision)
        {
            self.dirty_preview = true;
        }
        self.poll_lightmaps(&ctx);
        self.handle_close(&ctx);
        let toolbar = egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        self.question_area = ctx
            .content_rect()
            .with_min_y(toolbar.response.rect.bottom());
        egui::Panel::bottom("console")
            .min_size(90.0)
            .show(ui, |ui| {
                ui.label(self.controller.status());
                if !self.error.is_empty() {
                    ui.colored_label(egui::Color32::LIGHT_RED, &self.error);
                }
                egui::ScrollArea::vertical()
                    .max_height(70.0)
                    .show(ui, |ui| {
                        for line in self.controller.log().iter().rev().take(8) {
                            ui.label(line);
                        }
                    });
            });
        egui::Panel::left("hierarchy")
            .default_size(210.0)
            .show(ui, |ui| {
                let scroll = egui::ScrollArea::vertical().auto_shrink(false);
                scroll.show(ui, |ui| self.hierarchy(ui));
            });
        if !self.graph_view {
            egui::Panel::right("inspector")
                .default_size(300.0)
                .show(ui, |ui| {
                    let scroll = egui::ScrollArea::vertical().auto_shrink(false);
                    scroll.show(ui, |ui| self.inspector(ui));
                });
        }
        egui::CentralPanel::default().show(ui, |ui| {
            if self.graph_view {
                self.graph_panel(ui);
            } else {
                self.viewport(ui);
            }
        });
        self.lightmap_windows(&ctx);
        self.close_prompt(&ctx);
        self.disk_window(&ctx);
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }
}

#[cfg(test)]
mod tests;
