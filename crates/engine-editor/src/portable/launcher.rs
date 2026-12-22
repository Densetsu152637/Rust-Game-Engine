//! The window `engine editor` opens without a manifest: recent projects, a native file
//! dialog and a manifest path field. It turns into the editor once a project loads.

use super::{PortableEditor, recent::RecentProjects, run_window};
use crate::{EditorController, PlayHost};
use eframe::egui;
use engine_core::Result;
use std::{
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
};

pub fn run(host: Box<dyn PlayHost>) -> Result<()> {
    let launcher = Launcher::new(EditorController::new(host), RecentProjects::for_user());
    run_window(move || launcher)
}

/// The answer of an open file dialog, polled once per frame so the frame loop never waits.
type Pick = Pin<Box<dyn Future<Output = Option<rfd::FileHandle>>>>;

/// Wakes the UI when the dialog answers.
struct Repaint(egui::Context);

impl Wake for Repaint {
    fn wake(self: Arc<Self>) {
        self.0.request_repaint();
    }
}

struct Launcher {
    /// Present until a project opens, when it moves into `editor`.
    controller: Option<EditorController>,
    editor: Option<Box<PortableEditor>>,
    recent: RecentProjects,
    path: String,
    error: String,
    dialog: Option<Pick>,
    /// The path field and its open button.
    #[cfg(test)]
    control_rects: Option<[egui::Rect; 2]>,
}

/// What the user asked for in one frame.
enum Request {
    Browse,
    Open(PathBuf),
}

impl Launcher {
    fn new(controller: EditorController, recent: RecentProjects) -> Self {
        Self {
            controller: Some(controller),
            editor: None,
            recent,
            path: String::new(),
            error: String::new(),
            dialog: None,
            #[cfg(test)]
            control_rects: None,
        }
    }

    /// Loads `manifest` as `engine editor <manifest>` does. On failure the launcher stays
    /// and shows why; on success the project joins the recent list.
    fn open(&mut self, manifest: &Path) {
        let Some(mut controller) = self.controller.take() else {
            return;
        };
        if let Err(error) = controller.open(manifest, false) {
            self.error = format!("{error:#}");
            self.controller = Some(controller);
            return;
        }
        let mut editor = PortableEditor::new(controller);
        if let Err(error) = self.recent.record(manifest)
            && editor.error.is_empty()
        {
            editor.error = format!("Recent projects were not saved: {error:#}");
        }
        self.editor = Some(Box::new(editor));
    }

    /// Shows the native dialog without waiting for it. Must run on the UI thread.
    fn browse(&mut self, frame: &eframe::Frame) {
        let pick = rfd::AsyncFileDialog::new()
            .set_title("Open project")
            .add_filter("Project manifest (project.json)", &["json"])
            .set_file_name("project.json")
            .set_parent(frame)
            .pick_file();
        self.dialog = Some(Box::pin(pick));
    }

    fn poll_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        let waker = Waker::from(Arc::new(Repaint(ctx.clone())));
        let Poll::Ready(choice) = dialog.as_mut().poll(&mut Context::from_waker(&waker)) else {
            return;
        };
        self.dialog = None;
        if let Some(file) = choice {
            self.open(file.path());
        }
    }

    fn show(&mut self, ui: &mut egui::Ui) -> Option<Request> {
        let mut request = None;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Open a project");
            ui.add_enabled_ui(self.dialog.is_none(), |ui| {
                if ui.button("Open project...").clicked() {
                    request = Some(Request::Browse);
                }
                ui.separator();
                ui.label("Manifest path");
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.path).hint_text("path/to/project.json"),
                );
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let typed = self.path.trim();
                let button = ui.add_enabled(!typed.is_empty(), egui::Button::new("Open"));
                if !typed.is_empty() && (entered || button.clicked()) {
                    request = Some(Request::Open(PathBuf::from(typed)));
                }
                #[cfg(test)]
                {
                    self.control_rects = Some([field.rect, button.rect]);
                }
                ui.separator();
                ui.label("Recent projects");
                if self.recent.entries().is_empty() {
                    ui.weak("None yet");
                }
                for manifest in self.recent.entries() {
                    if ui.button(label(manifest)).clicked() {
                        request = Some(Request::Open(manifest.clone()));
                    }
                }
            });
            if !self.error.is_empty() {
                ui.colored_label(egui::Color32::LIGHT_RED, &self.error);
            }
        });
        request
    }
}

/// `path` for display, without the verbatim prefix Windows canonical drive paths carry.
fn label(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\")
        .filter(|rest| !rest.starts_with("UNC\\"))
        .unwrap_or(&text)
        .to_owned()
}

impl eframe::App for Launcher {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if let Some(editor) = &mut self.editor {
            return eframe::App::ui(editor.as_mut(), ui, frame);
        }
        let ctx = ui.ctx().clone();
        self.poll_dialog(&ctx);
        if self.editor.is_none() {
            match self.show(ui) {
                Some(Request::Browse) => self.browse(frame),
                Some(Request::Open(manifest)) => self.open(&manifest),
                None => return,
            }
        }
        // Draws the editor, or makes the first poll that starts a new dialog.
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests;
