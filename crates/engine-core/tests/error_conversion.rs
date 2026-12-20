//! Conversions of `engine_core::Error`: foreign `thiserror` enums in through `?`,
//! out through `IntoStdError::into_std` into `anyhow` and `Box<dyn Error>`, and the
//! round trip back, under both `engine_core::Result` aliases.

use engine_core::{Context, EngineApp, Error, ErrorKind, IntoStdError};

#[derive(Debug, thiserror::Error)]
enum AssetError {
    #[error("asset `{0}` is missing")]
    Missing(String),
}

fn load(name: &str) -> Result<u32, AssetError> {
    Err(AssetError::Missing(name.to_owned()))
}

fn load_level() -> Result<u32, Error> {
    let raw = load("level.ron")?;
    Ok(raw)
}

fn load_level_with_context() -> Result<u32, Error> {
    let raw = load("level.ron").context("loading the first level")?;
    Ok(raw)
}

#[test]
fn foreign_thiserror_enum_converts_through_question_mark() {
    let error = load_level().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::External);
    assert_eq!(error.to_string(), "asset `level.ron` is missing");
    assert!(error.source().is_none());
    assert_eq!(error.chain().count(), 1);
}

#[test]
fn context_adds_an_outer_layer_and_keeps_the_foreign_cause() {
    let error = load_level_with_context().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::External);
    assert_eq!(error.to_string(), "loading the first level");
    let chain: Vec<String> = error.chain().map(ToString::to_string).collect();
    assert_eq!(
        chain,
        ["loading the first level", "asset `level.ron` is missing"]
    );
    let cause = error.source().expect("context keeps the cause");
    assert!(cause.downcast_ref::<AssetError>().is_some());
    assert_eq!(
        format!("{error:#}"),
        "loading the first level: asset `level.ron` is missing"
    );
    assert!(format!("{error:?}").contains("Caused by:"));
}

#[test]
fn option_context_and_msg_build_message_errors() {
    let missing: Option<u32> = None;
    let error = missing.with_context(|| "no spawn point").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Message);
    assert_eq!(error.to_string(), "no spawn point");
    assert_eq!(Error::msg("boom").kind(), ErrorKind::Message);
    let typed = Error::new(ErrorKind::InvalidState, "not running").context("ticking");
    assert_eq!(typed.kind(), ErrorKind::InvalidState);
}

#[test]
fn deref_and_as_ref_expose_the_outermost_error() {
    let error = load_level_with_context().unwrap_err();
    let as_dyn: &(dyn std::error::Error + Send + Sync) = error.as_ref();
    assert_eq!(as_dyn.to_string(), "loading the first level");
    assert_eq!(error.as_dyn_error().to_string(), "loading the first level");
    assert!((*error).source().is_some());
}

fn into_anyhow() -> anyhow::Result<u32> {
    let value = load_level_with_context().map_err(IntoStdError::into_std)?;
    Ok(value)
}

#[test]
fn into_std_flows_into_anyhow_with_the_whole_chain() {
    let error = into_anyhow().unwrap_err();
    assert_eq!(error.to_string(), "loading the first level");
    let messages: Vec<String> = error.chain().map(ToString::to_string).collect();
    assert_eq!(
        messages,
        ["loading the first level", "asset `level.ron` is missing"]
    );
    assert!(
        error
            .chain()
            .any(|cause| cause.downcast_ref::<AssetError>().is_some())
    );
}

fn into_boxed() -> Result<u32, Box<dyn std::error::Error + Send + Sync>> {
    let value = load_level_with_context()?;
    Ok(value)
}

#[test]
fn question_mark_flows_into_boxed_std_error() {
    let error = into_boxed().unwrap_err();
    assert_eq!(error.to_string(), "loading the first level");
    let cause = error.source().expect("the box keeps the cause");
    assert!(cause.downcast_ref::<AssetError>().is_some());
}

#[test]
fn round_trip_through_into_std_keeps_kind_and_chain() {
    let err = Error::new(ErrorKind::InvalidInput, "dt must be positive").context("ticking");
    let kind = err.kind();
    let message = err.to_string();
    let chain_len = err.chain().count();
    let back: Error = err.into_std().into();
    assert_eq!(back.kind(), kind);
    assert_eq!(back.to_string(), message);
    assert_eq!(back.chain().count(), chain_len);

    let boxed: Box<dyn std::error::Error + Send + Sync> = back.into();
    assert_eq!(boxed.to_string(), message);
}

#[test]
fn from_anyhow_bridges_with_the_chain() {
    let error = Error::from_anyhow(anyhow::anyhow!("inner").context("outer"));
    assert_eq!(error.kind(), ErrorKind::External);
    let messages: Vec<String> = error.chain().map(ToString::to_string).collect();
    assert_eq!(messages, ["outer", "inner"]);
}

const DT: f32 = 1.0 / 60.0;

// Regression guard: the typed alias is switched only by the `engine_typed_result`
// rustc cfg, never by a Cargo feature, so builds with `--all-features` (CI's
// all-features clippy compiles this file) keep the anyhow alias for unmigrated crates.
// The identity fn fails to compile if the default alias is anything else.
#[cfg(not(engine_typed_result))]
const _DEFAULT_ALIAS_IS_ANYHOW: fn(engine_core::Result<()>) -> anyhow::Result<()> =
    std::convert::identity;

#[cfg(not(engine_typed_result))]
#[test]
fn default_alias_is_anyhow_without_the_cfg() {
    fn error_type<T, E: 'static>(_: &std::result::Result<T, E>) -> std::any::TypeId {
        std::any::TypeId::of::<E>()
    }
    let result: engine_core::Result<()> = Ok(());
    assert_eq!(error_type(&result), std::any::TypeId::of::<anyhow::Error>());
}

#[cfg(engine_typed_result)]
#[test]
fn typed_engine_app_api_returns_engine_errors() {
    let mut app = EngineApp::new();
    let ok: Result<(), engine_core::Error> = app.tick(DT);
    assert!(ok.is_ok());
    let error = app
        .tick_with_post_update(DT, |_| Err(engine_core::Error::msg("boom")))
        .unwrap_err();
    assert_eq!(error.to_string(), "boom");
    assert_eq!(error.kind(), ErrorKind::Message);
}

#[cfg(engine_typed_result)]
fn failing(_: &mut engine_core::bevy_ecs::world::World) -> engine_core::Result<()> {
    Err(engine_core::Error::msg("boom"))
}

#[cfg(not(engine_typed_result))]
fn failing(_: &mut engine_core::bevy_ecs::world::World) -> engine_core::Result<()> {
    Err(anyhow::anyhow!("boom"))
}

fn tick_from_anyhow(app: &mut EngineApp) -> anyhow::Result<()> {
    app.tick_with_post_update(DT, failing)
        .map_err(IntoStdError::into_std)?;
    Ok(())
}

#[test]
fn into_std_call_site_pattern_works_under_the_active_alias() {
    let mut app = EngineApp::new();
    let error = tick_from_anyhow(&mut app).unwrap_err();
    assert_eq!(error.to_string(), "boom");
}

fn read_config(fail_at: u8) -> engine_core::Result<u32> {
    if fail_at == 0 {
        // `?` converts under either alias; `.into()` would trip clippy's
        // `useless_conversion` under `engine_typed_result`.
        Err(Error::msg("config disabled"))?;
    }
    let spawn: Option<u32> = (fail_at != 1).then_some(3);
    let spawn = spawn.context("no spawn point")?;
    let io: std::io::Result<u32> = if fail_at == 2 {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "config.ron",
        ))
    } else {
        Ok(4)
    };
    let size = io.context("reading config")?;
    let level = if fail_at == 3 { load_level()? } else { 5 };
    Ok(spawn + size + level)
}

#[test]
fn engine_result_code_compiles_under_the_active_alias() {
    assert_eq!(read_config(9).unwrap(), 12);
    let messages = [
        (0, "config disabled"),
        (1, "no spawn point"),
        (2, "reading config"),
        (3, "asset `level.ron` is missing"),
    ];
    for (fail_at, message) in messages {
        let error = read_config(fail_at).unwrap_err();
        assert_eq!(error.to_string(), message);
    }
    let io_error = read_config(2).unwrap_err();
    let cause = io_error.chain().nth(1).expect("context keeps the io cause");
    assert!(cause.downcast_ref::<std::io::Error>().is_some());
}

fn tick_with_context(app: &mut EngineApp) -> engine_core::Result<()> {
    app.tick(f32::NAN)
        .map_err(IntoStdError::into_std)
        .context("ticking the app")?;
    Ok(())
}

#[test]
fn context_on_an_engine_result_goes_through_into_std() {
    let error = tick_with_context(&mut EngineApp::new()).unwrap_err();
    assert_eq!(error.to_string(), "ticking the app");
    assert!(format!("{error:#}").contains("dt must be finite"));
}

mod through_the_prelude {
    use engine_core::prelude::*;

    fn context_resolves() -> Result<u32, Error> {
        let parsed: std::result::Result<u32, std::num::ParseIntError> = "x".parse();
        let from_option = Some(1).context("missing")?;
        let from_result = parsed.context("parsing").unwrap_or(from_option);
        Ok(from_result)
    }

    #[test]
    fn prelude_context_shadows_the_bevy_context_ext() {
        assert_eq!(context_resolves().unwrap(), 1);
        let none: Option<u32> = None;
        assert_eq!(none.context("missing").unwrap_err().to_string(), "missing");
    }
}

mod bevy_context_ext_escape_hatch {
    use engine_core::bevy_ecs::error::{BevyError, ContextExt};
    use engine_core::prelude::*;

    #[test]
    fn explicit_import_selects_bevys_context() {
        let failing: std::result::Result<u32, BevyError> = Err(BevyError::from("inner"));
        let wrapped: std::result::Result<u32, BevyError> = failing.context("outer");
        let error = wrapped.unwrap_err();
        assert!(format!("{error}").contains("outer"));
        // The rest of the prelude stays usable beside the explicit bevy import.
        let engine = Error::msg("still in scope");
        assert_eq!(engine.to_string(), "still in scope");
    }
}
