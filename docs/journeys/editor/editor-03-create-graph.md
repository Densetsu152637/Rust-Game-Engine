# editor-03-create-graph — Create and reopen a behavior tree

A game developer uses the desktop editor with a writable local project.
Start on Scene with no open graph, no play or bake running, and no patrol asset or graph-patrol.json file.

| Step | Intent | Action | Expected result |
| --- | --- | --- | --- |
| 1 | Start authoring | Select Graph | Graph name and Create behavior tree appear. |
| 2 | Register an asset | Enter patrol and activate Create behavior tree | The patrol tab shows graph-patrol.json and a root connected to wait. Assets lists Open graph patrol. |
| 3 | Check persistence | Close graph and restart the editor with the same project. Activate Open graph patrol. | The same two nodes and connection appear without a Modified flag. |

At step 2 try a duplicate, a path separator or a read-only manifest. Expect an error and the name to remain editable. Choose an unused name or restore write access and retry. Work offline throughout.

Use Tab and Enter at each step. Check visible focus on Graph, the labelled field, Create behavior tree, Close graph and the asset action. Verify their names with a screen reader where supported. Check text and focus contrast at 1280×800 and 1920×1080, light and dark, default and enlarged text.

2026-12-26 added creation before the existing catalog open action.
