# editor-04-find-graph-node — Locate a disconnected node

A game developer starts with the local patrol tree open from [Create and reopen](editor-03-create-graph.md), using the desktop editor offline.

| Step | Intent | Action | Expected result |
| --- | --- | --- | --- |
| 1 | Produce a validation error | Choose wait under Add node. Pan with the middle button until the new node leaves view. | Modified appears and Diagnostics has a positive count. |
| 2 | Find the problem | Expand Diagnostics and activate the link for /nodes/node_1 or its parent port. | The canvas centers node_1 and its properties show wait. |
| 3 | Return to saved work | Close graph, discard changes and use Open graph patrol. | Only root and wait remain. Diagnostics reports zero. |

Repeat step 2 in a graph with 30 connections. Scroll the inspector to the last Disconnect button. The canvas stays visible below it. A diagnostic without a live node stays plain text. Clicking it leaves the selection, pan and pending wire unchanged even if a hidden node is behind the text. Undo the addition to clear its validation errors. No navigation should change the saved file.

Tab to wait, Diagnostics, the link and close controls in sequence and use Enter. Skip the pan for keyboard-only checks. Check visible focus and contrast at each step, and check that a screen reader names each control and reads the diagnostic where supported. Repeat at 1280×800 and 1920×1080 in light and dark with default and enlarged text.

2026-12-26 added navigation to node diagnostics in step 2. Check inspector scrolling and that hidden node headers and ports ignore clicks outside the canvas.
