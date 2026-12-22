//! Bounded native smoke exercise of the control command paths.
use super::*;

impl Ui {
    pub(super) fn exercise_controls(&self) -> Result<NativeSmokeReport> {
        let Some(count) = self
            .controller
            .borrow()
            .document()
            .map(|document| document.snapshot().entities.len())
        else {
            return failed(format!(
                "smoke project failed to open: {}",
                self.controller.borrow().status()
            ));
        };
        if count == 0 {
            return failed("native smoke requires at least one authored entity");
        }
        self.check_controls()?;
        // SAFETY: All stored handles are children of this window.
        unsafe {
            SendMessageW(self.control(ENTITIES), LB_SETCURSEL, 0, 0);
            SendMessageW(
                self.window.get(),
                WM_COMMAND,
                ENTITIES | ((LBN_SELCHANGE as usize) << 16),
                self.control(ENTITIES) as LPARAM,
            );
        }
        let initial_revision = self.revision()?;
        let x = text(self.control(POS_X)).parse::<f32>()? + 1.0;
        set_text(self.control(POS_X), &x.to_string());
        // SAFETY: Exercises the same native WM_COMMAND dispatch as a user click.
        unsafe {
            SendMessageW(self.window.get(), WM_COMMAND, APPLY_POSITION, 0);
        }
        if self.revision()? == initial_revision {
            return failed("position command did not edit the selected entity");
        }
        // SAFETY: Same dispatch path as the position command above.
        unsafe {
            SendMessageW(self.window.get(), WM_COMMAND, UNDO, 0);
        }
        if self.revision()? != initial_revision {
            return failed("native undo did not restore the authored scene");
        }
        let picker_edit_applied = self.exercise_pickers()?;
        Ok(NativeSmokeReport {
            controls_created: self.controls.borrow().all.len(),
            entities_listed: count,
            picker_edit_applied,
            window_closed: false,
        })
    }

    fn revision(&self) -> Result<String> {
        let controller = self.controller.borrow();
        let document = controller
            .document()
            .ok_or(EditorError::Unavailable("no project open"))?;
        Ok(document.revision().to_owned())
    }

    /// Every child control exists and has a non-empty rectangle.
    fn check_controls(&self) -> Result<()> {
        let mut rectangle = RECT::default();
        // SAFETY: RECT is valid and all stored handles are children of this window.
        unsafe {
            for handle in &self.controls.borrow().all {
                if IsWindow(*handle) == 0 {
                    return failed("native child control is invalid");
                }
                if GetWindowRect(*handle, &mut rectangle) == 0
                    || rectangle.right <= rectangle.left
                    || rectangle.bottom <= rectangle.top
                {
                    return failed("native control has empty geometry");
                }
            }
        }
        Ok(())
    }

    /// Picks another asset in every picker that offers one; reports whether any did.
    fn exercise_pickers(&self) -> Result<bool> {
        let mut picker_edit_applied = false;
        for picker in [SCRIPT, MESH, TEXTURE] {
            // SAFETY: Each picker is a live native combobox.
            unsafe {
                if SendMessageW(self.control(picker), CB_GETCOUNT, 0, 0) > 1 {
                    let selected = SendMessageW(self.control(picker), CB_GETCURSEL, 0, 0);
                    let choice = if selected == 1 && picker == SCRIPT {
                        0
                    } else {
                        1
                    };
                    SendMessageW(self.control(picker), CB_SETCURSEL, choice, 0);
                    SendMessageW(
                        self.window.get(),
                        WM_COMMAND,
                        picker | ((CBN_SELCHANGE as usize) << 16),
                        self.control(picker) as LPARAM,
                    );
                    if !self.controller.borrow().diagnostics().is_empty() {
                        return failed(format!(
                            "native picker edit failed: {:?}",
                            self.controller.borrow().diagnostics()
                        ));
                    }
                    picker_edit_applied = true;
                }
            }
        }
        Ok(picker_edit_applied)
    }
}

fn failed<T>(message: impl Into<String>) -> Result<T> {
    Err(EditorError::Smoke(message.into()).into())
}
