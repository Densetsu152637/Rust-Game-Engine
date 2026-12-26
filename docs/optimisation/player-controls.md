# Selecting playback devices and controllers

The windowed runner installs two game resources before startup. Use them from
game systems with mutable resource access. Headless runs keep offline audio and
do not install these device services.

## Controllers

Read `engine_desktop::Controllers::connected()` after the first input poll.
Each entry pairs a session slot with a display name. Pass the slot to
`select(slot)`. A false result means the slot was absent from the last poll.
The latest accepted request takes effect on the next tick if still connected.
Check `active()` for the result. Slots can be reused across connections.

The first connected controller supplies input until selected otherwise or
removed. Removal falls back to the first remaining pad. Replacement or a
disconnect and reconnect within one poll inserts a disconnected sample to
cancel latched actions. Release buttons held on arrival before pressing them
again. This also protects raw remapping capture. Analog bindings retain the
mapper's deadzone and reconnect handling.

## Playback

Call `engine_desktop::output_devices()` when opening or refreshing a device
picker. The call queries native hardware and can fail. Show `AudioOutput::name()`
and distinguish identical labels with `id()`. Pass the chosen value to
`OutputSelection::select(Some(output))` or use `select(None)` for the system
default. The windowed runner opens the latest request on the next redraw.
Read `selected()` and `error()` afterward. A failed switch leaves the previous
stream in place. The runner still requires a working default on startup.

Custom hosts can use `engine_audio::AudioEngine::device_on` for initial selection,
`select_output` for live changes and `recover_output` on the owning thread.
Opening is synchronous. Outputs must support stereo at the mixer rate.
Switching preserves the mixer and its controls but can introduce a pause.
A native removal notification suspends playback until recovery opens the
current default. The windowed runner retries failed recovery once per second
while redrawing. It reports unresolved loss on shutdown. Other fatal stream
errors still stop the run. Recovery depends on backend removal notifications.

The regression tests simulate controller transitions and stream opening,
failure and recovery. Hardware testing should include two identical controller
models and a USB output removed during playback. Physical devices remain
unverified.
