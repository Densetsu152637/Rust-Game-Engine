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
        engine::desktop::run(
            programmable_world::load()?,
            engine::desktop::RunOptions::default(),
        )?;
        Ok(())
    }
    #[cfg(not(feature = "desktop"))]
    {
        Err(Error::msg("Window mode requires cargo run --features desktop -- --window").into())
    }
}
