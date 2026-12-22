fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = my_game::load()?;
    engine::desktop::run(runtime, engine::desktop::RunOptions::default())?;
    Ok(())
}
