//! The questions after a save that wrote nothing because another program had changed the project.
use super::*;
use std::path::PathBuf;

/// A question about files that another program changed. Both ways to go on lose something, so each
/// is confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Question {
    /// Which version stays. Names the changed file.
    Choose(PathBuf),
    /// Whether to drop the open scene.
    ReadAgain,
    /// Whether to drop the change in this file.
    Overwrite(PathBuf),
}

impl PortableEditor {
    pub(super) fn disk_window(&mut self, ctx: &egui::Context) {
        let Some(question) = self.disk_question.clone() else {
            return;
        };
        let (title, text) = match &question {
            Question::Choose(file) => (
                "Changed by another program",
                format!(
                    "Another program changed {} after it was read here. Nothing was saved. Which \
                     version do you want to keep?",
                    file.display()
                ),
            ),
            Question::ReadAgain => (
                "Drop your changes?",
                "The project is read again from disk. Unsaved scene changes and the undo history are \
                 lost, and a running game is stopped."
                    .to_owned(),
            ),
            Question::Overwrite(file) => (
                "Overwrite the scene file?",
                format!(
                    "The scene file gets the scene as it is here. What another program wrote into it, \
                     for example a lightmap bake, is lost. The changed file is {}; only the scene \
                     file is written.",
                    file.display()
                ),
            ),
        };
        // One window for all of them, so that the confirmation appears where the answer was given.
        self.question_window(title)
            .id(egui::Id::unique("disk question"))
            .show(ctx, |ui| {
                ui.label(text);
                // Buttons of their own for each question: the keyboard focus must not stay on the
                // button in the same place, or a second press would confirm.
                ui.push_id(title, |ui| self.disk_answers(ui, question));
            });
    }

    fn disk_answers(&mut self, ui: &mut egui::Ui, question: Question) {
        match question {
            Question::Choose(file) => {
                let answers = ["Use the version on disk...", "Keep my version...", "Cancel"];
                match self.answers(ui, &answers) {
                    Some(0) => self.disk_question = Some(Question::ReadAgain),
                    Some(1) => self.disk_question = Some(Question::Overwrite(file)),
                    Some(_) => self.disk_question = None,
                    None => {}
                }
            }
            Question::ReadAgain => match self.answers(ui, &["Drop my changes", "Cancel"]) {
                Some(0) => self.go_on(|controller| controller.reload(true)),
                Some(_) => self.disk_question = None,
                None => {}
            },
            Question::Overwrite(_) => match self.answers(ui, &["Overwrite", "Cancel"]) {
                Some(0) => self.go_on(EditorController::save_over_changes),
                Some(_) => self.disk_question = None,
                None => {}
            },
        }
        if self.disk_question.is_none() {
            self.asked_from = None;
        }
    }

    /// Carries out the confirmed answer. The preview is built anew, because assets can differ too.
    fn go_on(&mut self, answer: impl FnOnce(&mut EditorController) -> Result<()>) {
        self.disk_question = None;
        self.cancel_interaction();
        let result = answer(&mut self.controller);
        if result.is_ok() {
            self.runtime = None;
        }
        self.report(result);
    }
}

#[cfg(test)]
mod tests;
