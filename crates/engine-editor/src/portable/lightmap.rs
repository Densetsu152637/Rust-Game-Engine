//! The Lightmaps window: the state of the bake, its buttons and its confirmations. Nothing here
//! waits: the host works on its own thread, and every frame takes over what it reports.
use super::*;
use crate::{
    LightmapActivity as Activity, LightmapPhase as Phase, LightmapProgress, LightmapQuality,
    LightmapState as State,
};

/// The state of the window between frames.
#[derive(Default)]
pub(super) struct LightmapPanel {
    pub open: bool,
    question: Option<Question>,
    closing: Closing,
}

/// A question that must be answered before files are deleted or replaced.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Question {
    Clear,
    Replace,
}

/// The editor window cannot close while files of the project are written, so closing is put off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Closing {
    #[default]
    No,
    /// The user is asked whether to stop the bake.
    Asked,
    /// The window closes when the task has ended.
    Waiting {
        /// Whether the task is a bake that was told to stop. That another program uses the
        /// lightmaps then does not keep the window open.
        stopped: bool,
    },
}

/// What the window says.
#[derive(Debug, PartialEq, Eq)]
struct Display {
    headline: String,
    detail: String,
    /// Whether the author has to do something.
    attention: bool,
}

impl Display {
    fn new(headline: impl Into<String>, detail: impl Into<String>, attention: bool) -> Self {
        Self {
            headline: headline.into(),
            detail: detail.into(),
            attention,
        }
    }
}

fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Reading => "reading the scene",
        Phase::Preparing => "preparing",
        Phase::Tracing => "tracing light",
        Phase::Finishing => "finishing",
    }
}

fn percent(progress: LightmapProgress) -> String {
    format!("{}.{}%", progress.permille / 10, progress.permille % 10)
}

/// Whether the open scene has anything to bake.
fn has_static_objects(controller: &EditorController) -> bool {
    controller.document().is_some_and(|document| {
        let mut entities = document.snapshot().entities.iter();
        entities.any(|entity| entity.components.lightmap_static.is_some())
    })
}

fn display(controller: &EditorController) -> Display {
    match controller.lightmap_activity() {
        Activity::Baking {
            cancelling: true, ..
        } => {
            return Display::new(
                "Cancelling",
                "The bake stops at the next step. Reading a large scene can take a while longer.",
                false,
            );
        }
        Activity::Baking { progress, .. } => {
            return Display::new(
                format!("Baking: {}", phase_name(progress.phase)),
                "You can look around and select objects. Editing, saving and playing wait until \
                 the bake has ended.",
                false,
            );
        }
        Activity::Clearing => return Display::new("Removing the bake", "", false),
        Activity::Reading => {
            return Display::new("Reading the project again", "", false);
        }
        Activity::Idle | Activity::Checking => {}
    }
    if let Some(failure) = controller.lightmap_failure() {
        let headline = if failure.is_busy() {
            "In use by another program"
        } else if failure.is_changed() {
            "Changed by another program"
        } else {
            "Failed"
        };
        let mut detail = failure.message.clone();
        if failure.is_busy() {
            detail.push_str(
                " When it has ended, choose \"Read project again\" to go on with its result.",
            );
        }
        return Display::new(headline, detail, true);
    }
    if controller.lightmap_activity() == Activity::Checking {
        return Display::new("Checking", "", false);
    }
    match controller.lightmap_state() {
        Some(state) => state_display(state, has_static_objects(controller)),
        None if controller.is_dirty() => Display::new(
            "Not known",
            "The scene has unsaved changes. The state is that of the saved scene.",
            false,
        ),
        None => Display::new("Not checked", "", false),
    }
}

fn state_display(state: State, has_static_objects: bool) -> Display {
    let (headline, detail, attention) = match state {
        State::Missing if !has_static_objects => (
            "No static objects",
            "Nothing in this scene is marked for a bake. Add a LightmapStatic component to the \
             meshes and lights that never move, then save.",
            false,
        ),
        State::Missing => (
            "Not baked",
            "The scene has static objects, but no baked light yet.",
            false,
        ),
        State::Fresh => (
            "Up to date",
            "The baked light belongs to this scene.",
            false,
        ),
        State::Stale => (
            "Out of date",
            "A static object, a static light, the sky or the exposure changed since the last bake, \
             or that bake had another quality or other settings. The game still runs, with the old \
             light.",
            true,
        ),
        State::Incomplete => (
            "Incomplete",
            "Baked files are missing or were changed, or a bake was interrupted. Bake the scene \
             again to repair it.",
            true,
        ),
        State::Supplied => (
            "Supplied by the author",
            "The scene uses lightmaps that the engine did not bake. They stay as they are unless \
             you replace them.",
            false,
        ),
    };
    Display::new(headline, detail, attention)
}

impl PortableEditor {
    /// Takes over what the host reports, and goes on with a close that waited for it.
    pub(super) fn poll_lightmaps(&mut self, ctx: &egui::Context) {
        if self.controller.poll_lightmaps() {
            // The maps can differ when the scene is the same.
            self.cancel_interaction();
            // A question about the former files has no answer any more.
            self.disk_question = None;
            self.runtime = None;
            self.dirty_preview = true;
        }
        if self.lightmaps.closing == Closing::Asked && !self.is_baking() {
            // The bake ended or was cancelled in the meantime, so there is nothing left to ask.
            self.lightmaps.closing = Closing::No;
        }
        if self.controller.is_lightmap_busy() {
            return;
        }
        if let Closing::Waiting { stopped } = std::mem::take(&mut self.lightmaps.closing) {
            let failure = self.controller.lightmap_failure();
            if failure.is_none_or(|failure| stopped && failure.is_busy()) {
                // The next frame sees this as a request to close, with the question about unsaved
                // work.
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                // A failure would go unseen.
                self.lightmaps.open = true;
            }
        }
        if self.lightmaps.open && self.controller.needs_lightmap_check() {
            // The window shows a failure to start.
            let _ = self.controller.check_lightmaps();
        }
    }

    /// Whether a bake runs that nobody has cancelled.
    fn is_baking(&self) -> bool {
        let activity = self.controller.lightmap_activity();
        matches!(activity, Activity::Baking { cancelling, .. } if !cancelling)
    }

    /// Puts off a close while files of the project are written. Asks before a bake is stopped.
    pub(super) fn defer_close(&mut self, ctx: &egui::Context) -> bool {
        if !self.controller.is_lightmap_busy() {
            return false;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        if self.lightmaps.closing == Closing::No {
            self.lightmaps.closing = if self.is_baking() {
                Closing::Asked
            } else {
                let activity = self.controller.lightmap_activity();
                Closing::Waiting {
                    stopped: matches!(activity, Activity::Baking { .. }),
                }
            };
        }
        true
    }

    /// The button of the toolbar. A host without the baker does not get one.
    pub(super) fn lightmap_button(&mut self, ui: &mut egui::Ui) {
        if !self.controller.offers_lightmaps() {
            return;
        }
        ui.toggle_value(&mut self.lightmaps.open, "Lightmaps");
        if let Activity::Baking {
            progress,
            cancelling,
        } = self.controller.lightmap_activity()
        {
            ui.label(if cancelling {
                "Cancelling the bake".to_owned()
            } else {
                format!(
                    "Baking: {} {}",
                    phase_name(progress.phase),
                    percent(progress)
                )
            });
        }
    }

    pub(super) fn lightmap_windows(&mut self, ctx: &egui::Context) {
        let mut open = self.lightmaps.open;
        egui::Window::new("Lightmaps")
            .open(&mut open)
            .default_pos([240.0, 110.0])
            .default_width(360.0)
            .show(ctx, |ui| self.lightmap_panel(ui));
        self.lightmaps.open = open;
        if let Some(question) = self.lightmaps.question {
            self.lightmap_question(ctx, question);
        }
        self.closing_window(ctx);
    }

    fn lightmap_panel(&mut self, ui: &mut egui::Ui) {
        let shown = display(&self.controller);
        if shown.attention {
            ui.colored_label(ui.visuals().warn_fg_color, &shown.headline);
        } else {
            ui.strong(&shown.headline);
        }
        if !shown.detail.is_empty() {
            ui.label(&shown.detail);
        }
        if let Activity::Baking { progress, .. } = self.controller.lightmap_activity() {
            let done = f32::from(progress.permille) / 1000.0;
            ui.add(egui::ProgressBar::new(done).text(percent(progress)));
        }
        if let Some(notice) = self.controller.lightmap_notice() {
            ui.label(notice);
        }
        if !self.controller.lightmap_notes().is_empty() {
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(160.0)
                .show(ui, |ui| {
                    for note in self.controller.lightmap_notes() {
                        ui.label(note);
                    }
                });
        }
        ui.separator();
        self.lightmap_quality(ui);
        self.lightmap_actions(ui);
        // The headline says it while a task is running.
        if self.controller.lightmap_activity() == Activity::Idle
            && let Some(reason) = self.controller.lightmap_refusal()
        {
            ui.label(format!("A bake cannot start: {reason}."));
        }
        ui.small(
            "A bake writes the scene file. When it changes the scene, the scene is read again: the \
             selection stays, the undo history is cleared.",
        );
    }

    fn lightmap_quality(&mut self, ui: &mut egui::Ui) {
        let mut quality = self.controller.lightmap_quality();
        let idle = self.controller.lightmap_activity() == Activity::Idle;
        ui.add_enabled_ui(idle, |ui| {
            ui.horizontal(|ui| {
                ui.label("Quality");
                ui.radio_value(&mut quality, LightmapQuality::Draft, "Draft");
                ui.radio_value(&mut quality, LightmapQuality::Final, "Final");
            });
        });
        if quality != self.controller.lightmap_quality() {
            self.controller.set_lightmap_quality(quality);
        }
    }

    fn lightmap_actions(&mut self, ui: &mut egui::Ui) {
        let activity = self.controller.lightmap_activity();
        let state = self.controller.lightmap_state();
        let ready = self.controller.lightmap_refusal().is_none();
        let nothing = state == Some(State::Missing) && !has_static_objects(&self.controller);
        ui.horizontal_wrapped(|ui| {
            if let Activity::Baking { cancelling, .. } = activity {
                let cancel = egui::Button::new("Cancel bake");
                if ui.add_enabled(!cancelling, cancel).clicked() {
                    let result = self.controller.cancel_lightmaps();
                    self.report(result);
                }
                return;
            }
            let label = match state {
                Some(State::Fresh) => "Bake again",
                Some(State::Supplied) => "Replace and bake...",
                _ => "Bake",
            };
            if ui
                .add_enabled(ready && !nothing, egui::Button::new(label))
                .clicked()
            {
                if state == Some(State::Supplied) {
                    self.lightmaps.question = Some(Question::Replace);
                } else {
                    self.start_bake(state == Some(State::Fresh), false);
                }
            }
            // After a failure the state is unknown, and removing the bake can be the way out.
            let clearable = match state {
                Some(State::Fresh | State::Stale | State::Incomplete) => true,
                Some(State::Missing | State::Supplied) => false,
                None => self.controller.lightmap_failure().is_some(),
            };
            if ui
                .add_enabled(ready && clearable, egui::Button::new("Remove bake..."))
                .clicked()
            {
                self.lightmaps.question = Some(Question::Clear);
            }
            if ui
                .add_enabled(ready, egui::Button::new("Check again"))
                .clicked()
            {
                let result = self.controller.check_lightmaps();
                self.report(result);
            }
            let outdated = self.controller.is_document_outdated();
            let failure = self.controller.lightmap_failure();
            let elsewhere = failure.is_some_and(|found| found.is_busy() || found.is_changed());
            if activity == Activity::Idle
                && (outdated || elsewhere)
                && ui.button("Read project again").clicked()
            {
                if self.controller.is_dirty() {
                    self.disk_question = Some(disk::Question::ReadAgain);
                } else {
                    let result = self.controller.read_project_again();
                    self.report(result);
                }
            }
        });
    }

    fn start_bake(&mut self, force: bool, replace_supplied: bool) {
        // A drag that is not finished would be refused at its end.
        self.cancel_interaction();
        let result = self.controller.bake_lightmaps(force, replace_supplied);
        self.report(result);
    }

    fn lightmap_question(&mut self, ctx: &egui::Context, question: Question) {
        let (title, text, action) = match question {
            Question::Clear => (
                "Remove the bake?",
                "This deletes the baked lightmap files and gives the scene back the lighting it had \
                 before its first bake. It cannot be undone; you can bake again.",
                "Delete the bake",
            ),
            Question::Replace => (
                "Replace the supplied lightmaps?",
                "The bake replaces the lightmaps and bindings that the engine did not bake. Their \
                 files stay, and \"Remove bake...\" puts them back.",
                "Replace them",
            ),
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(text);
                ui.horizontal(|ui| {
                    if ui.button(action).clicked() {
                        self.lightmaps.question = None;
                        match question {
                            Question::Clear => {
                                self.cancel_interaction();
                                let result = self.controller.clear_lightmaps();
                                self.report(result);
                            }
                            Question::Replace => self.start_bake(false, true),
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.lightmaps.question = None;
                    }
                });
            });
    }

    fn closing_window(&mut self, ctx: &egui::Context) {
        let asked = match self.lightmaps.closing {
            Closing::No => return,
            Closing::Asked => true,
            Closing::Waiting { .. } => false,
        };
        egui::Window::new("Closing the editor")
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                if !asked {
                    ui.label("The window closes when the lightmap task has ended.");
                    return;
                }
                ui.label("A lightmap bake is running. Stop it and close? Its work so far is lost.");
                ui.horizontal(|ui| {
                    if ui.button("Stop and close").clicked() {
                        let result = self.controller.cancel_lightmaps();
                        if result.is_ok() {
                            self.lightmaps.closing = Closing::Waiting { stopped: true };
                        }
                        self.report(result);
                    }
                    if ui.button("Keep baking").clicked() {
                        self.lightmaps.closing = Closing::No;
                    }
                });
            });
    }
}

#[cfg(test)]
pub(super) mod tests;
