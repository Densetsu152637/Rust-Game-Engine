# Portable scene editor

`engine editor <manifest>` opens an egui/eframe desktop shell using the existing
revision-aware `EditorController` and Cargo-backed `PlayHost`. The UI targets
Windows, Linux and macOS; build and interactive verification on each platform
must be reported separately. The legacy Win32 smoke entry point remains for its
existing control tests.

## Launcher

`engine editor` with no argument opens a launcher instead of a project. It offers:

- **Open project...**, the platform's native file dialog, filtered to JSON files with
  `project.json` as the suggested name;
- a manifest path field, opened with **Open** or Enter;
- the recent projects, newest first.

Each choice is loaded by the same loader as `engine editor <manifest>`. A project that
does not load is reported in the launcher; one that loads continues in the same window
as the editor. The dialog runs without blocking the window's frame loop.

The recent list holds at most 10 canonical manifest paths as a JSON array in
`editor/recent.json` under the per-user data directory (`LOCALAPPDATA` on Windows,
`~/Library/Application Support` on macOS, `XDG_DATA_HOME` or else `~/.local/share`
elsewhere). Only the launcher writes it, after a successful open. The file is treated as
untrusted: a file over 64 KiB or one that does not parse reads as an empty list, only its
first 10 entries are examined, and entries that are relative or name no file are dropped.

On Linux the dialog uses the XDG desktop portal (`xdg-desktop-portal`), falling back to
`zenity`; building it needs no GTK development packages. It is not attached to the editor
window on Wayland. Without a working dialog, use the path field.

## Editor window

The hierarchy and inspector edit the same `SceneDocument` model used by MCP.
Position, quaternion rotation and scale have numeric controls. The validated
entity JSON editor exposes all authored components, including custom registered
component data. Asset IDs and diagnostics are visible beside the viewport.
Save, undo and redo retain document revision checks. Play compiles and launches
an isolated project snapshot, preserving the existing external-process boundary.
Once play is running, **Reload game** compiles current Rust sources and prepares
the latest authored scene, including unsaved edits, while the old game continues.
**Cancel reload** discards a pending candidate. Successful replacement shuts down
the old game and restarts runtime state from the new snapshot. Compilation or
readiness errors keep a still-running old game active and appear in the console;
failed teardown or activation ends play. This action does not reload scene files
from disk or transfer live runtime state. See [Native hot reload](editor-hot-reload.md)
for failure guarantees and private save isolation.

The scene viewport renders through `OffscreenSprites::render_scene`, including
actual 3D materials and custom WGSL. It reads the GPU result into an egui texture
after edits or camera motion. Its initial resolution is 640×360; this transfer
path prioritizes compatibility and is not a low-latency GPU texture bridge.
Preview construction does not start or tick gameplay callbacks.

Choose 2D or 3D in the toolbar. Right drag orbits the 3D camera, middle drag pans,
and the wheel zooms. Click rendered geometry to select; Ctrl/Command toggles,
Shift adds, and empty-space drags select visible pixels in a rectangle. The
hierarchy also supports multi-selection, including non-rendered entities.
W/E/R choose move, rotate and scale handles. Each completed viewport gesture is
one revision-checked undo transaction; Escape and focus loss cancel previews.
Grid, snapping, local/world axes, selection pivots and camera bookmarks are
configurable and saved separately in `editor.json`.
See [Scene view editing](editor-scene.md) for controls, picking semantics,
bounded CPU raster limits, transform limitations and verification coverage.

Invalid preview data leaves the last successful image visible with diagnostics.
Closing a dirty document prompts Save, Discard or Cancel. Changes are validated
through the document model before they reach disk.

### Files changed by another program

The editor remembers what the manifest and the scene file held when it last read or wrote them, as a
hash of each. A save compares both files with that, directly before it replaces the scene file. If
another program changed or damaged one, for example a bake or a tool on the command line or a version
control update, or removed the manifest, nothing is written and a window names the file:

- **Use the version on disk...** reads the project again after a confirmation. Unsaved scene changes and
  the undo history are lost, and a running game is stopped.
- **Keep my version...** writes the open scene over the file after a confirmation. The editor never
  writes the manifest: a changed one stays, and the project is loaded again with it. If it does not load,
  the next save asks again. Only the change that the refused save found is overwritten: if a program
  writes one of the two files again before you confirm, the window asks again and names that file.
- **Cancel** changes nothing; the next save asks again.

Pressing the first answer twice, with a double-click or a held key, does not confirm: the confirmation has its
buttons in another place and starts without the keyboard focus.

A new layout of the same JSON counts as a change too. A scene file that was removed cannot be saved
("project.asset.missing: The scene file ... is missing"); put it back first. The unsaved changes stay open meanwhile. Reading the project again closes the window.
The files are compared, not locked: a write by another
program in the moment between the comparison and the replacement is not seen. Graphs have a check of
their own when they are saved. **Save view settings** has none and replaces `editor.json`. **Save and
close** writes the scene only if it has unsaved changes.

The **Graph** view opens project graph assets through **Open graph <asset id>** in
Assets. Its shared canvas supports registered behavior tree, state tree and
animation schemas, node/port editing, undo/redo, complete diagnostics and
revision-protected Save. Scene and graph changes remain independent; toolbar
Save/Undo/Redo target the active view. Unsaved graph edits survive switching back
to Scene and participate in the application close prompt. Graph view also exports
incomplete work to a separate unregistered draft file. Save a graph before
Play/Reload game to use its latest authored graph data. See
[Native graph editor](editor-graph.md) for controls and limits.

## Lightmaps

**Lightmaps** in the toolbar opens a window for the [baked light](rendering-lightmaps.md) of the open
scene. It shows the state of the bake and offers **Bake**, **Cancel bake**, **Remove bake...** and
**Check again**, with the qualities Draft and Final, which are the presets of the command line. All
other settings and other scenes need `engine project lightmaps`; a bake with other settings is shown
as out of date. An editor whose tool was built without the feature `lightmap` has no such button.

The state is that of the saved scene. It is checked when the window is open and after each save, on
another thread. A bake reads the scene from disk and writes it, so it is refused while the game
runs and with unsaved changes.

A bake runs in the background and leaves one hardware thread free. Until it has ended the scene can be
viewed but not edited, saved or played. **Cancel bake** stops it at the next step; the project is then
unchanged, unless the bake was already writing its files, which ends normally. Closing the window asks
first, and then waits for the end without blocking.

After a bake or a removal, also a bake that found everything up to date, the project is read again on
another thread:

- the selection and the view stay;
- the undo history is cleared if the scene or the list of assets changed, because an older scene would
  bring the old lightmap bindings back. A new bake with the same layout of the maps keeps it;
- until the project has been read, editing and saving stay blocked. If reading fails, for example because a file is
  damaged, **Read project again** retries it.

When another program holds the lightmaps, a bake or removal ends with "In use by another program", and
the window offers **Read project again**. The next check or bake replaces this message: a check shows the
state of the files as they are then, also while the other program still runs.

Every check, also one that fails, and every cancelled bake compares the files as a
[save](#files-changed-by-another-program) does. If another program has changed them, the project is read
again as after a bake, and the state is checked once more. With unsaved changes or during play the scene
stays as it is, and the window says "Changed by another program" until you read the project again or save.
**Read project again** then asks before it drops unsaved changes. This only shows the change early: a change
between checks, or while the window is closed, is caught by the save.

The 3D view draws a scene with lightmaps with the exposure, ambient light and `indirect` asset of its own
active camera, because the maps belong to them. It has no default light then. As after every edit, the
preview is built on the UI thread, which reads the assets of the scene and can take a moment in a large one.
The first preview with lightmaps can also stop the window for several seconds, because the graphics driver compiles
the shaders for it. The driver keeps them, so this happens once for each build of the tool or update of the driver: on
an NVIDIA GeForce RTX 5080 (Vulkan, 2026-12-23) it took 5.7 s the first time and less than 0.1 s after that.

Journey: [editor-02-bake-lightmaps](journeys/editor/editor-02-bake-lightmaps.md).
