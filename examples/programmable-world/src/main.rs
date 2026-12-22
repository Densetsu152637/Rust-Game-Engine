use engine::core::Error;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.is_empty() || args == ["--headless"] {
        programmable_world::run_headless()?;
        return Ok(());
    }
    if args != ["--window"] {
        return Err(Error::msg("Usage: programmable-world [--headless|--window]").into());
    }
    #[cfg(feature = "desktop")]
    {
        let runtime = programmable_world::load()?;
        let options = engine::desktop::RunOptions {
            pipelined: runtime.project().threading.render_thread,
            ..Default::default()
        };
        engine::desktop::run(runtime, options)?;
        Ok(())
    }
    #[cfg(not(feature = "desktop"))]
    {
        Err(Error::msg("Window mode requires cargo run --features desktop -- --window").into())
    }
}
