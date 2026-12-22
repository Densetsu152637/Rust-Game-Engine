# editor-01-open-project: open a project from the launcher

- **Persona:** game developer with a project on this computer.
- **Goal:** reach the editor without typing the manifest on the command line.
- **Entry state:** the `engine` CLI is built; a valid `project.json` exists; no
  `editor/recent.json` under the per-user data directory
  ([location](../../portable-editor.md#launcher)).

## Steps

| # | Intent | Action | Expected visible result |
| --- | --- | --- | --- |
| 1 | Start the editor | Run `engine editor` | A window titled "Rust Game Engine" shows "Open a project", the **Open project...** button, an empty manifest path field, a disabled **Open** button and "None yet" under "Recent projects" |
| 2 | Pick the project | Click **Open project...** | The native file dialog opens with a JSON filter; the launcher behind it stays responsive and its controls are disabled |
| 3 | Confirm | Choose `project.json` | The same window shows the editor with the project's hierarchy |
| 4 | Come back later | Close the window, run `engine editor` again | The project's path is the first entry under "Recent projects" |
| 5 | Reopen | Click that entry | The editor shows the project |

## Success criteria

The editor shows the chosen project, and after a restart the project is listed once,
first. The list never exceeds 10 entries.

## Branches

- **Cancel (step 2):** the launcher's controls are enabled again and no message appears.
- **Typed path (step 2):** type a manifest path, then press Enter or **Open**; the
  result is that of step 3.
- **Project does not load:** a red message gives the reason; the launcher stays and the
  recent list is unchanged.
- **Missing file:** a deleted project's entry is not listed at the next start.
- **No dialog service (Linux without a portal or `zenity`):** nothing is chosen; the
  path field still works.

## Accessibility

Every control is reachable with Tab and activated with Space or Enter; the path field
submits with Enter. Screen-reader labels and contrast have not been checked.

## Variants

Default window size 1280x800 and a narrow resize; Windows, Linux (X11 and Wayland) and
macOS.
