# editor-02-bake-lightmaps: bake the light of a scene in the editor

- **Persona:** game developer who lights a level with static objects.
- **Goal:** get baked light into the open scene, keep it up to date, and remove it again without
  leaving the editor.
- **Entry state:** an `engine` CLI built with the default features; a project whose startup scene has a
  `Camera3D`, a light, and a mesh with a second UV set, both marked `LightmapStatic`
  ([how to mark them](../../rendering-lightmaps.md#mark-objects-and-lights)); no bake; the project is
  open in the editor, saved and not playing.

## Steps

| # | Intent | Action | Expected visible result |
| --- | --- | --- | --- |
| 1 | See the state | Click **Lightmaps** in the toolbar | A window "Lightmaps" shows "Checking" (in a small scene too short to see), then "Not baked"; **Bake** and **Check again** are enabled, **Remove bake...** is disabled |
| 2 | Take a quick look first | Choose **Draft** | The state is checked again and stays "Not baked" |
| 3 | Bake | Click **Bake** | "Baking: ..." names the step, a bar shows the percentage, and the toolbar repeats both; the window keeps drawing, and orbiting the view and selecting still work |
| 4 | See the result | Wait | "Reading the project again" for a moment, then "Up to date" and "The lightmaps were baked."; if the scene file changed, also that the undo history was cleared; the same objects are selected; the 3D view shows the baked light |
| 5 | Keep working | Move an object, click **Save** | While unsaved the state is "Not known"; after the save it is checked again |
| 6 | Notice an old bake | Move a static object, click **Save** | "Out of date" in the warning colour, with what can cause it |
| 7 | Update it | Click **Bake** | As in steps 3 and 4 |
| 8 | Remove the bake | Click **Remove bake...** | A question says that files are deleted and that this cannot be undone; nothing has changed yet |
| 9 | Confirm | Click **Delete the bake** | "The lightmap bake was removed.", then "Not baked"; `assets/lightmaps/` of the project no longer holds the maps |

## Success criteria

After step 4 the scene on disk and in the editor have the same lightmap bindings, and saving in step 5
keeps them: `engine project lightmaps <manifest> --check --preset draft` never reports `incomplete`.
At no time does the window stop drawing because of the bake itself. The first 3D view with lightmaps after an
update of the tool or the graphics driver can stop it for some seconds while the driver compiles shaders.

## Branches

- **Cancel (step 3):** click **Cancel bake**. "Cancelling" is shown at once and the button is disabled;
  within about a second, also while it is "finishing", the former state returns with "The bake was cancelled.
  The project is unchanged." A bake that was already writing its files ends normally and says so.
- **Playing:** while the game runs, **Bake**, **Remove bake...** and **Check again** are disabled, and a
  line says to stop the game first.
- **Unsaved changes:** the same buttons are disabled, and a line says to save the scene first.
- **Editing during a bake (step 3):** an edit, **Save**, **Undo**, **Redo** and **Play** are refused with a red
  message that says to wait or to cancel the bake; the scene stays as it is.
- **No static objects:** the state is "No static objects", names the `LightmapStatic` component, and **Bake**
  is disabled.
- **Already up to date:** the button is **Bake again** and bakes anyway.
- **Other quality:** choosing the quality that the bake did not use shows "Out of date"; the text
  names this cause.
- **Interrupted bake or missing files:** "Incomplete"; **Bake** repairs it.
- **Supplied by the author:** the button is **Replace and bake...** and asks before it replaces anything;
  **Remove bake...** is disabled.
- **The bake fails:** "Failed" with the reason and what to do, for example the meshes without a second UV
  set. It stays until the scene is saved with a change or another action starts.
- **Another program bakes or clears the project:** "In use by another program" and **Read project again**,
  which takes over what that program wrote. **Bake** and **Check again** do so too once that program has
  written its files: then the state, and a notice if the scene was read again. A check while it still
  runs shows the state of the files so far.
- **Another program baked the project unnoticed:** opening the window for the first time or **Check again**
  finds the changed files, also when the check then fails: a notice says that another program changed the
  project and that the scene was read again, then the state or the failure is shown. With unsaved changes
  or during play the scene stays, and the warning "Changed by another program" says how to go on; "Up to
  date" is not shown. **Read project again** asks "Drop your changes?" when there are unsaved changes.
- **Save after another program changed the project:** with or without the window or a check, **Save** and
  **Save and close** write nothing. A window "Changed by another program" names the file and offers three
  answers. **Use the version on disk...**, then **Drop my changes**, shows the scene from disk with its
  baked light. **Keep my version...**, then **Overwrite**, writes the open scene, and the other bake's
  bindings are gone; if a program wrote again since the question, it is asked again instead. **Cancel** changes nothing, and the next **Save** asks again.
- **The project cannot be read after the bake:** "Failed" with the reason. Editing and saving stay blocked,
  so that the old scene cannot undo the bake, until **Read project again** succeeds.
- **Closing the window during a bake:** a question offers **Stop and close** and **Keep baking**. After the
  first, the window stays until the bake has ended, then closes; unsaved graph changes are asked about
  as usual.
- **The scene file was removed:** **Save** writes nothing, and a red message names the file and says to put it
  back; then **Save** works again.
- **Tool built without the lightmap feature:** the toolbar has no **Lightmaps** button.

## Accessibility

Every control is reachable with Tab and activated with Space or Enter. States are named in words, not only
by colour, and a disabled bake is explained by a line of text. Screen-reader labels and contrast have
not been checked.

## Variants

Draft and Final; a scene that bakes in a second and one that takes minutes; default window size 1280x800
and a narrow resize, in which the toolbar wraps so that **Lightmaps** stays in reach; Windows, Linux (X11 and
Wayland) and macOS.
