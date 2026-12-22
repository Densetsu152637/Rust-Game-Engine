//! Converts engine-core failures into this crate's `anyhow` errors.

use engine_core::IntoStdError;
use engine_project::HostServiceExit;

/// `error` as an `anyhow::Error` with the same message and source chain.
///
/// An `engine_project::Error` or [`HostServiceExit`] that is the outermost error stays
/// downcastable, because the exit code and the reported diagnostics depend on it. Any
/// other error, one of these two under a context layer included, is wrapped.
pub(crate) fn into_anyhow(error: engine_core::Error) -> anyhow::Error {
    let outermost = error.as_dyn_error();
    if let Some(project) = outermost.downcast_ref::<engine_project::Error>() {
        return project.clone().into();
    }
    if let Some(exit) = outermost.downcast_ref::<HostServiceExit>() {
        return exit.clone().into();
    }
    error.into_std().into()
}

#[cfg(test)]
mod tests {
    use super::into_anyhow;
    use engine_core::{Context, Error};
    use engine_project::HostServiceExit;

    #[test]
    fn a_project_error_keeps_its_diagnostics() {
        let project = engine_project::Error::new("command.arguments", "no such scene");
        let error = into_anyhow(Error::from(project));
        assert_eq!(error.to_string(), "command.arguments: no such scene");
        let project = error.downcast_ref::<engine_project::Error>().unwrap();
        assert_eq!(project.diagnostics[0].code, "command.arguments");
    }

    #[test]
    fn a_host_service_exit_keeps_its_code() {
        let exit = HostServiceExit {
            code: 7,
            message: "relaunching".into(),
        };
        let error = into_anyhow(Error::from(exit.clone()));
        assert_eq!(error.downcast_ref::<HostServiceExit>(), Some(&exit));
    }

    #[test]
    fn other_errors_keep_the_message_and_chain() {
        let failed: Result<(), std::io::Error> = Err(std::io::Error::other("disk full"));
        let error = into_anyhow(failed.context("writing the save").unwrap_err());
        assert_eq!(error.to_string(), "writing the save");
        assert_eq!(format!("{error:#}"), "writing the save: disk full");
    }
}
