# Deleting a local save

Call `PersistenceStore::delete_slot` with the exact slot name. It returns
`Ok(true)` when it deletes the primary, backup or both. `Ok(false)` means
neither copy remained, including after finishing a previous deletion.
It leaves the lock file in place so competing processes keep using the same
lock. On `persistence.lock.busy`, retry after the other operation finishes.
The operation accepts corrupt snapshots without parsing them.

## Interruption and recovery

The store atomically publishes a slot-specific `.json.deleting` marker under
the slot lock. Publication commits deletion. Failures preparing the marker
leave both generations intact. Once published, the store removes the primary,
then the backup, then the marker. On Unix it syncs the containing directory
after publication and each removal. Other platforms use the same flushed
file and rename convention as ordinary saves. Power-loss durability depends
on the filesystem and platform.

After an error, retry with the same spelling. A failure syncing the directory
can occur after publication. While the marker exists, the next locked access
finishes cleanup before reading, recovering or writing. If cleanup fails, the
operation returns an error. Leave the marker in place, resolve the filesystem
problem and retry. A later save or explicit install starts a new history.
Listing slots uses directory entries to identify regular save files and reject
links. It collects markers during enumeration and finishes pending deletions
afterward, including those where only the marker remains.

The store rejects links, non-file targets, case aliases on deletion and
unrecognized markers. Use a private save directory and keep all writers on
this version of the store. The lock coordinates cooperating writers only.

Deletion leaves settings, other slots and remote copies alone. It does not
call the save listener. A separate cloud sync can download a remote copy
again, so games that mirror saves must coordinate their own remote deletion.

The persistence deletion tests use temporary directories and reopen after
injected write, flush and replacement failures and after each committed step.
They also exercise recovery, contention, invalid paths and name reuse.
