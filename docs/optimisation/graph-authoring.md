# Author a graph in the portable editor

Choose **Graph** with no graph open. Enter a unique asset name using 1–128 ASCII letters, digits, underscores or hyphens. **Create behavior tree** saves a root connected to a one-second wait in `graph-<name>.json` beside the manifest. Use **Close graph** and **Open graph <name>** in Assets to reopen it. Creation offers this starter only. Existing registered graph kinds still open through Assets.

The editor checks the manifest against its loaded version and creates the graph without overwriting an existing file. It validates a staged manifest with the project loader before replacing the original. On failure it removes the new graph if its contents still match. Scene history and unsaved scene edits stay in memory. As with graph saves, avoid concurrent writers. The two files do not form a crash-atomic transaction.

Expand **Diagnostics** and activate a node or node-property link to select the node and center its rectangle. Scroll the properties and connections list independently above the canvas. Node and port interactions stay within the visible canvas. Document-wide errors and paths without a live node remain text. This action changes neither the graph nor its undo history.

See [creation](../journeys/editor/editor-03-create-graph.md) and [diagnostic navigation](../journeys/editor/editor-04-find-graph-node.md) for manual checks.
