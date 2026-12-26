use super::*;

fn open(dir: &tempfile::TempDir) -> PersistenceStore {
    let options = PersistenceOptions::new(dir.path().into(), "game".into());
    PersistenceStore::new(options).unwrap()
}

fn data(value: u32) -> Map<String, Value> {
    Map::from_iter([("score".into(), Value::from(value))])
}

fn seeded() -> (tempfile::TempDir, PersistenceStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir);
    for (slot, score) in [("a", 1), ("ab", 8)] {
        store.save(slot, data(score), None).unwrap();
        store.save(slot, data(score + 1), None).unwrap();
    }
    (dir, store)
}

fn copies(path: &Path) -> [Vec<u8>; 2] {
    [
        fs::read(path).unwrap(),
        fs::read(path.with_extension("json.bak")).unwrap(),
    ]
}

fn interrupt(store: &PersistenceStore, slot: &str, stop: Step) {
    let error = store
        .delete_with(slot, |step| {
            if step == stop {
                return Err(Error::new("test.interrupted", "Simulated interruption"));
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.diagnostics[0].code, "test.interrupted");
}

fn assert_missing<T: std::fmt::Debug>(result: Result<T>) {
    let error = result.unwrap_err();
    assert_eq!(error.diagnostics[0].code, "persistence.missing");
}

#[test]
fn failed_publication_preserves_both_generations_and_neighbours() {
    let failures: [FailureInjection; 3] = [
        Some(|stage| stage == PersistenceStage::Write),
        Some(|stage| stage == PersistenceStage::Flush),
        Some(|stage| stage == PersistenceStage::Replace),
    ];
    for fail in failures {
        let (dir, mut store) = seeded();
        let path = store.slot_path("a").unwrap();
        let other = store.slot_path("ab").unwrap();
        let before = [copies(&path), copies(&other)];
        store.options.fail = fail;
        assert!(store.delete_slot("a").is_err());
        drop(store);
        let reopened = open(&dir);
        assert_eq!(reopened.load("a", None).unwrap(), data(2));
        assert_eq!(reopened.load_backup("a", None).unwrap(), data(1));
        assert_eq!([copies(&path), copies(&other)], before);
        assert!(!path.with_extension("json.deleting").exists());
    }
}

#[test]
fn interruption_after_each_durable_step_cannot_restore_a_deleted_slot() {
    for stop in [
        Step::Committed,
        Step::PrimaryRemoved,
        Step::BackupRemoved,
        Step::MarkerRemoved,
    ] {
        let (dir, store) = seeded();
        let path = store.slot_path("a").unwrap();
        let other = store.slot_path("ab").unwrap();
        let before = copies(&other);
        interrupt(&store, "a", stop);
        drop(store);

        let reopened = open(&dir);
        assert_missing(reopened.recover_backup("a", None));
        assert_missing(reopened.load("a", None));
        assert_missing(reopened.load_backup("a", None));
        assert_eq!(reopened.slot_header("a").unwrap(), None);
        assert_eq!(reopened.slots().unwrap(), ["ab"]);
        assert!(!path.exists());
        assert!(!path.with_extension("json.bak").exists());
        assert!(!path.with_extension("json.deleting").exists());
        assert!(!reopened.delete_slot("a").unwrap());
        assert_eq!(copies(&other), before);
    }
}

#[test]
fn enumeration_and_reuse_respect_the_commit_even_before_cleanup() {
    let (dir, store) = seeded();
    interrupt(&store, "a", Step::Committed);
    let reopened = open(&dir);
    assert_eq!(reopened.slots().unwrap(), ["ab"]);
    reopened.save("a", data(3), None).unwrap();
    assert_missing(reopened.load_backup("a", None));
    interrupt(&reopened, "a", Step::Committed);
    let bytes = fs::read(reopened.slot_path("ab").unwrap()).unwrap();
    reopened.install_slot_bytes("a", &bytes).unwrap();
    assert_eq!(reopened.load("a", None).unwrap(), data(9));
    assert_missing(reopened.load_backup("a", None));
}

#[test]
fn listing_many_clean_slots_needs_no_extra_path_probes_or_locks() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir);
    let probe = store.slot_path("probe").unwrap();
    let saves = probe.parent().unwrap();
    atomic::PATH_PROBES.set(0);
    assert!(store.slots().unwrap().is_empty());
    let baseline = atomic::PATH_PROBES.get();
    assert!(baseline > 0);
    let names: Vec<_> = (0..512).map(|i| format!("slot-{i:03}")).collect();
    let snapshot = br#"{"schema":1,"content_version":1,"data":{}}"#;
    for name in names.iter().rev() {
        fs::write(saves.join(format!("{name}.json")), snapshot).unwrap();
    }
    atomic::PATH_PROBES.set(0);
    assert_eq!(store.slots().unwrap(), names);
    assert_eq!(atomic::PATH_PROBES.get(), baseline);
    assert_eq!(fs::read_dir(saves).unwrap().count(), names.len());
}

#[test]
fn listing_finishes_deletions_with_and_without_a_remaining_primary() {
    let (dir, store) = seeded();
    let other = store.slot_path("ab").unwrap();
    let before = copies(&other);
    for (slot, stop) in [
        ("a", Step::Committed),
        ("b", Step::PrimaryRemoved),
        ("c", Step::BackupRemoved),
    ] {
        if slot != "a" {
            store.save(slot, data(1), None).unwrap();
            store.save(slot, data(2), None).unwrap();
        }
        interrupt(&store, slot, stop);
    }
    assert_eq!(open(&dir).slots().unwrap(), ["ab"]);
    for slot in ["a", "b", "c"] {
        let path = other.with_file_name(format!("{slot}.json"));
        assert!(!path.exists());
        assert!(!path.with_extension("json.bak").exists());
        assert!(!path.with_extension("json.deleting").exists());
    }
    assert_eq!(copies(&other), before);
}

#[test]
fn missing_primary_or_backup_and_repeated_deletion_are_safe() {
    let (_dir, store) = seeded();
    assert!(!store.delete_slot("missing").unwrap());
    let path = store.slot_path("a").unwrap();
    fs::remove_file(&path).unwrap();
    assert!(store.delete_slot("a").unwrap());
    assert_missing(store.recover_backup("a", None));
    store.save("a", data(4), None).unwrap();
    assert!(store.delete_slot("a").unwrap());
    assert!(!store.delete_slot("a").unwrap());
    assert!(path.with_extension("json.lock").is_file());
}

#[test]
fn concurrent_access_and_invalid_paths_leave_files_untouched() {
    let (dir, store) = seeded();
    let path = store.slot_path("a").unwrap();
    let before = copies(&path);
    let lock = PersistenceStore::lock(&path).unwrap();
    let error = open(&dir).delete_slot("a").unwrap_err();
    assert_eq!(error.diagnostics[0].code, "persistence.lock.busy");
    drop(lock);
    for slot in ["", "../a", "a.json", "a/b", "a\\b"] {
        let error = store.delete_slot(slot).unwrap_err();
        assert_eq!(error.diagnostics[0].code, "persistence.slot.invalid");
    }
    assert!(!matches!(store.delete_slot("A"), Ok(true)));
    assert_eq!(copies(&path), before);
    fs::write(path.with_extension("json.deleting"), b"unrelated").unwrap();
    assert!(store.delete_slot("a").is_err());
    assert_eq!(copies(&path), before);
}

#[cfg(any(unix, windows))]
#[test]
fn linked_entries_never_authorize_deletion() {
    for extension in ["json", "json.bak", "json.lock", "json.deleting"] {
        let (_dir, store) = seeded();
        let other = store.slot_path("ab").unwrap();
        let before = copies(&other);
        let file = store.slot_path("a").unwrap().with_extension(extension);
        if file.exists() {
            fs::remove_file(&file).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, &file).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(&other, &file) {
            if error.raw_os_error() == Some(1314) {
                // This Windows account lacks the symlink creation privilege.
                return;
            }
            panic!("{error}");
        }
        let error = store.delete_slot("a").unwrap_err();
        assert_eq!(error.diagnostics[0].code, "persistence.path.link");
        let error = store.slots().unwrap_err();
        assert_eq!(error.diagnostics[0].code, "persistence.path.link");
        assert!(file.is_symlink());
        assert_eq!(copies(&other), before);
    }
}
