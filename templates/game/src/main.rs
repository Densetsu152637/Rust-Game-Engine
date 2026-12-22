fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = my_game::load()?;
    let options = engine::desktop::RunOptions {
        pipelined: runtime.project().threading.render_thread,
        ..Default::default()
    };
    engine::desktop::run(runtime, options)?;
    Ok(())
}
